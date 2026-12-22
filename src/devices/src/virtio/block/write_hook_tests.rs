use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use imago::io_buffers::{IoVector, IoVectorMut};
use imago::storage::drivers::CommonStorageHelper;
use imago::{DynStorage, FormatAccess, Storage, StorageOpenOptions, file::File, raw::Raw};
use tempfile::NamedTempFile;
use utils::eventfd::{EFD_NONBLOCK, EventFd};
use virtio_bindings::virtio_blk::*;
use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap};

use super::device::{DiskProperties, MAX_REPORTED_PIECE};
use super::worker::{BlockWorker, DiscardWriteData, RequestHeader};
use super::{
    Block, BlockChange, BlockChangeKind, BlockChangeVerdict, BlockWriteHook, CacheType, DiskFormat,
    SECTOR_SIZE, SyncMode,
};
use crate::legacy::DummyIrqChip;
use crate::virtio::queue::tests::VirtQueue;
use crate::virtio::{DeviceQueue, InterruptTransport, VirtioDevice};

const DISK_SECTORS: u64 = 64;
const OK: u8 = VIRTIO_BLK_S_OK as u8;
const IOERR: u8 = VIRTIO_BLK_S_IOERR as u8;
const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

const QUEUE_ADDR: GuestAddress = GuestAddress(0);
const HEADER_ADDR: u64 = 0x8000;
const STATUS_ADDR: u64 = 0x9000;
const DATA_ADDR: u64 = 0x10000;

fn write(offset: u64, len: u64) -> BlockChange {
    BlockChange {
        kind: BlockChangeKind::Write,
        offset,
        len,
    }
}

fn write_zeroes(offset: u64, len: u64) -> BlockChange {
    BlockChange {
        kind: BlockChangeKind::WriteZeroes,
        offset,
        len,
    }
}

fn discard(offset: u64, len: u64) -> BlockChange {
    BlockChange {
        kind: BlockChangeKind::Discard,
        offset,
        len,
    }
}

/// Gives every change the same verdict, or refuses it, and records what it is told.
struct Recorder {
    verdict: Option<BlockChangeVerdict>,
    image: std::fs::File,
    /// Each change, with the bytes its range held when the hook was asked.
    asked: Mutex<Vec<(BlockChange, Vec<u8>)>>,
    written: Mutex<Vec<(u64, Vec<u8>)>>,
    done: Mutex<Vec<(BlockChange, bool)>>,
}

impl BlockWriteHook for Recorder {
    fn before_write(&self, change: BlockChange) -> io::Result<BlockChangeVerdict> {
        let mut old = vec![0; change.len as usize];
        self.image.read_exact_at(&mut old, change.offset)?;
        self.asked.lock().unwrap().push((change, old));
        self.verdict.ok_or_else(|| io::Error::other("refused"))
    }

    fn written(&self, offset: u64, data: &[u8]) {
        assert!(self.done.lock().unwrap().is_empty());
        let mut on_disk = vec![0; data.len()];
        self.image.read_exact_at(&mut on_disk, offset).unwrap();
        assert!(on_disk == data, "reported before the bytes landed");
        self.written.lock().unwrap().push((offset, data.to_vec()));
    }

    fn done(&self, change: BlockChange, ok: bool) {
        self.done.lock().unwrap().push((change, ok));
    }
}

impl Recorder {
    fn asked(&self) -> Vec<BlockChange> {
        let asked = self.asked.lock().unwrap();
        asked.iter().map(|(change, _)| *change).collect()
    }

    fn take_written(&self) -> Vec<(u64, Vec<u8>)> {
        self.done.lock().unwrap().clear();
        std::mem::take(&mut self.written.lock().unwrap())
    }
}

/// A file whose writes fail from the byte `writable` on.
#[derive(Debug)]
struct FailingStorage {
    file: File,
    writable: u64,
}

impl Display for FailingStorage {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}, failing from {}", self.file, self.writable)
    }
}

impl FailingStorage {
    fn check(&self, end: u64) -> io::Result<()> {
        if end > self.writable {
            return Err(io::Error::other("no space left"));
        }
        Ok(())
    }
}

impl Storage for FailingStorage {
    fn size(&self) -> io::Result<u64> {
        self.file.size()
    }

    fn mem_align(&self) -> usize {
        self.file.mem_align()
    }

    fn req_align(&self) -> usize {
        self.file.req_align()
    }

    fn zero_align(&self) -> usize {
        self.file.zero_align()
    }

