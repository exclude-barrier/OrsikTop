# Historical backlog progress (2026-11-14)

Companion log of [`ENGINEERING_BACKLOG.md`](ENGINEERING_BACKLOG.md). It records
**how far the backlog has been worked off**, what was verified for each closed
item, and exactly where to continue. Nothing here is a claim about behavior that
the tests do not cover.

> Historical record only. Do not execute this queue verbatim: the active
> priorities are in [Engineering backlog: current triage](ENGINEERING_BACKLOG.md#current-triage-2026-12-21).
> Current test gates are defined in [DEVELOPMENT.md](DEVELOPMENT.md#validation).

## Original resume instructions (historical)

```bash
git status --short          # must be clean, or finish/stash the leftover first
git log --oneline -3        # the newest row of "Completed below" must be HEAD
cargo fmt --all -- --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked          # expect 609 passed / 9 ignored
```

Then take the first `next`/`pending` row of the execution table in
`ENGINEERING_BACKLOG.md`, implement it, re-run the gate, and update **both**
files (status + evidence in the backlog, commit hash in this file). Rules:
behaviour-preserving commits on the current branch, **no push**, and the test
count must not drop without an explicit decision.

## Current snapshot

| Field | Value |
| --- | --- |
| Date of this entry | 2026-11-14 (work performed 2026-11-14, tree at v0.4.5) |
| Branch | `feat/inference-first-layout` (2 commits ahead of `origin/main`, plus the commits below) |
| Pushed | **no** — everything is local only |
| Gate state at this point | fmt clean · `check` clean · clippy `-D warnings` clean · **609 passed / 9 ignored** (618 pinned) · Python gate not re-run (no release script touched) |
| Working tree | clean at this commit |
| Backlog items closed | 1 of 8 executable items (D2); C3 is the next step, planned below |
| Backlog items blocked | 4 (B1 hardware, B2 live-inference baseline, B3 product decision, C1 product decision) |

## Completed

| # | Item | Commit | Verification |
| --- | --- | --- | --- |
| 0 | Register the backlog (`docs/ENGINEERING_BACKLOG.md`) | same commit as this file | review of the full tree; baseline metrics recorded in the backlog |
| 1 | **D2** German comments → English in `src/ui/ux_baseline_tests.rs`, `src/ui/width_regression_tests.rs` | `b7177da` | `fmt` clean, `check` clean, clippy `-D warnings` clean, `cargo test --all-targets --locked` → 609 passed / 9 ignored. Additional proof: a comment-stripped `git show HEAD~1:<file> \| diff - <file>` shows **only** assertion/panic message strings — no fixture value, no assertion, no test name changed. The 5 test names referenced by the translated docs were verified to exist in `src/ui/tests/llm_panel.rs`; the stale `~2713`-style line anchors were dropped. CHANGELOG records both points under `[Unreleased]`. |

`src/server_editor.rs` keeps its accented fixture (`http://ü:sécret@h?k=välue`)
and `width_regression_tests.rs` keeps `"München"` / CJK fixtures: those are the
measured input of the width and redaction tests, not prose.

## Next step (in progress when work stopped): C3

**Goal:** state the gate/test-count rule **once** so it cannot silently drift.

Current duplication (verified 2026-11-14):

- `.omp/rules/project-context.md` → "The test gate is pinned at **618**
  (609 run + 9 ignored); do not lower the count without an explicit decision."
- `docs/LIVE_VS_FIXTURE.md` (~line 40) → "the standing gate is pinned at **618**
  — 609 run + 9 ignored" inside a historical 583/8 baseline paragraph.
- `docs/TELEMETRY_VERIFICATION.md` (~line 8) → same "618 — 609 run + 9 ignored"
  note inside a historical 583/8 paragraph.
- `docs/DEVELOPMENT.md` (validation-command block, ~line 60-92) documents the
  commands but never states the count rule, although it is the natural home.

**Planned change (docs-only):**

1. `docs/DEVELOPMENT.md`: add one short paragraph as the single authority —
   the gate is what `cargo test --all-targets --locked` reports, the number is
   recorded per release in the changelog, and lowering it needs an explicit
   decision. Keep the existing command blocks unchanged.
2. `docs/LIVE_VS_FIXTURE.md` and `docs/TELEMETRY_VERIFICATION.md`: keep their
   historical numbers (they are point-in-time records tied to a commit), but
   replace the duplicated "standing gate is pinned at 618 …" sentence with a
   pointer to `DEVELOPMENT.md` + the `.omp` rule.
3. `.omp/rules/project-context.md`: keep the number (it is the operative pin for
   workers) but reference `docs/DEVELOPMENT.md` as the documentation home, so the
   two files cannot disagree later.
4. Re-run the gate (docs-only change, but the tree must stay green) and add one
   backlog-log row.

**Do not** change any test, count or fixture while doing this item.

## Remaining queue (order fixed in the backlog)

| Order | Item | Type | Rough size |
| --- | --- | --- | --- |
| 3 | D1 — `docs/archive/` for the 20 stage summaries + `docs/README.md` index | docs-only | S |
| 4 | A1 — `ServerRegistry` + `LoopContext` structs (kill the 22-arg `handle_key_event`, 15-arg `pump_snapshots`, 14-arg `sync_server_set`) | refactor, behaviour-preserving | L |
| 5 | A3 — NVML sampling seam so `providers/nvidia.rs` is fixture-testable | feature for testability | M |
| 6 | C2 — measure the real MSRV floor without `sysinfo` (toolchains `1.95.0` and `1.99.1` are installed locally, so the check is reproducible here) | measurement first, then decision | M |
| 7 | A2 — decompose `UiState` (47 fields) into module-owned sub-states | refactor | L |
| — | B1 / B2 / B3 / C1 | blocked: need hardware, a live inference server, or a product decision | — |

## Open questions for the operator (answer before those items can start)

1. **B3 worker failure:** keep exit-on-failure, or add worker restart with
   bounded backoff / a persistent in-TUI health banner? Changes observable
   behavior → needs a decision.
2. **C1 config downgrade path:** is "old version misreads the JSON list"
   acceptable (document only), or must the writer also emit a legacy-readable
   form?
3. **C2 `sysinfo`:** drop the dependency to lower MSRV 1.95, or keep the
   dependency and accept the floor? Measurement comes first, then the choice.
4. **B1/B2:** which hardware (AMD dGPU, 2× NVIDIA, MIG) and when is a live
   `llama-server --metrics` baseline run possible? `HARDWARE_TEST_MATRIX.md` §4
   already contains the commands.

## Notes learned while working (so the next round does not repeat them)

- The gate is **609 run + 9 ignored**; `cargo test --all-targets` prints eight
  `617 filtered out` lines plus one real result line — read the last one.
- `docs/HARDWARE_TEST_MATRIX.md` and `docs/LIVE_VS_FIXTURE.md` already warn that
  their `file.rs:NNN` anchors are point-in-time; when touching those files, do
  not "fix" line numbers, drop them or mark them as indicative.
- `.omp/rules/project-context.md` requires: no vendor API in app/UI, unavailable
  telemetry stays `None` → `—`, no new dependency without clear benefit, and the
  validation commands above after each change group.
- For A1/A2 the existing 618 tests are the safety net: `src/app/tests/server_reconcile.rs`
  (1 014 lines) and `src/app/tests/workers.rs` (1 201 lines) pin the current
  signatures' behavior, so the refactor can be checked by keeping every test name
  and assertion and only changing how the state is passed.
