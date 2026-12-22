# Ravine fork of libkrun

`amontlabs/libkrun` is Ravine's fork of [libkrun](https://github.com/libkrun/libkrun) and tracks upstream releases starting at `v2.0.0`. The default `ravine` branch carries focused fixes and enhancements with open upstream Draft PRs, `virtio-blk` write hooks under RFC discussion, and [Ravine](https://github.com/amontlabs/ravine)'s shared kernel report ring (defined below).

## Branch and release layout

- `ravine` is the default branch of this fork and rebases linearly onto each upstream release tag (current base: `v2.0.0`) without merge commits.
- `main` mirrors `libkrun/libkrun` `main` unchanged.
- `pr/<topic>` branches start from `libkrun/libkrun` `main` for upstream pull requests.
- Tags named `ravine-v<upstream>-r<N>` (for example, `ravine-v2.0.0-r1`) trigger `.github/workflows/ravine-release.yml` to publish the release artifacts that `amontlabs/ravine` consumes via `vm/libkrun/bump.sh`.

## Change ledger

Every commit carried on `ravine`, or previously carried and now fixed upstream, appears in one of the four tables below. Original patch numbers (`0001`–`0026`) refer to the former `vm/libkrun/patches/` queue in `amontlabs/ravine` before moving to this fork.

### Fixed upstream, no longer carried

Issues already fixed in upstream `libkrun` that no longer need fork commits. Only `0001` was contributed by Ravine; the other fixes landed upstream from other contributors.