    fn discard_align(&self) -> usize {
        self.file.discard_align()
    }

    unsafe fn pure_readv(&self, bufv: IoVectorMut<'_>, offset: u64) -> io::Result<()> {
        unsafe { self.file.pure_readv(bufv, offset) }
    }

    unsafe fn pure_writev(&self, bufv: IoVector<'_>, offset: u64) -> io::Result<()> {
        self.check(offset + bufv.len())?;
        unsafe { self.file.pure_writev(bufv, offset) }
    }

    unsafe fn pure_write_zeroes(&self, offset: u64, length: u64) -> io::Result<()> {
        self.check(offset + length)?;
        unsafe { self.file.pure_write_zeroes(offset, length) }
    }

    unsafe fn pure_discard(&self, offset: u64, length: u64) -> io::Result<()> {
        self.check(offset + length)?;
        unsafe { self.file.pure_discard(offset, length) }
    }

    fn flush(&self) -> io::Result<()> {
        self.file.flush()
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync()
    }

    unsafe fn invalidate_cache(&self) -> io::Result<()> {
        unsafe { self.file.invalidate_cache() }
    }

    fn get_storage_helper(&self) -> &CommonStorageHelper {
        self.file.get_storage_helper()
    }
}

/// A request to the device. Its data is in guest memory.
#[derive(Clone, Copy)]
enum Request<'a> {
    Write {
        sector: u64,
        segments: &'a [(u64, u32)],
    },
    WriteZeroes {
        range: DiscardWriteData,
    },
    Discard {
        range: DiscardWriteData,
    },
}

/// Queue `request` as descriptor chain 0, and return the queue.
fn queue_request<'a>(mem: &'a GuestMemoryMmap, request: Request) -> VirtQueue<'a> {
    let (request_type, sector, segments) = match request {
        Request::Write { sector, segments } => (VIRTIO_BLK_T_OUT, sector, segments),
        Request::WriteZeroes { range } | Request::Discard { range } => {
            mem.write_obj(range, GuestAddress(DATA_ADDR)).unwrap();
            let request_type = match request {
                Request::Discard { .. } => VIRTIO_BLK_T_DISCARD,
                _ => VIRTIO_BLK_T_WRITE_ZEROES,
            };
            (request_type, 0, &[(DATA_ADDR, 16)][..])
        }
    };
    mem.write_obj(
        RequestHeader {
            request_type,
            sector,
            ..Default::default()
        },
        GuestAddress(HEADER_ADDR),
    )
    .unwrap();
    mem.write_obj(0xff_u8, GuestAddress(STATUS_ADDR)).unwrap();

    let queue = VirtQueue::new(QUEUE_ADDR, mem, 256);
    queue.dtable[0].set(HEADER_ADDR, 16, VIRTQ_DESC_F_NEXT, 1);
    for (i, (addr, len)) in segments.iter().enumerate() {
        let next = i as u16 + 2;
        queue.dtable[i + 1].set(*addr, *len, VIRTQ_DESC_F_NEXT, next);
    }
    queue.dtable[segments.len() + 1].set(STATUS_ADDR, 1, VIRTQ_DESC_F_WRITE, 0);
    queue.avail.ring[0].set(0);
    queue.avail.idx.set(1);
    queue
}

fn device_queue(queue: &VirtQueue) -> DeviceQueue {
    DeviceQueue::new(
        queue.create_queue(),
        Arc::new(EventFd::new(EFD_NONBLOCK).unwrap()),
    )
}

fn interrupt() -> InterruptTransport {
    InterruptTransport::new(DummyIrqChip::new().into(), "block test".into()).unwrap()
}

fn range(sector: u64, num_sectors: u32) -> DiscardWriteData {
    DiscardWriteData {
        sector,
        num_sectors,
        flags: 0,
    }
}

struct Fixture {
    backing: NamedTempFile,
    disk: Arc<RwLock<FormatAccess<Box<dyn DynStorage>>>>,
    hook: Arc<Recorder>,
}

impl Fixture {
    /// A disk where the bytes of each sector are its number, with a hook that gives `verdict`.
    fn new(verdict: Option<BlockChangeVerdict>) -> Self {
        Self::with_disk(verdict, DISK_SECTORS, u64::MAX)
    }

