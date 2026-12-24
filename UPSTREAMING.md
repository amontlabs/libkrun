# Upstreaming to `libkrun/libkrun`

Practical rules and lessons learned from upstreaming changes from `amontlabs/libkrun` to `libkrun/libkrun`. This file lives only on the `ravine` branch and must never be included in any `pr/*` branch.

For upstream's own rules, also read [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`AGENTS.md`](AGENTS.md).

---

## 1. What to upstream vs. keep fork-only

- **Upstream** general bug fixes, platform parity fixes, and clean general-purpose VMM features.
- **Keep fork-only** anything Ravine-specific or policy-opinionated (for example: `virtio-blk` write hooks, the shared kernel report ring, or unconfigurable host-log rate limiting).
- **Prefer explicit opt-in over silent behavior changes.** Maintainers push back on implicit behavior shifts or hidden env vars. If a PR intentionally reverses a documented behavior, say so plainly and tell maintainers to feel free to close it if they prefer the existing rule.
- **Check sibling code paths for the same bug.** If you fix a bug in one branch (e.g., `Raw` kernel loading), inspect the adjacent branches (e.g., `PeGz`) before opening the PR.
- **Keep one coherent change per PR and per commit.** If the title needs "and", split it. A tiny bug fix merges much faster alone than bundled with a larger feature or design debate.

---

## 2. Code and test standards

- **Keep diffs minimal and use standard primitives.** Avoid extra helper types, sentinel values, or bounce buffers when a simpler form exists (e.g., `timeout.min(...)` over `Option` + `map_or`, direct `vm-memory` reads over a host buffer, collapsing redundant enum variants).
- **Remove dead code left behind by your fix.** If moving setup into a constructor makes earlier setup or debug logs dead/stale, remove them in the same commit.
- **No changelog comments.** Comments explain *why* the code works as it does now, never what used to be there or what a crate/header changed from unless needed to explain a non-obvious constant.
- **No flaky timing tests.** Inject a clock (`Instant`) instead of using `thread::sleep`.
- **Verify child-process test helpers actually ran a test.** When spawning the test binary with `--exact <name>`, assert child output contains `1 passed` so a renamed test can't silently exit 0 with 0 tests run.
- **Test real KVM paths for Linux features.** Unit tests don't prove guest delivery; add or extend an integration test in `tests/test_cases/` so Linux x86_64/aarch64 CI runs it end-to-end.
- **Regenerate bindings and check headers.** After any exported API or doc-comment edit, run `make gen-libkrun-bindings` (with `ffier-gen-c-header 0.4.1`) and verify `include/*.h` compiles with `clang` and `clang++` using `-Wall -Wextra -Werror`.
- **Cross-check every target before pushing.** Run `cargo fmt -- --check` and `cargo clippy --locked ... -- -D warnings` for macOS, Linux x86_64, Linux aarch64, and Windows (note: GitHub Actions macOS CI only runs `krun-devices`, so macOS HVF tests must be run locally on Apple silicon).

---

## 3. Commit hygiene (upstream rebase-merges)

`libkrun/libkrun` **rebase-merges** (never squashes), so every commit lands verbatim in `main`:

- Start every `pr/<topic>` branch from `libkrun/libkrun` `main`, never from `ravine`.
- Every commit must compile and pass tests on its own. Squash review fixes back into the relevant commit (`git rebase -i`) instead of adding fixup commits.
- Subject: `<subsystem>: <imperative summary>`, **<= 72 characters** (so GitHub doesn't wrap mid-word). Body lines **<= 80 characters**.
- Put the detailed *why* in the **commit message body**, not only the PR description (the PR description isn't preserved on rebase-merge).
- Trailers, in this exact order:
  1. `Assisted-by: <tool>: <model>` (or `Generated-by:` when minimally edited by a human)
  2. `Signed-off-by: <Name> <email>` (matching the commit `Author:` for DCO; only added by or on explicit authorization of the human submitter)
- Never use `Co-authored-by:` for AI tools or auto-generated footers. Verify every branch with:
  ```bash
  python3 .github/scripts/check-ai-trailers.py <base-commit>
  ```

---

## 4. PR descriptions (human-first, zero AI-slop)

Write descriptions to save maintainers time and match how the human submitter actually communicates:

- **Use this crisp 4-part structure:**
  1. One-sentence plain summary at the top.
  2. `**Bug:**` (or `**Issue:**`) — what goes wrong today.
  3. `**Expected behavior:**` — one clear sentence of what should happen.
  4. `**Fix:**` — concise summary of the change (numbered by commit for multi-commit PRs).
- **Avoid LLM tells:** no em-dashes, no padded markdown headings/checkboxes, no `Tested: cargo ...` command dumps (CI runs those), and no jargon-heavy "design choices I'd love feedback on" prompts that the human submitter wouldn't naturally ask.
- **Put dependencies right at the top** using a GitHub `> [!NOTE]` callout if a PR depends on another open PR or touches adjacent lines.
- **Note stable-branch impact** (`Also affects stable-1.19.x.`) when a bug also exists on the active stable branch so maintainers can apply a `cherry-pick-*` label.
- **Keep real-world security protocol in mind:** check [`docs/security-model.md`](docs/security-model.md) (`libkrun-security@redhat.com`) before filing public security vulnerabilities; frame minor log sanitization plainly as log hygiene.

---

## 5. Maintainer workflow & expectations

- **Maintainer edits:** Keep *"Allow edits by maintainers"* (`maintainer_can_modify: true`) enabled — maintainers (`slp` in particular) frequently rebase or add small follow-up commits directly on PR branches before merging.
- **Review pace:** `libkrun` is maintained by Red Hat engineers (most merges are done by `slp`, `mtjhrc`, and `lstocchi`). External PRs have a high merge rate (~85%), with a typical median turnaround of ~5 days (queue-batched). Larger features and new public APIs often wait for the next minor cycle. Don't ping or close after a few days.
- **Coordinating multiple PRs:** Keep independent fixes as standalone PRs and cross-link dependent PRs directly in their descriptions. Standalone batch-recap GitHub issues aren't common here and often stay quiet; if a quick heads-up is helpful, `#libkrun:matrix.org` is the active channel.
