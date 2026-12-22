use std::io;

/// How a guest request changes the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BlockChangeKind {
    Write = 0,
    WriteZeroes = 1,
    /// The guest no longer needs the range. What it reads there afterwards is unspecified.
    Discard = 2,
}

/// A byte range of the disk that a guest request changes. It always lies inside the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockChange {
    pub kind: BlockChangeKind,
    pub offset: u64,
    pub len: u64,
}

/// What happens to a change that a [`BlockWriteHook`] was asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockChangeVerdict {
    Proceed,
    /// Proceed, and pass the bytes of a write to [`BlockWriteHook::written`].
    ProceedAndReport,
    /// Complete a discard without changing the disk. Any other change has to land, so this fails
    /// it.
    DropDiscard,
}

/// Follows the changes that the guest makes to a disk.
///
/// Every method runs on the device's worker thread, which makes one change at a time. The guest
/// only learns that its request completed after the last call for it.
pub trait BlockWriteHook: Send + Sync {
    /// Called before `change`, while the range still holds its old bytes. An error fails the
    /// request and leaves the disk unchanged.
    fn before_write(&self, change: BlockChange) -> io::Result<BlockChangeVerdict>;

    /// Called with each piece of a write that landed on the disk, if
    /// [`before_write`](Self::before_write) asked for it.
    fn written(&self, _offset: u64, _data: &[u8]) {}

    /// Called once a change that [`before_write`](Self::before_write) let proceed has ended. If
    /// it is not `ok`, the disk may hold a part of it.
    fn done(&self, _change: BlockChange, _ok: bool) {}
}