    fn with_disk(verdict: Option<BlockChangeVerdict>, sectors: u64, writable: u64) -> Self {
        let mut backing = NamedTempFile::new().unwrap();
        let content: Vec<_> = (0..sectors)
            .flat_map(|sector| [sector as u8; SECTOR_SIZE as usize])
            .collect();
        backing.write_all(&content).unwrap();
        let file = File::open(
            StorageOpenOptions::new()
                .filename(backing.path())
                .write(true),
        )
        .unwrap();
        let storage = FailingStorage { file, writable };
        let raw = Raw::<Box<dyn DynStorage>>::open_image(Box::new(storage), true).unwrap();
        let hook = Arc::new(Recorder {
            verdict,
            image: backing.reopen().unwrap(),
            asked: Mutex::default(),
            written: Mutex::default(),
            done: Mutex::default(),
        });
        Self {
            backing,
            disk: Arc::new(RwLock::new(FormatAccess::new(raw))),
            hook,
        }
    }

    fn image(&self) -> Vec<u8> {
        std::fs::read(self.backing.path()).unwrap()
    }

    fn done(&self) -> Vec<(BlockChange, bool)> {
        self.hook.done.lock().unwrap().clone()
    }

    /// Have a worker process `request`, and return its status.
    fn process(&self, mem: &GuestMemoryMmap, request: Request) -> u8 {
        let queue = queue_request(mem, request);
        let disk = DiskProperties::new(self.disk.clone(), Vec::new(), CacheType::Unsafe)
            .unwrap()
            .with_write_hook(Some(self.hook.clone()));
        let mut worker = BlockWorker::new(
            device_queue(&queue),
            interrupt(),
            mem.clone(),
            disk,
            EventFd::new(EFD_NONBLOCK).unwrap(),
            false,
            None,
        );
        worker.process_requests();
        assert_eq!(queue.used.idx.get(), 1);
        mem.read_obj(GuestAddress(STATUS_ADDR)).unwrap()
    }

    fn write(&self, sector: u64, data: &[u8]) -> u8 {
        let mem = guest_memory(data.len());
        mem.write_slice(data, GuestAddress(DATA_ADDR)).unwrap();
        let segments = &[(DATA_ADDR, data.len() as u32)];
        self.process(&mem, Request::Write { sector, segments })
    }

    fn write_zeroes(&self, range: DiscardWriteData) -> u8 {
        self.process(&guest_memory(0), Request::WriteZeroes { range })
    }

    fn discard(&self, range: DiscardWriteData) -> u8 {
        self.process(&guest_memory(0), Request::Discard { range })
    }
}

fn guest_memory(data_len: usize) -> GuestMemoryMmap {
    let len = DATA_ADDR as usize + data_len.max(0x1000);
    GuestMemoryMmap::from_ranges(&[(GuestAddress(0), len)]).unwrap()
}

#[test]
fn hook_is_asked_before_each_change_and_told_when_it_ends() {
    for verdict in [
        BlockChangeVerdict::Proceed,
        BlockChangeVerdict::ProceedAndReport,
    ] {
        let f = Fixture::new(Some(verdict));
        let old = f.image();
        assert_eq!(f.write(3, &[0xaa; 1024]), OK);
        let written = f.hook.written.lock().unwrap().clone();
        if verdict == BlockChangeVerdict::ProceedAndReport {
            assert_eq!(written, [(3 * 512, vec![0xaa; 1024])]);
        } else {
            assert_eq!(written, []);
        }
        assert_eq!(f.write_zeroes(range(10, 2)), OK);
        let unmap = DiscardWriteData {
            flags: VIRTIO_BLK_WRITE_ZEROES_FLAG_UNMAP,
            ..range(20, 1)
        };
        assert_eq!(f.write_zeroes(unmap), OK);
        assert_eq!(f.discard(range(32, 16)), OK);

        let changes = [
            write(3 * 512, 1024),
            write_zeroes(10 * 512, 1024),
            write_zeroes(20 * 512, 512),
            discard(32 * 512, 16 * 512),
        ];
        assert_eq!(f.hook.asked(), changes);
        assert_eq!(f.done(), changes.map(|change| (change, true)));
        for (change, bytes) in f.hook.asked.lock().unwrap().iter() {
            let start = change.offset as usize;
            assert!(bytes == &old[start..start + change.len as usize]);
        }
        // Only the write reports bytes.
        assert_eq!(*f.hook.written.lock().unwrap(), written);
        let image = f.image();
        assert_eq!(image[3 * 512..5 * 512], [0xaa; 1024]);
        assert_eq!(image[10 * 512..12 * 512], [0; 1024]);
        assert_eq!(image[20 * 512..21 * 512], [0; 512]);
    }
}

