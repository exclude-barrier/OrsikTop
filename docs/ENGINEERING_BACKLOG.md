# Engineering backlog and risk register

Actionable list of the structural weaknesses, open verification gaps and design
debt found in a full-repository review of `main` / `feat/inference-first-layout`
at v0.4.5 (2026-11-09). It is the work-tracking view over the evidence documents
(`RUNTIME_RISKS.md`, `HARDWARE_TEST_MATRIX.md`, `LIVE_VS_FIXTURE.md`), not a
replacement for them.

Working rules for closing items (from `.omp/rules/project-context.md`):

- Behaviour-preserving, isolated commits on the current branch; no push without
  explicit approval.
- After every change group: `cargo fmt --all -- --check`,
  `cargo check --all-targets --locked`,
  `cargo clippy --all-targets --locked -- -D warnings`,
  `cargo test --all-targets --locked`, plus
  `python3 -B -m unittest discover -s scripts/tests -v` when release scripts
  are touched.
- The Rust gate records the test count in `LIVE_VS_FIXTURE.md`,
  `TELEMETRY_VERIFICATION.md` and `.omp/rules/project-context.md`; any change of
  the count is recorded in all three plus the changelog.
- Unavailable telemetry stays `None` and renders `—`; no fake zero, no panic in
  a telemetry path.

Status legend: `open` · `in-progress` · `done` · `blocked` (needs hardware or a
product decision).

Progress and the exact resume point live in
[`ENGINEERING_BACKLOG_PROGRESS.md`](ENGINEERING_BACKLOG_PROGRESS.md): which items
are closed, with which commit, and what was verified for each.

## Current triage (2026-12-21)

The sections below preserve the original audit. The following table supersedes
its execution order. Prioritize correctness and real-world evidence; an old
finding is not authorization for a speculative rewrite.

