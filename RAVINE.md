# Ravine fork of libkrun

`amontlabs/libkrun` is Ravine's fork of [libkrun](https://github.com/libkrun/libkrun) and tracks upstream releases starting at `v2.0.0`. The default `ravine` branch carries Ravine's fixes and enhancements with open upstream Draft PRs, and additions that only [Ravine](https://github.com/amontlabs/ravine) needs: `virtio-blk` write hooks, a shared kernel report ring, guest log rate limiting and a malformed TX frame check (all listed below).

## Branch and release layout

- `ravine` is the default branch of this fork and rebases linearly onto each upstream release tag (current base: `v2.0.0`) without merge commits.
- `main` mirrors `libkrun/libkrun` `main` unchanged.
- `pr/<topic>` branches start from `libkrun/libkrun` `main` for upstream pull requests.
- Tags named `ravine-v<upstream>-r<N>` (for example, `ravine-v2.0.0-r1`) trigger `.github/workflows/ravine-release.yml` to publish the release artifacts that `amontlabs/ravine` consumes via `vm/libkrun/bump.sh`.

## Change ledger

Every commit carried on `ravine`, or previously carried and now fixed upstream, appears in one of the three tables below. Original patch numbers (`0001`–`0026`) refer to the former `vm/libkrun/patches/` queue in `amontlabs/ravine` before moving to this fork.

### Fixed upstream, no longer carried

Issues already fixed in upstream `libkrun` that no longer need fork commits. Only `0001` was contributed by Ravine; the other fixes landed upstream from other contributors.

| Subsystem | Change | Patch | Upstream |
| --- | --- | --- | --- |
| `virtio/blk` | Reject sector offsets that overflow (pre-hook disk capacity checking via `checked_range` is part of the Ravine-specific write hooks below) | `0001` | [PR #1046](https://github.com/libkrun/libkrun/pull/1046) (Ravine), `v2.0.0` |
| `virtio/vsock` | Forward host half-close to the guest as shutdown instead of reset (`0012`'s listener-socket `SO_NOSIGPIPE` fix on macOS was not covered by `0fe2a583` and is now [PR #1113](https://github.com/libkrun/libkrun/pull/1113)) | `0013` | [`0fe2a583`](https://github.com/libkrun/libkrun/commit/0fe2a583) ([PR #973](https://github.com/libkrun/libkrun/pull/973)), `v2.0.0` |
| `virtio/vsock` | Stop logging guest datagram resets as errors | `0015` | [`0a1df3e`](https://github.com/libkrun/libkrun/commit/0a1df3e), `v2.0.0` |
| `fdt` | Pass fresh `kaslr-seed` and `rng-seed` to the aarch64 guest kernel | `0017` | [`cc1f23e0`](https://github.com/libkrun/libkrun/commit/cc1f23e0) ([PR #1092](https://github.com/libkrun/libkrun/pull/1092)), `v2.0.0` |
| `utils/macos` | Delete each kqueue filter separately when removing a descriptor on macOS | `0019` | [`3af1673`](https://github.com/libkrun/libkrun/commit/3af1673) ([PR #995](https://github.com/libkrun/libkrun/pull/995)), `v2.0.0` |
| `virtio/vsock` | Send to host Unix sockets without blocking the device thread (ending half-closed connections when the host later closes without guest writes is not in `v2.0.0`, tracked separately as a known upstream nuance and not patched here yet) | `0020` (send-queue part) | [`e88e3841`](https://github.com/libkrun/libkrun/commit/e88e3841), `v2.0.0` |

### Open upstream PRs (draft)

Fixes and enhancements carried on `ravine` with independent Draft PRs open against `libkrun/libkrun`. Each PR is based on `libkrun/libkrun` `main`; `ravine` carries the same commits, adapted where two of them touch the same code.

| Subsystem | Change | Patch | Upstream PR |
| --- | --- | --- | --- |
| `vmm` | Refuse a raw or gzip kernel that doesn't fit in guest RAM instead of truncating it or panicking, and read raw external kernels (aarch64, riscv64) and initrds (all arches) directly into guest RAM | `0007` | [PR #1109](https://github.com/libkrun/libkrun/pull/1109) |
| `virtio/net/unixgram` | Grow the socket buffers of a caller-supplied `unixgram` socket on macOS so that it carries full-size frames | `0010` | [PR #1110](https://github.com/libkrun/libkrun/pull/1110) |
| `virtio/vsock` | Fix the reaper sleeping forever on a proxy released in the same clock tick | `0011` | [PR #1111](https://github.com/libkrun/libkrun/pull/1111) |
| `virtio/vsock` | Listen on host Unix sockets with the largest backlog (`Backlog::MAXCONN` / Winsock `0x7fffffff`) | `0014` | [PR #1112](https://github.com/libkrun/libkrun/pull/1112) |
| `virtio/vsock/macos` | Set `SO_NOSIGPIPE` on the listening Unix socket so that accepted sockets inherit it even if the peer closes before `accept()` | `0012` | [PR #1113](https://github.com/libkrun/libkrun/pull/1113) |
| `virtio/console` | Escape control characters and bidirectional overrides and isolates in logged console output | `0018` (escaping part) | [PR #1114](https://github.com/libkrun/libkrun/pull/1114) |
| `vmm/macos` | Bound how long a pause or resume waits for each vCPU to 1 s, undo a failed pause, and return to the event loop after a failed request | `0023` | [PR #1115](https://github.com/libkrun/libkrun/pull/1115) |
| `api`, `vmm`, `arch/x86_64` | Keep the shutdown eventfd on every platform, and let `VmmHandle::shutdown()` press an ACPI power button (`PNP0C0C` behind a Generic Event Device, `ACPI0013`) on x86_64 Linux, with a KVM integration test | `0026` | [PR #1116](https://github.com/libkrun/libkrun/pull/1116) |
| `utils`, `vmm/linux`, `api` | Resume the vCPUs when a pause fails on Linux, and add `VmmHandle::pause_wait()` and `resume_wait()`, which return the outcome of a request and withdraw one that does not start in time. On macOS this relies on [PR #1115](https://github.com/libkrun/libkrun/pull/1115) | `0004`, `0006` (pause/resume C API), `0022` | [PR #1117](https://github.com/libkrun/libkrun/pull/1117) |

### Ravine-specific (not contributed upstream)

Additions that only Ravine needs, or that `ravine` carries in place of an upstream change. No upstream PR is planned for them.

The shared kernel report ring is a host-mapped ring outside guest RAM where Ravine's guest kernel reports process, network, and file events to the host helper without going through guest userspace.

| Subsystem | Change | Patch | Notes |
| --- | --- | --- | --- |
| `virtio/blk` | Write hooks: a disk capacity check (`checked_range`) before each change, then `before_write`, `written` (from a single-copy bounce buffer of at most 1 MiB) and `after_change` / `done`, with `DropDiscard`. C bindings `krun_block_device_set_write_hook`, `krun_block_device_set_written_hook` and `krun_block_device_set_done_hook` | `0002`, `0003`, `0008`, `0016`, `0024` | Ravine checkpoints of a running disk |
| `virtio/console`, `virtio/vsock` | Rate limiting of the log messages a guest can trigger: a budget of 4096 messages of at most 1 KiB, regained at 16 per second, for each console that goes to the log, and 20 messages, then one per second, for each place in vsock that logs one | `0018` (rate limiting part), `0021` | On top of the console escaping of [PR #1114](https://github.com/libkrun/libkrun/pull/1114) |
| `virtio/net` | Drop malformed or empty TX frames in the Unix net worker | `0009` (superseded by worker-level check) | Upstream tracks the same problem in [PR #823](https://github.com/libkrun/libkrun/pull/823); drop this commit once that lands |
| `arch`, `fdt`, `vmm`, `api` | Shared kernel report ring (`"ravine,ring"` device tree node on aarch64, reserved e820/PVH entry and `ravine.ring=0x<addr>,0x<bytes>` kernel parameter on x86_64 Linux, and C bindings `krun_vmm_builder_ravine_ring`, `krun_vmm_ravine_ring_address`, `krun_vmm_ravine_ring_size`) | `0005`, `0006` (ring C API), `0025` | Ravine guest/host reporting channel |
| `repo`, `ci` | Fork documentation (`RAVINE.md`, `UPSTREAMING.md`, `README.md` notice, `AGENTS.md` fork section) and `.github/workflows/ravine-release.yml` release workflow | Fork only | Excluded from `pr/*` branches |