#[test]
fn refused_changes_fail_and_leave_the_disk_unchanged() {
    let f = Fixture::new(None);
    let old = f.image();
    assert_eq!(f.write(0, &[0xaa; 512]), IOERR);
    assert_eq!(f.write_zeroes(range(1, 1)), IOERR);
    assert_eq!(f.discard(range(0, 16)), IOERR);

    assert_eq!(f.hook.asked().len(), 3);
    assert!(f.image() == old);
    assert_eq!(*f.hook.written.lock().unwrap(), []);
    assert_eq!(f.done(), []);
}

#[test]
fn only_a_discard_can_be_dropped() {
    // A discard that is let through does change this disk.
    let control = Fixture::new(Some(BlockChangeVerdict::Proceed));
    let old = control.image();
    assert_eq!(control.discard(range(8, 16)), OK);
    assert!(control.image() != old);

    let f = Fixture::new(Some(BlockChangeVerdict::DropDiscard));
    assert_eq!(f.discard(range(8, 16)), OK);
    assert_eq!(f.write(0, &[0xaa; 512]), IOERR);
    assert_eq!(f.write_zeroes(range(1, 1)), IOERR);

    assert_eq!(f.hook.asked().len(), 3);
    assert!(f.image() == old);
    assert_eq!(f.done(), []);
}

#[test]
fn changes_outside_the_disk_fail_before_the_hook() {
    // Multiplied by 512, this sector wraps to 0.
    let wrapping = 1 << 55;
    let f = Fixture::new(Some(BlockChangeVerdict::ProceedAndReport));
    let old = f.image();
    assert_eq!(f.write(DISK_SECTORS, &[0xaa; 512]), IOERR);
    assert_eq!(f.write(DISK_SECTORS - 1, &[0xaa; 1024]), IOERR);
    assert_eq!(f.write(wrapping, &[0xaa; 512]), IOERR);
    assert_eq!(f.write(u64::MAX, &[0xaa; 512]), IOERR);
    for range in [
        range(DISK_SECTORS - 1, 2),
        range(0, u32::MAX),
        range(wrapping, 1),
        range(u64::MAX, u32::MAX),
    ] {
        assert_eq!(f.write_zeroes(range), IOERR);
        assert_eq!(f.discard(range), IOERR);
    }

    assert_eq!(f.hook.asked(), []);
    assert_eq!(f.done(), []);
    assert!(f.image() == old);

    assert_eq!(f.discard(range(DISK_SECTORS, 0)), OK);
    assert_eq!(f.hook.asked(), [discard(DISK_SECTORS * 512, 0)]);
}

#[test]
fn failed_changes_end_without_ok() {
    for verdict in [
        BlockChangeVerdict::Proceed,
        BlockChangeVerdict::ProceedAndReport,
    ] {
        let f = Fixture::with_disk(Some(verdict), DISK_SECTORS, 0);
        let old = f.image();
        assert_eq!(f.write(3, &[0xaa; 1024]), IOERR);
        assert_eq!(f.write_zeroes(range(10, 2)), IOERR);

        assert!(f.image() == old);
        assert_eq!(*f.hook.written.lock().unwrap(), []);
        assert_eq!(
            f.done(),
            [
                (write(3 * 512, 1024), false),
                (write_zeroes(10 * 512, 1024), false),
            ]
        );
    }
}

#[test]
fn a_write_that_fails_midway_reports_only_what_landed() {
    let piece = MAX_REPORTED_PIECE;
    let sectors = 4 * piece as u64 / SECTOR_SIZE;
    let f = Fixture::with_disk(
        Some(BlockChangeVerdict::ProceedAndReport),
        sectors,
        2 * piece as u64,
    );
    let old = f.image();
    assert_eq!(f.write(0, &vec![0xaa; 3 * piece]), IOERR);

    let written = f.hook.written.lock().unwrap();
    let ranges: Vec<_> = written.iter().map(|(at, data)| (*at, data.len())).collect();
    assert_eq!(ranges, [(0, piece), (piece as u64, piece)]);
    assert_eq!(f.done(), [(write(0, 3 * piece as u64), false)]);
    let image = f.image();
    assert!(image[..2 * piece].iter().all(|byte| *byte == 0xaa));
    assert!(image[2 * piece..] == old[2 * piece..]);
}