| Item | Current decision |
| --- | --- |
| A1 | Targeted identity/cache correctness fix landed. Bundle registry state only when another change actually needs it; no wholesale loop rewrite. |
| A2, A3 | Deferred until a concrete UI or NVML regression needs the seam. |
| B1, B2 | Open: real hardware and inference. Use the existing [hardware matrix](HARDWARE_TEST_MATRIX.md), [live backend check](LIVE_BACKEND_CHECK.md) and [remote GPU instructions](USAGE.md#remote-gpus). |
| B3 | Keep bounded shutdown and explicit errors; no automatic restart without observed need. |
| C1 | Keep documented downgrade limitation and legacy reader. |
| C2 | Keep sysinfo and the CI-verified MSRV; native Windows also uses sysinfo. |
| C3 | Single validation rule in [DEVELOPMENT.md](DEVELOPMENT.md#validation). |
| D1 | [Documentation index](README.md); keep historical stage file paths stable to avoid breaking links. |
| D2 | Done (historical evidence below). |

Recent fixes cover invalid and conflicting aggregate metrics, remote GPU
history gaps, two-sample throughput diagnostics, and stale stats after
a known server identity change, plus observation timestamps, scheduler rank
aggregation, worker shutdown, and remote GPU error/identity handling.
Real long-context and remote GPU checks
are still open; fixture coverage alone is not live verification.

## Baseline at registration

| Metric | Value |
| --- | --- |
| Production lines / test lines | 14 281 / 22 236 |
| Rust tests | 618 pinned (609 run + 9 ignored) |
| `unwrap`/`expect`/`panic!`/`unsafe` in production code | 0 (only `unwrap_or_default`) |
| Gate state at registration | fmt clean, clippy `-D warnings` clean, 609 passed / 9 ignored |
| Direct dependencies | 8 (clap, crossterm, nvml-wrapper, ratatui, reqwest, serde_json, sysinfo) |

---

## A. Structural debt

### A1 — Parameter explosion in the app loop (open)

**Evidence:** `src/app/loop_events.rs::handle_key_event` takes 22 arguments,
`pump_snapshots` 15, `src/app/server.rs::sync_server_set` 14. The call site in
`src/app.rs::run` repeats the same 20 bindings three times (key handler, resync,
settings save). Any change to server-set bookkeeping touches all three.

**Risk:** high. A wrong order/registry/selection pairing is exactly the class of
bug the generation tags exist to prevent; the signature makes it easy to pass
the previous set's state.

**Fix:** own the loop state in structs instead of loose bindings —
`ServerRegistry` (server list, overflow, order, endpoints, stats registry,
selection, both generations, command senders) and `LoopContext` (settings,
cadence atomics, GPU selector, resolved server, snapshot, resync stamp).
Behaviour-preserving; tests keep calling the same functions with the new
receiver.

### A2 — `UiState` is a single 47-field object (open)

**Evidence:** `src/ui.rs` declares 47 fields covering histories, process
navigation, search, help, settings dialog, server-list editor, selector and drop
counters. Its behavior is split across `ui/state_llm.rs`, `state_process.rs`,
`state_settings.rs`, `state_shell.rs`, so a field's invariants live in a
different file from its declaration.

**Risk:** medium-high. New dialogs/panels add fields to the same struct;
cross-field invariants (e.g. draft vs. edit index vs. error) are only enforced
by convention.

**Fix:** decompose into sub-states owned by their module —
`ProcessViewState`, `SettingsViewState`, `ServerSelectorState` (histories stay in
`LlmHistory`, already a sub-state). `UiState` keeps the composition and the
`draw`-facing accessors.

### A3 — NVML provider has no filesystem/API seam (open)

**Evidence:** `src/providers/nvidia.rs` calls `nvml-wrapper` directly, unlike
AMD/Intel which read sysfs through `Sys` (`src/system.rs`). Its fixture tests
cover only the pure helpers (sanitize/clamp, MIG key math); init, enumeration,
selector resolution and slow-property sampling are exercised only by the
`#[ignore]`d `nvidia_real_system_smoke`. `docs/HARDWARE_TEST_MATRIX.md` records
this as the deliberate gap.

**Risk:** medium. The most-used provider is the least testable one; a selector
regression can only be caught on a machine with a live NVIDIA driver.

**Fix:** wrap the NVML device behind a small sampling trait
(`NvmlDeviceHandle`) with a fake implementation in tests, so enumeration →
selection → sampling is fixture-covered. Keeps `nvml-wrapper` (no new
dependency).

---

## B. Verification gaps

### B1 — Hardware never observed live (blocked: needs hardware)

**Evidence:** `docs/HARDWARE_TEST_MATRIX.md` §"Open hardware tests": AMD dGPU
telemetry, AMD APU VRAM carveout source, i915 branch + Intel Arc hwmon, AMD
CPU thermal sensors, NVIDIA index selection across 2+ GPUs and `Multi` mapping,
NVIDIA MIG topology, RAPL under root. All are implemented and fixture-tested,
none observed.

**Risk:** medium. Vendor code paths that nobody has run; a wrong sysfs
attribute name is invisible until a user reports it.

**Fix:** none possible in-repo. Operator action per `HARDWARE_TEST_MATRIX.md`
§4 (commands and expected output are already written there). Not closable by
code.

### B2 — Perf and soak evidence use loopback mocks, not real inference (blocked)

**Evidence:** `docs/RUNTIME_RISKS.md` §"Gaps left deliberately open" (F5) and
`docs/PERFORMANCE_BASELINE.md`. `src/app/tests/soak.rs` drives real workers
against in-process mock servers.

**Risk:** low-medium. Real llama.cpp latency/NVML-interaction behaviour is not
measured; the numbers are lower bounds on cost, not on correctness.

**Fix:** record one baseline run against a live `llama-server --metrics` on the
operator machine (same harness, real endpoint). Needs a running server.

### B3 — Worker failure is visible but not recovered (blocked: product decision)

**Evidence:** `RUNTIME_RISKS.md` F1/F6/F8. A panicked or stopped worker makes
`app::run` return an error and the TUI exits; a wedged worker is not hard-killed
(5 s join bound, then the OS reclaims it); the control channels are unbounded.

**Risk:** medium for long-running monitoring sessions: one vendor call that
blocks forever ends the dashboard.

**Fix options (needs a decision):** (a) keep exit-on-failure and add a
persistent health banner; (b) restart the failed worker with bounded backoff;
(c) hard-timeout the sampling call. (b) changes observable behavior and needs a
UX decision before implementing.

---

## C. Compatibility and packaging

### C1 — New `servers` config format is not readable by older versions (open → documented mitigation)

**Evidence:** `docs/USAGE.md` ("Older OrsikTop versions do not understand the new
JSON list format"), README §Compatibility. Saving a URL containing a comma
requires the JSON array.

**Risk:** medium for a user who updates and then downgrades: their endpoint list
looks empty to the old binary.

**Fix:** document the downgrade path in `INSTALLATION.md` (old version reads the
JSON array as one malformed entry, not as zero endpoints) and keep the legacy
reader, which already exists. No code change without a product decision.

### C2 — MSRV 1.95 is inherited from `sysinfo`, not from our code (open)

**Evidence:** `Cargo.toml` comment names `sysinfo 0.40.1` (rust-version 1.95) as
the effective floor; CI has a dedicated MSRV job for it. `sysinfo` is used only
for the process table and CPU totals (`src/app/process.rs`, `src/app/workers.rs`)
while `src/cpu.rs` and `src/app/process.rs` already parse `/proc` themselves.

**Risk:** low-medium. A high toolchain floor for a terminal monitor limits
packaging (distro toolchains lag) and drags every future MSRV claim.

**Fix:** measure the real floor without `sysinfo`, then either (a) drop the
dependency in favour of the existing `/proc` reading, or (b) keep it and record
the trade-off. Requires a local 1.95-vs-lower toolchain build check.

### C3 — Test-count pin is duplicated in three places (open)

**Evidence:** the count 618 appears in `.omp/rules/project-context.md`,
`docs/LIVE_VS_FIXTURE.md` and `docs/TELEMETRY_VERIFICATION.md`, and is restated
in each changelog entry.

**Risk:** low. Docs drift silently when a test is added or removed.

**Fix:** state the rule once (`DEVELOPMENT.md`: gate = whatever
`cargo test --all-targets --locked` reports, recorded per release) and have the
other files reference it instead of repeating the number.

---

## D. Documentation and hygiene

### D1 — Stage summaries dominate `docs/` (open)

**Evidence:** 33 files / 484 KB, of which 20 are `S*_STAGE_SUMMARY.md` stage
logs; user-facing docs are 5 files (`INSTALLATION`, `USAGE`, `HARDWARE_SUPPORT`,
`DEVELOPMENT`, `BACKEND_VERSIONS`).

**Risk:** low but real: the useful docs are hard to find, and stage logs freeze
line anchors that already went stale (`HARDWARE_TEST_MATRIX.md` carries an
explicit disclaimer about that).

**Fix:** move stage logs to `docs/archive/`, add `docs/README.md` as the index
of what is current versus historical.

### D2 — German comments in two test modules (done)

**Evidence:** `src/ui/width_regression_tests.rs` (58 lines with umlauts),
`src/ui/ux_baseline_tests.rs` (31). Everything else in `src/` is English.
(`src/server_editor.rs` keeps German only inside fixture data for the secret
masking test — intentional, not a language issue.)

**Risk:** low. Mixed language makes the test intent unreadable to non-German
contributors.

**Fix:** translate the comments; test names and assertions unchanged.

**Closed:** `src/ui/width_regression_tests.rs` and `src/ui/ux_baseline_tests.rs`
are English throughout (module docs, helper docs, inline comments, assertion and
panic messages). CJK fixture strings and `src/server_editor.rs`'s accented
userinfo fixture (`http://ü:sécret@…`) are measurement input, not prose, and
stay. Stale line anchors (`~2713`, `~2409`, …) were dropped while translating and
the five referenced test names were verified to exist in `src/ui/tests/llm_panel.rs`.

**Verification:** `cargo fmt --all -- --check` clean; `cargo check`/`clippy -D
warnings` clean; `cargo test --all-targets --locked` → **609 passed, 9 ignored**
(unchanged). A comment-stripped diff of both files shows only assertion/panic
message strings changed — no fixture value, assertion or test name moved.

---

## Historical execution order and log

Executed lowest-risk-first so the gate stays green at every step. Verification
evidence per closed item is in the item section; commit hashes in
`ENGINEERING_BACKLOG_PROGRESS.md`.

| # | Item | Action | Verification | Result |
| --- | --- | --- | --- | --- |
| 0 | this file | Register the backlog | — | done |
| 1 | D2 | Translate German test comments to English | fmt + check + clippy + full test gate | **done** — 609 passed / 9 ignored, comment-stripped diff shows message strings only (`b7177da`) |
| 2 | C3 | Single source for the gate rule; docs reference it | docs-only, gate re-run | **next** |
| 3 | D1 | `docs/archive/` + `docs/README.md` index | docs-only, link check | pending |
| 4 | A1 | `ServerRegistry` + `LoopContext` structs | gate + diff review of behaviour | pending |
| 5 | A3 | NVML sampling seam + fixture tests | gate + new tests | pending |
| 6 | C2 | Measure the MSRV floor without `sysinfo` | pinned-toolchain build | pending |
| 7 | A2 | Decompose `UiState` into sub-states | gate + diff review | pending |
| 8 | B3/B1/B2/C1 | Product/operator decisions | — | blocked |