| Subsystem | Change | Patch | Upstream |
| --- | --- | --- | --- |
| `virtio/blk` | Reject sector offsets that overflow (pre-hook disk capacity checking via `checked_range` stays in the write-hook RFC row below) | `0001` | [PR #1046](https://github.com/libkrun/libkrun/pull/1046) (Ravine), `v2.0.0` |
| `virtio/vsock` | Forward host half-close to the guest as shutdown instead of reset (`0012`'s listener-socket `SO_NOSIGPIPE` fix on macOS was not covered by `0fe2a583` and is now [PR #1113](https://github.com/libkrun/libkrun/pull/1113)) | `0013` | [`0fe2a583`](https://github.com/libkrun/libkrun/commit/0fe2a583) ([PR #973](https://github.com/libkrun/libkrun/pull/973)), `v2.0.0` |
| `virtio/vsock` | Stop logging guest datagram resets as errors | `0015` | [`0a1df3e`](https://github.com/libkrun/libkrun/commit/0a1df3e), `v2.0.0` |
| `fdt` | Pass fresh `kaslr-seed` and `rng-seed` to the aarch64 guest kernel | `0017` | [`cc1f23e0`](https://github.com/libkrun/libkrun/commit/cc1f23e0) ([PR #1092](https://github.com/libkrun/libkrun/pull/1092)), `v2.0.0` |
| `utils/macos` | Delete each kqueue filter separately when removing a descriptor on macOS | `0019` | [`3af1673`](https://github.com/libkrun/libkrun/commit/3af1673) ([PR #995](https://github.com/libkrun/libkrun/pull/995)), `v2.0.0` |
| `virtio/vsock` | Send to host Unix sockets without blocking the device thread (ending half-closed connections when the host later closes without guest writes is not in `v2.0.0`, tracked separately as a known upstream nuance and not patched here yet) | `0020` (send-queue part) | [`e88e3841`](https://github.com/libkrun/libkrun/commit/e88e3841), `v2.0.0` |

### Open upstream PRs (draft)

Focused fixes and enhancements carried on `ravine` with independent Draft PRs open against `libkrun/libkrun`, plus one fix tracked by an existing upstream PR.

| Subsystem | Change | Patch | Upstream PR |
| --- | --- | --- | --- |
| `vmm` | Stream raw external kernels (aarch64/riscv64) and initrds (all arches) in 1 MiB chunks | `0007` | [PR #1109](https://github.com/libkrun/libkrun/pull/1109) |
| `virtio/net` | Grow caller-supplied `unixgram` socket buffers on macOS | `0010` | [PR #1110](https://github.com/libkrun/libkrun/pull/1110) |
| `virtio/vsock` | Reap a proxy released within the same clock tick | `0011` | [PR #1111](https://github.com/libkrun/libkrun/pull/1111) |
| `virtio/vsock` | Listen on host Unix ports with maximum backlog (`Backlog::MAXCONN` / Winsock `0x7fffffff`) | `0014` | [PR #1112](https://github.com/libkrun/libkrun/pull/1112) |
| `virtio/vsock/macos` | Set `SO_NOSIGPIPE` on the listening socket so accepted sockets inherit it even if the peer closes before `accept()` | `0012` | [PR #1113](https://github.com/libkrun/libkrun/pull/1113) |
| `virtio/console`, `virtio/vsock` | Escape control and bidi characters in console logs and rate-limit guest-triggered console and vsock log messages | `0018`, `0021` | [PR #1114](https://github.com/libkrun/libkrun/pull/1114) |
| `vmm/macos` | Bound per-vCPU pause and resume waits to 1 s with rollback and stale-answer draining | `0023` | [PR #1115](https://github.com/libkrun/libkrun/pull/1115) |
| `vmm`, `arch/x86_64` | Wire `VmmHandle::shutdown()` on x86_64 Linux to an ACPI power button (`PNP0C0C`) and Generic Event Device (`ACPI0013`) | `0026` | [PR #1116](https://github.com/libkrun/libkrun/pull/1116) |
| `vmm` | Add cancellable synchronous `VmmHandle::pause_wait` and `resume_wait` with Linux partial-pause rollback | `0004`, `0006` (pause/resume C API), `0022` | [PR #1117](https://github.com/libkrun/libkrun/pull/1117) |
| `virtio/net` | Discard malformed or empty TX frames in the Unix net worker | `0009` (superseded by worker-level check) | Tracked upstream in [PR #823](https://github.com/libkrun/libkrun/pull/823) (carried on `ravine` until `#823` lands) |

### Upstream RFC / design discussion

Changes prepared for upstream design discussion before opening an implementation PR.

| Subsystem | Change | Patch | Status |
| --- | --- | --- | --- |
| `virtio/blk` | Optional pre-write disk capacity check (`checked_range`) and write hooks (`before_write`, 1 MiB single-copy bounce-buffer `written`, `after_change` / `done`, `DropDiscard`); `ravine` carries the three plain C setters (`krun_block_device_set_write_hook`, `krun_block_device_set_written_hook`, `krun_block_device_set_done_hook`) while the RFC discusses a 2.0 `ffier` vtable shape | `0002`, `0003`, `0008`, `0016`, `0024` | RFC drafted (pending opening on `libkrun/libkrun`) |

### Ravine-specific (not contributed upstream)

Ravine's shared kernel report ring is a host-mapped shared ring outside guest RAM where Ravine's guest kernel reports process, network, and file events to the host helper without going through guest userspace.

| Subsystem | Change | Patch | Notes |
| --- | --- | --- | --- |
| `arch`, `fdt`, `vmm`, `api` | Shared kernel report ring (`"ravine,ring"` device tree node on aarch64, reserved e820/PVH entry and `ravine.ring=0x<addr>,0x<bytes>` kernel parameter on x86_64 Linux, and C bindings `krun_vmm_builder_ravine_ring`, `krun_vmm_ravine_ring_address`, `krun_vmm_ravine_ring_size`) | `0005`, `0006` (ring C API), `0025` | Ravine guest/host reporting channel |
| `repo`, `ci` | Fork documentation (`RAVINE.md`, `README.md` notice, `AGENTS.md` fork section) and `.github/workflows/ravine-release.yml` release workflow | Fork only | Excluded from `pr/*` branches |