#[test]
fn reported_bytes_are_on_disk_while_the_guest_rewrites_its_buffer() {
    const LEN: usize = 64 * 1024;
    let mem = guest_memory(LEN);
    let f = Fixture::with_disk(
        Some(BlockChangeVerdict::ProceedAndReport),
        LEN as u64 / SECTOR_SIZE,
        u64::MAX,
    );
    let buffer = mem.get_host_address(GuestAddress(DATA_ADDR)).unwrap() as usize;
    let stop = AtomicBool::new(false);
    let mut torn = 0;
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = 0u8;
            while !stop.load(Ordering::Relaxed) {
                byte = byte.wrapping_add(1);
                for i in 0..LEN {
                    // SAFETY: `mem` outlives this thread, and nothing references the buffer.
                    unsafe { ptr::write_volatile((buffer + i) as *mut u8, byte) };
                }
            }
        });
        for _ in 0..300 {
            let segments = &[(DATA_ADDR, LEN as u32)];
            let request = Request::Write {
                sector: 0,
                segments,
            };
            // The hook compares what it is given with the disk.
            assert_eq!(f.process(&mem, request), OK);
            let (_, data) = f.hook.take_written().pop().unwrap();
            torn += usize::from(data.iter().any(|byte| *byte != data[0]));
        }
        stop.store(true, Ordering::Relaxed);
    });
    assert!(torn > 0, "the guest never raced with the device");
}

#[test]
fn reported_pieces_are_bounded_with_aliased_descriptors() {
    const SEGMENT: usize = 512 * 1024;
    const SEGMENTS: usize = 63;
    let mem = guest_memory(SEGMENT);
    let data: Vec<_> = (0..SEGMENT).map(|i| (i / 512) as u8).collect();
    mem.write_slice(&data, GuestAddress(DATA_ADDR)).unwrap();
    let total = SEGMENTS * SEGMENT;
    let f = Fixture::with_disk(
        Some(BlockChangeVerdict::ProceedAndReport),
        total as u64 / SECTOR_SIZE,
        u64::MAX,
    );

    let request = Request::Write {
        sector: 0,
        segments: &[(DATA_ADDR, SEGMENT as u32); SEGMENTS],
    };
    assert_eq!(f.process(&mem, request), OK);

    assert_eq!(f.done(), [(write(0, total as u64), true)]);
    let written = f.hook.take_written();
    assert_eq!(written.len(), total.div_ceil(MAX_REPORTED_PIECE));
    let mut next = 0;
    for (offset, piece) in &written {
        assert_eq!(*offset, next);
        assert!(piece.len() <= MAX_REPORTED_PIECE);
        next += piece.len() as u64;
    }
    assert_eq!(next, total as u64);
    assert!(f.image() == data.repeat(SEGMENTS));
}

/// Reports the changes that ended to a channel, as the device runs in a thread of its own.
struct Notifier(Mutex<Sender<BlockChange>>);

impl BlockWriteHook for Notifier {
    fn before_write(&self, _: BlockChange) -> io::Result<BlockChangeVerdict> {
        Ok(BlockChangeVerdict::Proceed)
    }

    fn done(&self, change: BlockChange, ok: bool) {
        assert!(ok);
        self.0.lock().unwrap().send(change).unwrap();
    }
}

fn check_hook_survives_a_reset(parallel_reads: bool) {
    let mut backing = NamedTempFile::new().unwrap();
    backing.write_all(&[0; 4096]).unwrap();
    let mut block = Block::new(
        "test".to_string(),
        None,
        CacheType::Unsafe,
        backing.path().to_path_buf(),
        DiskFormat::Raw,
        false,
        false,
        SyncMode::None,
        parallel_reads,
        None,
    )
    .unwrap();
    let (sender, changes): (_, Receiver<BlockChange>) = channel();
    block.set_write_hook(Arc::new(Notifier(Mutex::new(sender))));

    for sector in 0..3 {
        let mem = guest_memory(512);
        let segments = &[(DATA_ADDR, 512)];
        let queue = queue_request(&mem, Request::Write { sector, segments });
        let device_queue = device_queue(&queue);
        device_queue.event.write(1).unwrap();
        block
            .activate(mem.clone(), interrupt(), vec![device_queue])
            .unwrap();
        assert_eq!(
            changes.recv_timeout(Duration::from_secs(10)),
            Ok(write(sector * 512, 512))
        );
        assert!(block.reset());
    }
}

#[test]
fn hook_survives_a_device_reset() {
    check_hook_survives_a_reset(false);
    check_hook_survives_a_reset(true);
}
