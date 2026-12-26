# Changelog

All notable changes to OrsikTop will be documented here.

## [Unreleased]

## [0.9.2] - 2026-12-26

### Added

- **Basalt monitoring.** Identify the Basalt metrics schema, show reported slot
  context during Decode and at idle, and display Basalt's reported Decode rate.
  The last engine Prefill mean is labelled separately. Live Prefill and occupied
  context during Prefill remain dependent on validated server telemetry.
- **Portable Windows updates.** The Windows ZIP includes a sibling updater.
  Run `orsiktop update` in PowerShell to check the latest stable GitHub release,
  verify the archive's SHA-256 and replace the executable in place.
- Diagnostics lists every reported slot with an unambiguous ID.

### Fixed

- A dotted CTX or KV track shows known capacity with unavailable occupancy.
- Reject duplicate slot identities and preserve an unknown processing state.

## [0.9.1] - 2026-12-26

### Fixed

- Reject conflicting GPU identities and device indices in remote NVIDIA exporter data.
- Report unresolved Windows hybrid CPU topology as unknown.

### Changed

- Include version-specific Windows ZIP and checksum links in GitHub release notes.
- Extend remote exporter recovery and stale-data tests, and support Strata chat requests in the opt-in live test.

### Verification

- Automated tests cover HTTP exporter recovery and expiry of stale data. Live reconnect and stale-data behavior with a physical NVIDIA source remain unverified.

## [0.9.0] - 2026-12-21

### Added

- **Remote GPUs.** A remote GPU source (`gpu_sources=` in the config, `--gpu-source` for one run) reads the GPUs of another inference host without installing anything that keeps running there: `ssh://user@host` streams `nvidia-smi` over the user's SSH keys (`BatchMode`, reconnect with back-off), an `http(s)://` URL reads an NVIDIA DCGM exporter or `nvidia_gpu_exporter`. Sources match servers by host (`?host=` for SSH aliases).
- **VRAM per server.** The server strip and the selector show the VRAM of each server's box: this machine's GPUs for local servers, the remote source for remote ones.
- **REMOTE GPUs table.** Selecting a remote server with a source adds a table of that host's GPUs (utilization, VRAM, power, temperature, trend) above the GPU panels; a failing source shows its error there.
- `orsiktop diag` samples each remote GPU source once.
- Show verified live rate sources separately from request means and lifetime averages; add opt-in real-server long-context checks.

### Fixed

- Remote GPU: bound SSH output and update queues, reconnect on silent or closed streams, sanitize external display text and reject implausible GPU readings.
- Strata: preserve measured slot prefill rates; label the active request's prefill mean separately, honor the server-reported phase, and reject negative or incorrectly scoped counters.
- llama.cpp: retain the prompt chunk baseline when decode counters are absent; reset slot baselines when the backend or Strata session changes.
- SGLang: support the explicit realtime computed-token counter as a prefill fallback and reject mismatched KV pool rank sets.
- vLLM: reject conflicting duplicate engine readings and avoid counting a shared KV pool once per model.

- Short PREFILL and DECODE bursts remain visible in history graphs even when a subsequent zero falls within the same display column. Verified slot-derived live rates stay visible if the independent /metrics endpoint is unavailable.

- Ensure worker shutdown runs even after terminal or polling errors.
- Preserve original observation timestamps, avoid parallel scheduler double
  counting, reject impossible KV occupancy, and refresh summaries after
  reconciliation.
- Report remote GPU worker launch errors and discard expired remote GPU
  history samples, conflicting aggregate telemetry and old server stats after
  a known identity change.
- Remote GPU exporters: treat empty GPU identifiers as missing, rather than
  grouping unrelated GPUs under one empty UUID.
- Sample diagnostic rates over a counter interval.

- SGLang: deduplicate identical scheduler series and reject conflicting or
  negative aggregate observations without reporting partial totals.
- Strata: preserve known session identity through missing timestamps.
- Reject slot context occupancy above reported capacity and keep the active
  slot selected when its occupancy is unavailable.
- vLLM: retain engines with invalid metric values so incomplete aggregates
  remain unavailable.
- Report remote GPU shutdown failures; warn on malformed GPU-source JSON
  without echoing credentials or discarding valid settings.

### Changed

- Consolidate validation guidance, prioritize the actionable engineering
  backlog, and exclude hardware-dependent tests requiring explicit
  configuration from weekly hardware-free CI.

### Verification

- Linux CI: 757 Rust tests passed, 0 failed, 11 ignored; all 7 Python
  release-script tests passed.
- Real long-context inference, physical Windows NVIDIA telemetry and remote GPU
  sources still require live checks; fixture and build CI do not prove these.

## [0.8.0] - 2026-12-18

### Added

- **Live CPU clock on Windows.** The SYSTEM panel and `orsiktop diag` read the current clock from the PDH counters `Processor Information(_Total)` (`% Processor Performance` × `Processor Frequency`), as Task Manager does, instead of showing no clock. English counter paths keep it working on localized Windows.

### Changed

- **HISTORY** lanes show `NOW`, `AVG` and `MAX` columns under a header row, with a continuous baseline and a time axis. The header row is only drawn when it costs no lane, so PREFILL stays visible on short panels.
- **CORES** in the SYSTEM panel is a compact core strip with a `busiest` line instead of the full per-core grid. Where the grid is still used (48-column panel), cells drop the `%` sign so 24 threads fit as four columns of six rows instead of the dot heatmap.
- **PROCESSES** folds OS services (systemd, Windows services and similar) into one collapsible `system services` group. A search still lists every match individually.
- README: removed "next release" notes for features shipped in 0.7.0 and named the Windows CPU clock source.

## [0.7.0] - 2026-12-16

### Fixed

- **Idle SGLang shows 0.0 tok/s decode.** With no running request on any scheduler rank the DECODE value now reads `0.0 tok/s` like llama.cpp instead of `—`. An idle rank still never reports its stale last rate.
- **No decode burst when a llama.cpp request finishes.** llama.cpp adds a request's whole decode count to `tokens_predicted_total` only when it ends, while the slot counter resets. That sample used to put every token of the request into one second (a 100 tok/s stream showed 600 tok/s and the phase stayed `GENERATING` on an idle slot). Tokens the slots already showed live are now subtracted from the jump, so only the unseen tail is counted.
- Server URLs that differ only in their `#fragment` count as the same server, so they no longer bypass duplicate detection or take a second slot of the 16-server limit.
- The server editor rejects URLs with schemes other than `http` and `https` (for example `ftp://`, `file://`, `ws://`), which the poller could never reach.
- A failed attempt to start a per-server poll thread no longer panics the LLM worker; the server is retried on the next cycle.
- **Process RAM no longer counts a memory-mapped model.** The RAM column showed RSS, which includes the file-backed pages of an mmapped GGUF: llama-server read 25 GiB while the system had 3 GiB in use. It now shows private memory (`RssAnon + RssShmem` on Linux, the smaller of working set and private bytes on Windows).
- Under WSL2 and other hypervisors a known Intel hybrid desktop CPU (12th–14th gen) shows its real core count (i9-12900K: `16C/24T` instead of the guest's `12C/24T`). The CPU clock slot stays empty when the host has no live frequency.
- The SYSTEM load row leaves out POWER, temperature and IOW when the host does not report them (WSL2, Windows) instead of printing dashes that the frame cut off.
- A failed llama.cpp `/metrics` read no longer leaves a stale decode delta behind, so the first sample after the outage does not report a burst. A negative `n_tokens_max` gauge is ignored instead of showing as a `0` watermark.
- `orsiktop uninstall` recognises `$CARGO_HOME/bin` as a Cargo install directory when `CARGO_HOME` is set, not only `~/.cargo/bin`.

### Added

- **Auto failover between servers.** When the selected server goes offline and another monitored server is online, the dashboard switches to the first online one. A server picked in the selector while it was already offline stays selected.

### Changed

- The server strip folds offline servers (other than the selected one) into one `○ N offline` chip at the end.
- DECODE and PREFILL in the KPI row show the last rate of the 60 s window, dimmed and marked `last`, while their phase is idle, instead of `0.0`.
- MTP and SPEC rows (and `MTP OFF · ACC —` on narrow panels) are hidden when the server reports no speculative decoding.
- The per-core list has a legend (`thread · load %`) and a `%` on each value; the heatmap fallback names its glyph steps.
- RAM and VRAM history lanes use their own y range (shown next to the value, e.g. `13% 0–20`) so a flat series is no longer a thin band.
- Snapshot queues between the workers and the UI keep the newest readings when full ("latest wins"), so the dashboard resumes with current values after a stalled terminal instead of working through stale ones.
- SECURITY.md names the supported versions without version numbers; README and USAGE describe the current mockup-A layout.
- README covers the Windows ZIP, automatic vLLM and SGLang discovery, WSL2, the server strip with auto failover and the multi-GPU table, with new screenshots (including `assets/multi-gpu.png`).

## [0.6.0] - 2026-12-10

### Added

- Native Windows x64 build, portable ZIP and CI coverage. Windows uses NVIDIA NVML for device telemetry and Win32 snapshots for process thread counts and local llama.cpp discovery, with CPU/RAM and process metrics from `sysinfo`. Explicitly configured Strata, SGLang and vLLM endpoints are monitored as on Linux. Linux-only sources (procfs, sysfs, hwmon, DRM fdinfo, AMD and Intel GPU providers, CPU temperature and power, load average) report `—` on Windows instead of failing. Live NVIDIA verification on Windows is pending.
- **vLLM and SGLang fill the slot-shaped rows.** The context meter shows the shared KV pool (`KV`, tokens used / pool capacity), `AVG (LIFE)` and `TIME` show per-request prefill and decode speed from the servers' own timing metrics, `REQ (AVG)` shows the mean finished-request size, and `SLOTS` reads `batched` instead of `—`.
- **Multi-GPU table.** Hosts with two or more GPUs get a `GPUs · N detected` table under the header (mockup A): one row per GPU with utilization, VRAM and power meters, temperature and a utilization trend, the `LLM` tag on GPUs the selected server uses, and `▸` on the GPU the detail panel shows. A click on a row switches the detail panel to that GPU. NVIDIA rows use a light NVML read (no PCIe/clock/codec queries); the detail GPU is not read twice. GPUs without metrics say so instead of showing zeroes. Single-GPU hosts keep the previous view.
- **GPU attribution under WSL2.** WSL2's NVML lists no compute processes, so the server→GPU mapping stayed `—`. A server that holds `/dev/dxg` with the CUDA driver mapped is now attributed to the GPU when NVML sees exactly one; with several GPUs it stays unknown.
- **Auto discovery finds vLLM and SGLang.** Local `vllm serve` / `python -m vllm.entrypoints.openai.api_server` and `python -m sglang.launch_server` processes are discovered like `llama-server` (default ports 8000 and 30000), so they no longer need `--server` and get a GPU mapping from their process.

### Changed

- Restyle the dashboard: neutral dark background, rounded panel frames, one accent color per panel (GPU violet, LLM cyan, system amber, processes slate) and green/yellow/red reserved for states.
- Replace braille meters with thin line bars; history becomes stacked full-width lanes with filled area graphs; the GPU panel gets a utilization trend; the LLM panel opens with a KPI row and carries the model name in its title; the system panel lists every core with a small bar.
- Show a server strip in the header when more than one server is monitored.
- `q` now quits and `Esc` opens settings; `Esc` still closes any open dialog first.
- **Inference-first layout from 110 columns.** With at least 110 columns and
  room for every panel (about 40 rows connected, 32 offline), LLM INFERENCE
  sits on top at its native width with a new THROUGHPUT · 60 s panel beside
  it (decode above prefill, current value and window maximum). Below: GPU with
  a new SLOTS panel under it, SYSTEM beside them, then HISTORY (host graphs
  only; the LLM rates moved up) and PROCESSES. Narrower or shorter terminals
  keep the classic layout unchanged.
- **SLOTS panel.** One row per `/slots` entry: state (BUSY/IDLE), a context
  bar, percentage and `used / capacity`; the slot that supplies the CTX row is
  marked `*`. Without `/slots` the panel says so instead of inventing slot
  state; slots that do not fit end in a `+N more` line. In the inference-first
  layout it replaces the one-line slot overview of the LLM panel.
- **Throughput history maximum.** The displayed peak uses the measured 60-second maximum even at rates below one token per second.
- **Header names model and phase.** `OrsikTop · ONLINE · GENERATING
  Qwen3.8-27B @ 127.0.0.1:8080`: the request phase follows the link state for
  a connected, fresh sample, and the model precedes the endpoint. Offline, the
  header keeps `LLM ENDPOINT <endpoint>`. The `btop for local LLM Orks`
  tagline is gone from the header.
- **GPU rows drop whole fields when narrow.** A GPU panel narrower than its
  rows ends on a complete `LABEL value` pair instead of a word cut in half.
- Added regression coverage for the layout, width boundaries and measured throughput peak.
- **Backlog and risk register.** `docs/ENGINEERING_BACKLOG.md` records the
  structural debt, verification gaps and compatibility risks found in a
  full-repository review, with the evidence and the order they are closed in.
- **Test intent in one language.** The comments and assertion messages of the
  CFA-58 selector baseline and the CFA-90 display-width regression tests are
  English like the rest of `src/`; the CJK and accented fixture data stays as it
  is because it is the measured input. Test names, assertions and behavior are
  unchanged by the comment and assertion-message edits.
- **Live backend evidence.** `docs/BACKEND_VERSIONS.md` records live SGLang and
  vLLM runs on an RTX 4090 host (WSL2) with the server versions they were
  verified against.

### Fixed

- Split GGUF models no longer show the shard suffix (`-00001-of-00002`) in the model name.
- The dashboard header follows the selected server's address when switching
  between inference servers.

### Security

- Replace the yanked `serde` version with 1.0.230.
- Updated `url` to 2.5.9, `quinn-udp` to 0.5.16 and `rustix` to 1.1.6 for RUSTSEC-2026-0592, RUSTSEC-2026-0538 and RUSTSEC-2026-0486.

## [0.5.0] - 2026-12-07

### Added

- Monitor vLLM V1 request activity and token rates from per-engine Prometheus metrics.

- Monitor explicitly configured SGLang endpoints through their Prometheus metrics.

- Show NVIDIA per-process VRAM from NVML when the driver reports it.

### Changed

- Pair single-slot samples without allocating a lookup table.

- Pair slot samples in linear time and share process lists across snapshots.
- Retry unsupported inference metadata endpoints on the normal refresh interval.
- Show a gap when telemetry is missing from a history sample.
- Update `clap` to 4.6.10 and `sysinfo` to 0.40.5.

### Fixed

- Reset the SGLang prefill baseline when an individual metric series resets or the series set changes.

- Measure live LLM throughput using the receive time of each metrics or slots response.
- Preserve unknown slot activity and fall back to server counters when slot throughput is incomplete.
- Parse quoted Prometheus labels with spaces and escaped delimiters.
- Resolve Strata metric aliases within their canonical top-level group.

### Security

- Update the locked versions of `serde_json`, `url`, `rustix` and `quinn-udp`.
- Replace the yanked `pin-project-lite` version.

## [0.4.5] - 2026-11-09

### Added

- **Live smoke test for the NVIDIA provider** (`nvidia_real_system_smoke`,
  `#[ignore]`d, run with `cargo test -- --ignored nvidia_real`). The NVML
  provider has no `Sys` seam, so its fixture tests cover only the pure
  helpers (sanitize/clamp, MIG keys); the real sampling path — init,
  enumeration, selector resolution, slow properties — was never exercised
  against a live driver. The smoke asserts only the standing rule (a sample
  reports a device or a reason, never a fabricated reading), prints the rest,
  and skips hosts without NVIDIA hardware. Operator procedure recorded in
  `HARDWARE_TEST_MATRIX.md`. The test gate moves from 589 to **590**
  (581 run + 9 ignored).

### Changed

- **The PR gate builds the release profile.** The CI `rust` job runs
  `cargo build --release --locked`, so a change that only breaks the shipped
  profile fails before merge instead of at tag time (#124).
- **Loopback LLM endpoints bypass the ambient HTTP proxy.** With
  `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` set and no matching `NO_PROXY`, a
  server on `127.0.0.0/8`, `::1` or `localhost` was polled through the proxy.
  `LlamaMonitor` now disables proxies for loopback endpoints only; remote
  endpoints keep reqwest's environment-proxy behavior (#126).
- **sysinfo 0.39.6 → 0.40.1.** `System::new()` is fallible in 0.40; the fast
  worker retries it every cycle and keeps the last published system and
  process values while it is unavailable. GPU and LLM telemetry are
  unaffected (#121).
- The hardware test matrix lists the current ignored suite (four live smokes,
  five further ignored tests) instead of historical counts (#127).
- Four new regression tests (#123, #126): the Rust gate is now **610**
  (601 run + 9 ignored).

- Production sampling now explicitly disables sysinfo's per-thread task rows.
  Process CPU/memory and the dynamic `THR` column remain process-level; shared
  DRM FD tables are no longer scanned once per thread. The worker and profiler
  share one refresh-kind definition; `ORSIK_PROCESS_PROFILE_TASKS=1` selects the
  legacy diagnostic comparison only.
- Tag releases must pass the reusable CI workflow (Rust checks, Python script
  tests, audit, deny and MSRV) before planning or publishing with write access.
- Empty, expired, missing and held history values render `—`; real zeroes stay
  zero. Past graph points are retained without presenting them as current data.
  Snapshot documentation now states the actual bounded FIFO/drop-new behavior.
- The installer checksum patch is byte-idempotent, migrates repeated legacy
  guards and refreshes checksum entries for the modified installer as well as
  the updater. Offline shell tests reject tampered downloads before install.
  The Rust gate is now **606** (597 run + 9 ignored), plus seven Python tests.

- The opt-in process-collection benchmark supports bounded repeated component
  profiling, FD/readlink/fdinfo counters and a diagnostic comparison without
  sysinfo task enumeration. Production sampling is unchanged. The measured
  process/FD-load results and tracing limits are recorded in
  `docs/PERFORMANCE_BASELINE.md`.

- **Declared `rust-version = 1.95`.** The floor was previously implicit, set
  by the dependency set (sysinfo 0.39.6 requires 1.95). CI now builds the
  main gate on a pinned stable (1.99.1) and checks the declared floor in a
  dedicated MSRV job.
- **Ratatui trimmed to its minimal feature set** (`default-features = false`,
  features `crossterm` and `layout-cache`). The UI uses only the crossterm
  backend and the base widgets (Paragraph, Block, Borders, Clear); the
  calendar widget, the `st!`/`stylize!`/`layout!` macros and the
  termwiz/termina backend tree are no longer pulled in. Cargo.lock shrinks by
  69 crate entries, which shrinks the audit and SBOM surface to what is
  actually compiled. No behaviour change.
- **Release profile strips symbols** (`[profile.release]` with `strip = true`).
  The `[profile.dist]` thin-LTO section inherits it; shipped release binaries
  carried debug info the TUI never uses. `panic = "abort"` was deliberately
  not set — unwinding keeps the graceful-degradation rule for telemetry paths.
  No behaviour change; smaller artifacts.
- **Mock backends share their HTTP primitives** through the new test-only
  `src/testutil.rs` (`#[cfg(test)] mod testutil`): request-line reading, the
  status-reason table, one response writer. The three harnesses
  (`src/app/tests/mod.rs`, `src/app/tests/soak.rs`, `src/llama/tests/monitor.rs`)
  each carried a copy, `src/diagnostics.rs` a fourth, `src/llama/tests/monitor.rs`
  four inline copies of the parser inside one file; `llama/http.rs`'s `serve_200`
  is a fifth and stays as it is, because it deliberately writes a response
  without a `Content-Type`. What is genuinely harness-specific — the mode enums, the
  request counters, the soak port re-bind, thread-per-connection accounting, the
  backend's self-expiring deadline — stays with the harness that asserts it, so
  a consolidation cannot quietly remove an asserted guarantee. No test renamed,
  added or removed; the gate count is unchanged.
- **`clap` caret raised to the resolved minor** (`"4.5"` → `"4.6"`). Cargo.lock
  is on 4.6.7, so the manifest read behind the lock and version audits reported
  a line that does not describe the build graph. Lock unchanged, no behaviour
  change.
- **CI runs the ignored tests weekly** (`.github/workflows/scheduled.yml`, Mondays
  03:13 UTC plus `workflow_dispatch`): the leak probe, the perf baseline and the
  short soak (`ORSIK_SOAK_SECS=120`, single-threaded), plus a 60 s libFuzzer run of
  the Prometheus parser. `discovery_real_system_smoke` is skipped because runners
  have no GPU — hardware evidence stays an operator concern
  (`HARDWARE_TEST_MATRIX.md` §5). The ignored set ran locally on the dev box:
  7/7 green in 398 s.
- **`ServerSpec` and `LocalServerIdentity` moved to the domain layer.** The one
  cycle in the module graph was `app` ↔ `ui`: the UI overview and the
  diagnostics probe consumed `ServerSpec`, a type owned by `app::server`. The
  struct (and `LocalServerIdentity`, which it carries) now live in
  `src/domain.rs`, the base layer both sides already import from;
  `discovery_llm` and `app` re-export the names so their own code and test
  modules keep their existing paths, and `ui`, `diagnostics` and `main` import
  them from `domain`. `LocalServerIdentity` stays its own type rather than
  aliasing `ProcessIdentity`: its `start_time` is raw `/proc` stat field 22 in
  clock ticks, compared without conversion, while `ProcessIdentity` carries
  epoch seconds. No behaviour change, no test renamed or moved; the gate count
  is unchanged.

### Fixed

- **A panic in an LLM poll thread reaches the coordinator.** It used to end
  the per-server poll thread silently, leaving that server's state stale
  with no report. The poll body now runs under `catch_unwind` and a panic
  becomes a `connected = false` error sample carrying the payload, like any
  other poll failure; the next cycle polls again (#123).

- Additional server URLs now round-trip through a JSON `servers=` array,
  including commas in credentials, paths and queries. Legacy comma-separated
  lists remain readable; old application versions cannot read the new format.
- Server-set reconciliation uses immutable poll-slot metadata instead of
  waiting for the monitor mutex held by an in-flight HTTP request. The restart
  regression test now exercises the production poll-slot rebuild path. The
  soak checks monotonicity after generation filtering: independent polls can
  finish out of order, and a direct UI-drain regression confirms a late old
  result cannot overwrite a current one.
- Server-to-GPU render-node attribution requires matching character-device
  numbers, not a matching filename. Regular files and unrelated devices cannot
  impersonate a GPU; aliases of a verified render device remain supported.
- A failed temporary config creation no longer deletes an existing file or
  symlink at the colliding name. Forward/backward settings navigation is now
  symmetric across every field. Ten new regression tests bring the gate to
  **600** tests (591 run + 9 ignored), with no existing test removed.

- **Hardware matrix inventory updated to the current smokes.** The smoke table
  still described `nvidia_real_system_smoke` as a single-sample print (it now
  walks the NVIDIA ordinals, see the entry below) and carried two stale line
  anchors. Added the dated operator records the 2026-10-28 `cf-desktop` visit
  produced — the full ignored suite run (9/9 green with all four hardware
  smokes executing, including the i915 provider smoke and the discovery smoke
  on a hybrid host) and the first scheduled-job run in CI (8/8 green plus a
  clean 60 s fuzz run, recorded as harness evidence and explicitly not as
  hardware evidence). No code change.
- **The NVIDIA live smoke selected the wrong device on a hybrid host.**
  `nvidia_real_system_smoke` iterated the BDF-sorted discovery list and passed
  that position as `GpuSelector::Index`, but `Index` counts *NVIDIA* devices (the
  legacy NVML ordinal). On `cf-desktop` (i915 iGPU at `0000:00:02.0`, RTX 4090 at
  `0000:01:00.0`) it asked NVML for device 1 of one and printed
  `available=false … no NVIDIA GPU matches the selection` while the 4090 was
  present, and the standing-rule assertion accepted that as a reason. The smoke
  now walks the NVIDIA ordinals, prints `ordinal=` beside the BDF, and requires
  that when NVML answers for one NVIDIA device it answers for every discovered
  one, so a smoke that sampled nothing cannot pass. Product code is unchanged:
  `resolve_discovered` already maps `Index` to the n-th NVIDIA device and its
  test pins that. Found by the first live run of the smoke added in PR #112; the
  re-verified NVIDIA row (driver `615.71.09`, `nvidia-smi` cross-check) is
  recorded in `HARDWARE_TEST_MATRIX.md`.
- **Documentation housekeeping.** The test-count baselines in
  `LIVE_VS_FIXTURE.md` and `TELEMETRY_VERIFICATION.md` are marked as
  historical and the pinned gate (**589** = 581 + 8 at that time; it is 590
  now, see the Added section) is stated alongside
  them. Line anchors in the hardware documents now note they predate the
  `ui.rs`/`app.rs`/`llama.rs` decomposition (PR #98); stale anchors were
  updated to their post-split locations, the commit hash for the S23 TUI
  change was corrected (`88a7efc` → `a48596a`), `S0_AUDIT.md` carries a
  historical banner, `SOAK_HARNESS.md` points at `src/app/tests/soak_scenarios.rs`,
  `PERFORMANCE_BASELINE.md` cross-references the post-split modules, and the
  `DEVELOPMENT.md` module table gained the `ui/dialogs.rs`, `ui/llm.rs` and
  `ui/processes.rs` rows.
- **`uninstall` classifies install-directory entries instead of following
  symlinks.** The entry list is built with `symlink_metadata`: regular
  binaries are removed as before, a symlinked entry is reported as skipped
  (`skipped <path> (symlink; not removed)`) instead of being treated as an
  install binary because `is_file()` followed the link. A manipulated install
  directory can no longer make the removal decision depend on the type of a
  link target. Regression test with a symlink pointing outside the install
  directory; the gate stays at 589 (581 + 8).

## [0.4.4] - 2026-10-26

### Changed

- **Re-release of 0.4.3.** No code changes. The release pipeline now patches
  the asset copies that the release step actually uploads, so the published
  installer and `sha256.sum` carry the updater SHA-256 verification that
  0.4.3 promised but did not ship.

### Security

- **v0.4.3 assets are superseded.** The v0.4.3 installer did not verify the
  `orsiktop-update` SHA-256 because the workflow patched a directory the
  release step never uploaded. v0.4.3 remains available but is superseded by
  this release; its tarball and updater checksums were valid. Install from
  v0.4.4.

## [0.4.3] - 2026-10-26

### Changed

- **Clear LLM hero line.** The panel now leads with state, decode rate,
  prefill and context; the duplicated LIVE/header rows are gone. Only the
  active decode rate is bright green.
- **Consistent color roles.** Neutral values use white/muted; cyan is reserved
  for memory/context; spec tags and clocks are no longer cyan.
- **LLM rates in the history panel.** GPU/VRAM/DECODE and CPU/RAM/PREFILL share
  the 3x2 history grid on normal widths.
- **Clearer process table and focus.** Active sort is shown without bracket
  chrome, group counts move out of the PID column, inactive names use `MUTED`,
  the process pane has the focus border, and wide footers list `s` and refresh
  keys.
- **Independent server polls.** A slow server no longer delays the next poll of
  healthy servers; one in-flight request per server stays bounded.

- **Parser fuzzing.** A libFuzzer target for the dependency-free Prometheus
  parser lives under `fuzz/`; 3 000 deterministic mutations over the
  Prometheus/Strata seeds also run in the normal test gate.

### Security

- **Updater lookup is sibling-only.** `orsiktop update` no longer falls back to
  a same-named binary on `PATH`, preventing local command hijack.
- **Installer verifies the updater.** The generated shell installer now checks
  the separate `orsiktop-update` SHA-256 and fails closed without `sha256sum`;
  the aggregate `sha256.sum` includes the updater.
- **Config stays private.** Every config save forces `0600`, including when an
  existing config was world-readable and may contain credential-bearing URLs.
- **Telemetry paths no longer panic.** DRM/GPU invariant unwraps were replaced
  with graceful skips or `None`.

## [0.4.2] - 2026-10-18

### Added

- **Snapshot drop visibility.** The footer shows `DROPS fN lN` when a fast or
  LLM snapshot was dropped because its bounded channel was full, making
  backpressure observable instead of silent. The counters stay hidden on
  healthy runs.
- **Clean current-SHA release baseline.** The release binary is measured on an
  idle `cf-desktop` with an active RTX 4090, including NVML/driver threads:
  16 servers use 5.49 % of one CPU, 39.12 MiB RSS and peak at 67 threads.
- **Long soak validation.** The 16-server long soak passes with peak 78
  threads, flat RSS and 1.2 s shutdown.
- **4-hour release soak.** Four servers run for `14400 s`: threads stable at
  mean 8.02 (max 24), RSS ends below its first-window value, poll cycle
  1000.07 ms, shutdown 32.9 ms. No leak; CPU is not a clean baseline because
  foreign load rose during the run.
- **PERF-02 thread peak measured.** At 16 servers / 250 ms the release binary
  peaks at 75 threads (mean 20.66), uses 11.1 % of one CPU, and holds a 250.1 ms
  poll cycle. The thread-per-poll architecture stays; no pool without a
  measured long-run trend.
- **Evidence docs rebaselined.** Runtime, performance, hardware, telemetry and
  CI-hardening evidence now name the current SHA, test count and confirmed
  CodeQL state.

### Changed

- **Read-only release planning on pull requests.** Release planning now runs in
  `release-plan.yml` with `contents: read`; `release.yml` is limited to `main`
  and tag pushes, so pull requests never receive the write scope used to create
  a release.

### Fixed

- **Worker failures are visible.** The dashboard now distinguishes an empty
  queue from a disconnected fast or LLM worker and returns a concrete error
  instead of continuing with stale telemetry. Bounded shutdown preserves panic,
  timeout and watcher-disconnect outcomes.

## [0.4.1] - 2026-10-17

### Added

- **Additional LLM servers in Settings.** Add, edit and remove extra endpoints
  in the TUI, with duplicate detection, save/cancel and live adoption without a
  restart. Up to 16 servers are monitored; extra endpoints are retained and
  marked *not monitored*. Labels and draft input are redacted.
- **Multi-server soak harness and runtime-risk analysis.** Opt-in tests cover
  concurrent polling, server churn and failure modes.
- **Release-binary benchmark.** Reproducible benchmark and optimization
  decision records for release builds.
- **Width regression tests.** Wide/CJK characters, combining marks and narrow
  layouts are pinned by TestBackend tests.

### Fixed

- **REQUEST prompt no longer falls back to context occupancy.** Only real
  prompt progress (`n_prompt_tokens_processed`, or Strata `live` fields) is
  shown; otherwise it stays `—`.
- **No fabricated CACHE percentage.** The absolute cached-token counter stays;
  the ratio cell is `—` because no supported backend guarantees that cached
  tokens are a subset of prompt tokens.
- **Activity phase is not guessed.** `IDLE` requires positive evidence; a
  connected server without evidence shows `UNKNOWN`, while offline or
  never-answered servers show `—`.
- **Held samples are marked `STALE`** during the offline grace window and their
  rates are not shown as live.
- **Settings preview redacts credentials.** Userinfo, path and query values are
  masked; stored endpoints keep their values unchanged.
- **Scheme-less endpoints save again.** Changing an endpoint without a port no
  longer collapses `8080` to `80`.
- **Table cells use terminal columns.** Wide/CJK characters and combining marks
  no longer shift or split cells in the process list, system panel, server
  selector or settings dialog.

### Changed

- **Security dependency updates:** `rustls` 0.23.46 (RUSTSEC-2026-0346 through
  RUSTSEC-2026-0349) and `serde_json` 1.0.154.
- Rebuilt the README around quick start, everyday use and explicit compatibility
  limits. Moved installation, usage/telemetry and development references into
  dedicated guides under `docs/`, replaced outdated version-output examples,
  and refreshed dashboard/server-selector screenshots from live Qwen3.8-27B
  inference on the test desktop's RTX 4090. No runtime behavior changed.
- Use a fixed Apache-2.0 README badge linked to `LICENSE` rather than a
  dynamic GitHub-license lookup, avoiding transient lookup errors in the badge.
- Redact the internal tailnet address, user home paths and operator artifact
  roots from public evidence documents, and ignore common local secret-file
  patterns. No credentials were found in the repository; no runtime behavior
  changed.
- Refresh the security policy's supported-version table for 0.4.x and remove
  the redundant `homepage` manifest key that produced a Cargo warning.
- Harden release automation: default token permissions are read-only, write
  access is scoped to tag/release jobs, and the cargo-dist installer no longer
  receives `GH_TOKEN`. The automatic `Release v…` path on `main` was removed;
  releases now require an explicitly pushed `v*` tag. Repository settings
  require SHA-pinned actions and protect `v*` tags from deletion or
  force-updates. The release plan and build-matrix jobs now verify the pinned
  cargo-dist archive with its SHA-256 checksum and use that binary directly;
  `GH_TOKEN` in the build job is scoped to the build step.

## [0.4.0] - 2026-10-13

### Added

- **Scrollable server selector.** `s` opens a selector that lists every known
  server with its connection state, activity phase, measurement age, backend
  type, slot counts, context and throughput. Up/Down scroll with a visible
  marker that stays in view, Enter selects and Esc closes. On terminals too
  small for the full list a reduced variant is drawn instead of a dead end.
- **Compact layout for small terminals.** Between the compact floor (54x16) and
  the full dashboard floor (72x22) the reduced layout is drawn rather than the
  "terminal too small" notice; only below the compact floor does the notice
  remain. The narrowest width still fits the compact LLM/context summary line.
- **Per-server activity phase, measurement age and backend type.** The selector
  and overview show each server's own state without switching to it. Missing
  evidence stays unavailable (`—`) and is never rendered as a guessed `IDLE`.
- **Hardware and UX evidence documentation.** `docs/HARDWARE_TEST_MATRIX.md`
  states the evidence level per telemetry path (live-verified vs fixture-only vs
  not implemented), `docs/UX_EVALUATION.md` records the evaluated UX findings and
  the baseline regression tests behind them, and `docs/LIVE_VS_FIXTURE.md` is the
  live-vs-fixture verification matrix.

### Fixed

- **The context high-water mark is no longer shown as the current occupancy.**
  CTX `used` comes only from a slot's direct `n_prompt_tokens`; the high-water
  mark (`llamacpp:n_tokens_max`) appears only as a named watermark, never as the
  current figure. A slot that reports no direct occupancy leaves `used`
  unavailable (`—`) instead of borrowing another number.
- **Narrow LLM panels keep the full CTX pair visible** instead of truncating the
  tail of the line, so `used / capacity` stays readable down to the compact
  width.

### Changed

- **Repaints happen only when the rendered view changes** (dirty-only redraw)
  instead of on a fixed cadence; the refresh control still sets the upper bound.
  At a 1000 ms refresh this is roughly 4 to 5 repaints per second in practice.
- **The DRM fdinfo scan allocates less per file descriptor**, lowering the cost
  of the per-process GPU-usage pass on machines with many open descriptors.
- **`src/ui.rs` and `src/llama.rs` were split into cohesive submodules** and
  their imports made explicit (no more wildcard re-exports). Behavior-preserving
  and purely internal; the wildcard suppression `#[allow(unused_imports)]` is
  gone, so a dead import in either module is now a compiler warning again.

## [0.3.2] - 2026-10-09

### Fixed

- Context **occupancy** is no longer inferred from request-processing progress.
  The CTX `used` figure comes only from a slot's direct `n_prompt_tokens` field
  (the server's reported slot prompt-context footprint); the
  `n_prompt_tokens_processed` + decoded progress counters are no longer summed
  into it. A slot that reports no direct occupancy leaves CTX `used` unavailable
  (`—`), never a fabricated value, while the progress counters still feed the
  REQUEST row and live throughput. A present `n_prompt_tokens: 0` is kept as a
  real zero.

### Added

- Strata context support for the newer `/slots` schema, which adds
  `n_prompt_tokens` — the slot's reported prompt-context footprint, retained
  after a request ends (this is the server's reported figure, not an exact
  physical KV-cache measurement) — shown as `used / capacity`. Strata 0.1.40
  predates that field and reports only `id`, `n_ctx` and `is_processing`, so its
  CTX `used` stays unavailable (`— / 196608`) rather than fabricated; this is an
  upstream API limitation and no Strata upgrade is required for OrsikTop to
  operate. On such a version the active request's prompt length and generated
  progress are shown in the REQUEST row, reusing the already-fetched `/metrics`
  `live.prompt_tokens` / `live.generated` — never as CTX occupancy. Context
  capacity can also fall back to Strata's `engine.max_context` (or
  `engine.context`) when `/props` omits `n_ctx`.

## [0.3.1] - 2026-10-09

### Added

- Native support for the Strata inference server's JSON `/metrics` API
  (verified against Strata build 0.1.40). A working Strata server previously
  showed as online with "metrics unavailable" because its single-line JSON body
  was parsed as llama.cpp Prometheus text, which yielded no samples.
  `orsiktop` now detects the JSON telemetry object and maps its cumulative
  `totals` counters (prompt/generated tokens, prompt/decode milliseconds) into
  the existing throughput pipeline; a Strata counter reset (`totals.since`
  change) or a wire-format switch resets the counter baseline instead of
  reporting a false spike. Fields Strata does not expose (context
  high-water mark, active requests, cache tokens) stay unavailable (`—`) rather
  than a fabricated zero; llama.cpp Prometheus telemetry and its counter-delta
  live rates are unchanged.

  Strata live throughput is reported as follows:

  - **Live decode (windowed):** while Strata reports `state=generating`, the
    LIVE decode rate is Strata's own windowed `live.tok_s`
    (`live.tok_s_window_s` seconds). It is *not* derived from counter deltas —
    Strata's cumulative `totals` advance only at/near request completion, so a
    delta over a poll interval would read as zero during generation and spike at
    completion.
  - **Idle / prefill:** the live decode rate is unavailable (`—`) rather than a
    stale value carried over from the previous request. Strata exposes no
    instantaneous prefill rate.
  - **Means (not shown as instantaneous):** `live.tok_s_mean` (per-request mean
    decode rate) and `live.prefill_tok_s_mean` (per-request prefill mean) are
    deliberately not surfaced as live speeds.
  - **Averages (counter-derived):** the AVG (LIFE) prompt/generation rates are
    derived from Strata's cumulative `totals` tokens and millisecond timings, as
    for llama.cpp.
  - **Phase labeling:** Strata's own `live.state` drives the STATE label —
    `PREFILL` while the prompt is being read and `GENERATING` while decoding,
    even when the windowed rate momentarily reads zero. An unrecognised or
    absent state leaves llama.cpp's activity heuristics unchanged.
  - **Model and detection:** a Strata endpoint is identified from its JSON
    `/metrics` shape, and its model alias is read from `/props` as for
    llama.cpp. llama.cpp Prometheus telemetry and its counter-delta live rates
    are untouched. (The generic slot-counter abstention below also benefits a
    llama.cpp server whose slots omit token counters, replacing a previously
    fabricated `0.0` with unavailable.)

### Fixed

- A server whose `/slots` entries carry no token counters (such as Strata's
  `/slots`, which exposes only `id`, `is_processing` and `n_ctx`) no longer
  reports a fabricated live `0.0 tok/s`. The per-slot live-throughput path now
  abstains for a dimension that no paired slot ever reported, so the rate stays
  unavailable (`—`) instead of a measured zero, and the aggregate `/metrics`
  path is used when it can supply the value. This also removes the latent
  permanent `0.0` the slot path would otherwise have shown for Strata.

## [0.3.0] - 2026-10-09

### Added

- Multi-server diagnostics: `orsiktop diag --servers` prints a read-only
  overview of every monitored endpoint (up to the 16-server cap) — connection
  state, model, slots, context and the verified local GPU association where
  trustworthy evidence exists (a remote or non-local endpoint shows the
  association is not evaluated, distinct from a local process that could not
  be attributed). Probes reuse the existing bounded llama timeouts and run
  concurrently (one scoped thread per server), so one unreachable server does
  not hide the healthy ones. Configured endpoints past the cap are listed as
  *not monitored* (never probed, availability not claimed), so they are never
  confused with offline endpoints. All endpoints are redacted (`safe_endpoint`)
  and no secrets are printed. The default `orsiktop diag` sections are
  unchanged apart from the fix below.
- Multi-server monitoring: OrsikTop now monitors every locally discovered
  llama.cpp server and every configured endpoint at once, instead of a single
  selected server. Additional endpoints can be listed in the config with
  `servers=http://a:8081,http://b:8082` (the existing `server=` remains the
  primary and is fully backward compatible).
- A server selector (press `s`) lists all known servers with their connection
  state, slot counts, context and throughput; Up/Down highlight, Enter selects
  and Esc closes. The header shows the selected server as `[n/N]` when more
  than one server is monitored, and the details/LLM panels keep showing the
  selected server.
- Per-server outage isolation: an unreachable server is shown as offline and
  does not affect the others; monitoring of a healthy server continues while a
  slow one times out, and each server keeps its own counter baselines, slot
  identities and connection state, so telemetry never crosses server
  boundaries. Counters resume from a clean baseline when a server returns.
- Per-server telemetry histories kept in memory for the duration of the run:
  every monitored server accumulates its own throughput history even while it
  is not selected, and switching the selected server (or back) preserves each
  server's history instead of clearing it. A proven same-endpoint restart
  starts a fresh history boundary, and histories of servers that disappear are
  removed, so memory stays bounded (16 servers × bounded samples).
- Configured endpoints beyond the 16-server monitoring cap are no longer
  dropped silently: the header shows `· N over limit` and the server selector
  lists them under "NOT MONITORED — limit reached" (endpoints redacted). They
  are not polled, and the saved configuration is not rewritten.
- Selected-server GPU attribution: the GPU association shown for the selected
  server is derived only from its verified local process identity (PID + start
  time) through the existing NVML compute-process and DRM render-node evidence,
  and follows the selected server when you switch (press `s`). Several GPUs are
  shown as a set. A remote or otherwise unverifiable server shows `—` (not
  determined) — never a guess from the model name, port, server order or global
  utilization. Device-level utilization is never presented as process-level
  usage, and a local endpoint that is also auto-discovered keeps its
  association.

### Fixed

- `orsiktop diag` no longer prints a fabricated slot count when `/slots` is
  unavailable: the probe previously reported `0 busy / 0 total` for a server
  whose `/metrics` answered but whose `/slots` did not, the same fabricated
  zero the TUI already avoids. It now shows `—` (or `—/N total` from `/props`
  when known). Likewise an unknown context capacity renders `—` instead of
  `used/0`.
- The multi-server selector no longer shows a fabricated `S 0/0` for a server
  whose `/slots` endpoint is unavailable (for example when only `/metrics`
  answers, or the server is offline). Unknown slots now render `S —/—`, or
  `S —/N` when `/props` still reports the total, while a valid `/slots` array —
  including a genuinely empty one — keeps its real `busy/total`.
- Server-influenced free text (transport/framing error detail) now passes
  through one display-safe boundary before it can reach the TUI or
  `orsiktop diag`: terminal control characters (ANSI/ESC, CR, LF, tab, NUL) are
  removed and the length is bounded, so a malformed or hostile response cannot
  inject escape sequences or forge report lines. Server-supplied model names
  were already sanitized this way, and URLs in endpoints and errors remain
  redacted separately.
- Stale telemetry is rejected: a GPU mapping or LLM sample produced for a
  previous server session is tagged with a generation and is not applied to the
  newly selected server, and a same-port restart that reuses a PID does not
  inherit the earlier process's GPU association (`(pid, start_time)` is
  revalidated).

## [0.2.10] - 2026-10-08

### Fixed

- A reachable `/metrics` endpoint no longer turns an individually missing metric
  into a fabricated `0`: every metric-derived value is now optional, and an
  absent metric renders as `—` in the TUI and `orsiktop diag`, while a metric
  that was genuinely reported as `0` still shows `0`.
- Live and lifetime throughput become `—` when the aggregate counters are
  absent instead of reporting a confident `0 tok/s`; a missing counter is never
  stored as the delta baseline, so a reappearing counter cannot produce a
  spurious throughput spike.
- Speculative acceptance requires both a present draft delta and a present
  accepted delta; a missing accepted counter is unknown, not `0 accepted`.
- GPU hwmon selection breaks equal-score ties by hwmon name rather than raw
  directory enumeration order.
- A per-slot prompt or decode counter that temporarily disappears is no longer
  stored as a `0` baseline, so reappearance cannot fabricate a catch-up
  throughput spike; the two counter dimensions are tracked independently and a
  reset/decrease is unavailable rather than `0`.
- `request_prompt_tokens`/`request_generated_tokens` are unavailable (`—`) when
  any contributing busy slot lacks that counter, instead of silently treating
  the missing contribution as zero; idle slots do not affect the busy total.

## [0.2.9] - 2026-10-07

### Changed

- NVIDIA MIG identity is handled honestly: a modern opaque `MIG-<uuid>` and the
  legacy `MIG-<GPU-UUID>/<GI>/<CI>` form are both recognized, `MIG-…` parses to
  a UUID selector (never a PCI BDF) and resolves through the parent's MIG
  device. GI/CI are read only from the legacy encoding; an opaque UUID never
  fabricates them, and process→child attribution degrades to the physical
  parent rather than guessing.
- CPU topology and per-CPU usage are aligned by kernel CPU id, so affinity,
  cpusets and offline holes no longer shift the heatmap; capacity/SMT
  classification and physical-core grouping tolerate offline holes.
- RAPL package power reads all zone baselines, waits one measurement window and
  divides by the actual elapsed interval.

### Fixed

- An unknown context occupancy renders the CTX meter as unavailable (`—`),
  never a fabricated `0.0%`; a missing `/metrics` watermark is `None` so it
  cannot look like a real zero.
- A DRM engine counter reset (busy ns or cycles reading lower) is unavailable
  for that sample instead of a fabricated `0%`; the baseline is updated so the
  next sample recovers.
- Server-controlled model strings are sanitized for the TUI and `orsiktop diag`
  (control characters removed, length bounded); the networking endpoint is
  unaffected.
- `--gpu` help no longer implies NVIDIA-only selection; `gpu-…`/`mig-…` prefixes
  are canonicalized to their NVML case.

### Removed

- The unused `Metric<T>` domain abstraction (never referenced outside its own
  definition).

## [0.2.8] - 2026-10-06

### Changed

- The TUI header now redacts the monitored endpoint (credentials, path and
  query are never shown); the settings preview reflects the endpoint's real
  scheme.
- The main CTX pair is optional: a `/slots` entry with no usable occupancy
  shows `—` instead of a fabricated `0`, and the CTX percentage is clamped.
- CPU topology is derived from the kernel's online CPU set, so affinity,
  cpusets and offline CPUs classify the right cores.
- RAPL package power is summed across all readable package zones
  (multi-socket hosts report the total).
- GitHub Actions are pinned to commit SHAs.

### Fixed

- CPU frequency weighting now accepts the kernel's space-separated
  `affected_cpus` format, not only the cpumask form.
- llama.cpp endpoint URLs are built from origin plus path, so a base with a
  path or query no longer corrupts `/metrics`, `/props` and `/slots`.
- Duplicated DRM file descriptors of one client are counted once (no double
  memory/engine attribution).
- An unmeasurable RAPL window (counter reset or zero window) is reported as
  unavailable instead of `0 W`.
- Intel `limit_reason` is `—` when the underlying source is unreadable.
- PCI BDFs are lower-cased at ingress, so `--gpu 0000:AB:CD.0` matches.
- Process program/command metadata refreshes across `execve`.
- `/proc` reads tolerate a non-UTF-8 `cmdline`/`stat`.
- llama.cpp responses are size-bounded and redirects are disabled.
- GPU temperatures keep their sign (sub-ambient readings are real).
- An unparseable llama-server `--port` is no longer silently treated as 8080;
  process discovery guards PID reuse; `--gpu`/`--gpu_index` no longer conflict
  via environment variables.
- Additional regression tests for config persistence (cross-process save
  races, dangling symlinks).

## [0.2.7] - 2026-10-05

### Added

- `orsiktop diag` now reports whether `/metrics` is available; without it the
  context watermark prints as `—` and no throughput rate is fabricated.

### Changed

- Configuration is now written atomically: the new content goes to a
  temporary file in the config directory and is renamed over the config in a
  single step. A failure before the replace leaves the previous file
  untouched and the temporary file is removed; the temporary file is created
  `0600` before the content is written, both it and the directory entry are
  flushed to disk, an existing config's file mode is preserved (a new config
  is created `0600`), and a symlinked config keeps being written through to
  its real target (a symlink loop is refused instead of overwriting a link).
- A missing config still falls back to the built-in defaults silently. Any
  other read error (a directory in place of the file, permissions, invalid
  UTF-8) is now reported understandably and without exposing the file's
  contents; the existing migrations (`server=`, `gpu_index=`) and CLI
  overrides are unchanged.
- NVML slowly-changing properties (power limit, PCIe link speed/width) keep
  their last good value per field when a single lookup fails; only fields
  read successfully this cycle are refreshed.
- `RealSys::read_dir` now drops only an unreadable directory entry instead of
  failing the whole listing; an unreadable directory is still `None` and a
  readable, empty directory is still an empty list.

### Fixed

- llama.cpp IPv6 loopback endpoints (`[::1]`) now use the local process
  SPEC-CLI fallback exactly like IPv4 (`127.0.0.1`).
- A metrics-disabled or failing llama.cpp server keeps its `/slots` context,
  slot overview and context usage visible; `/metrics`-derived values are
  shown as unavailable (`—`) instead of a fabricated zero. The first sample
  after a `/metrics` outage no longer reports a rate averaged over the whole
  outage, and an empty `/metrics` body is treated as unavailable rather than
  as real zeroes.
- A disappeared llama.cpp slot now forces the aggregated `/metrics`
  throughput fallback even when the surviving slot's task did not change.
- An unreadable `/proc/loadavg` is reported as unknown (`—`) instead of a
  fabricated `0.00 / 0.00 / 0.00`; a real zero load still renders as `0.00`.
- GPU discovery and process-to-GPU attribution now accept both the 4-digit
  and 8-digit PCI domain forms and canonicalize them identically, so a device
  is no longer dropped or mis-keyed on hosts that report an 8-digit domain.
- A panic in one llama.cpp fetch task no longer kills the LLM worker: the
  failed endpoint becomes an error outcome and sampling continues.

## [0.2.6] - 2026-10-01

### Added

- Multi-slot llama.cpp servers (`--parallel > 1`) now show which slot
  supplies the displayed CTX value: the CTX row gains a compact `S<n>` tag
  naming the selected slot by its own `/slots` `id` (e.g. `CTX … 68.4%
  S1 78,800 / 115,200 tok`). The tag appears only with two
  or more slots and a known slot identity — single-slot servers keep the
  compact row, a slot without an `id` field prints no number, and on very
  narrow terminals the tag is dropped before any context value is.

- Multi-slot llama.cpp servers (`--parallel > 1`) now also show a compact
  per-slot context overview directly below the CTX row, reusing the same
  `/slots` poll (no extra request): `SLOTS S0 58.7k* S1 34.2k`. Each entry
  names the slot by its own `/slots` id (real IDs, never array positions,
  ordered by id), busy slots are highlighted and idle ones dimmed, and the
  slot supplying the main CTX row is marked with a trailing `*`. When slot
  capacities differ the entry switches to `used/capacity` form
  (`S0 58.7/115.2k* S3 34.2/70.1k`) instead of hiding the difference; absent
  values print `—` instead of a fake zero, and non-fitting entries are
  truncated with a visible `+n` remainder. The main CTX row stays the
  authoritative selected-slot display — the overview never sums slot
  contexts — and on narrow terminals the whole row is dropped before any
  core metric is. Single-slot servers are unaffected.

- Intel and AMD devices are identified by name more reliably. When
  `amdgpu` exposes no `product_name` (common on APUs), a well-known
  device-ID map (Granite Ridge, Strix Halo, Rembrandt, Navi 33, RX
  6600/6800/6900/7900/7700–7800 series) supplies a real name — a real
  `product_name` always wins, and unknown IDs keep the `cardN` fallback.
  The Intel map grows from 1 to 11 entries (Core Ultra 200V, Meteor
  Lake-P, Tiger Lake, Alder Lake, Arc A770/A750, Battlemage B580/B570).
  Intel names are live-verified on an Arc (Core Ultra 200V) iGPU; the AMD
  map is fixture-tested only — no AMD hardware is available.

- Processes are attributed to a GPU through all of its DRM render nodes.
  A card now records every render node it exposes (`render_nodes`), not
  just the first, so a client on a compute-only node (e.g. `renderD129`
  on Intel iGPU/xe, which exposes a display+render node plus a
  compute-only node) is attributed to the right card. The by-path PCI BDF
  parser also accepts 8-digit PCI domains and canonicalizes them through
  `normalize_pci_bdf` (4-digit default domain; ≥ `0x10000` stay 8-digit).
  Multi-node attribution is fixture-tested; the available xe box exposes a
  single render node, so it is not live-verified.

### Fixed

- GPU power (`PWR`) now renders unavailable (`—`) instead of a fabricated
  `0%` when the driver exposes no power telemetry (e.g. the Intel xe
  iGPU). Previously the PWR meter was drawn unconditionally from
  `power_w / power_limit_w` defaulting to `0.0`, so a box with no power
  sensor showed an empty bar and `0%` — indistinguishable from a real 0 W
  reading, while the GPU/VRAM rows correctly showed `—`. The PWR row now
  follows the same `None => —` rule.

- The shared AMD/Intel hwmon lookup is now driver-aware
  (`find_hwmon_for_bdf()`). A hwmon whose `device` symlink contains the
  target BDF is a candidate; a candidate whose `name` matches a known
  driver then wins over one without, and a block exposing `temp1_input`
  wins over one that does not (ties keep directory order, so selection is
  deterministic). This changes which block is picked on systems where a
  power-domain hwmon (e.g. `acpi_power`) sits before the real GPU block.
  Fixture-tested; not yet live-verified on AMD/Intel hardware where both
  block kinds are present.

- RAM telemetry now renders unavailable (`—`) instead of a misleading
  `0.0%` / `0.0 GiB` when the total memory reading is missing or zero, in
  both the system panel meter and the RAM history sparkline — matching the
  existing VRAM and (now) POWER semantics (missing telemetry is never a
  fabricated zero).

- Process thread counts are no longer frozen at first sight. `ProcessCache`
  now caches only static metadata (program, executable path); the thread
  count is re-read from `/proc/<pid>/status` on every process refresh (not
  per UI frame) and stored as `Option`: an unreadable process renders `—`
  instead of a fabricated `1`, and the next refresh retries. A group's
  thread total stays `—` until every member is readable. Regression tests
  drive the cache across scripted refreshes (changed count, failed read,
  recovery, reused PID); an isolated run against the previous revision
  confirms it fabricated `1` and never refreshed.

- The monitor now treats endpoint, local server identity and auto/manual
  origin as one resolved state and compares the three fields independently,
  instead of updating identity/origin only when the URL changed. The local
  server identity is the PID **plus** its `/proc/<pid>/stat` start time, and
  the GPU mapping is only computed while the PID still carries that start
  time: a PID reused by another process (or an unreadable one) invalidates
  the mapping immediately, before the next resync. A llama.cpp restart on the
  same port updates the server→GPU mapping without resetting the LLM session
  or its history; an endpoint change resets it; an auto/manual flip relabels
  the display. In auto-discovery mode the target is re-resolved on a bounded
  5 s cadence (single `/proc` scan, never per UI frame); manual and remote
  endpoints stay static and gain no local attribution. Worst-case staleness
  after a restart or exit is therefore 5 s, while a reused PID is rejected
  at once. State transitions and the reused-PID rejection are covered by
  deterministic unit tests; an actual live llama.cpp restart was not
  exercised.

- `orsiktop diag` no longer prints URL credentials or other confidential URL
  parts. A central `safe_endpoint()` keeps only scheme/host/port (with
  `/…`, `?…`, `#…` markers for dropped path/query/fragment) and never echoes
  an unparseable input; HTTP-probe error text is passed through
  `redact_urls()`, so the error path cannot leak either. The sanitizer is
  display-only — the endpoint used for the connection is unchanged. Fixture
  tests cover userinfo, query, fragment, percent-encoding, IPv6 and invalid
  input, plus an integration test on the rendered report; an isolated run
  against the previous revision confirms it printed the configured
  credentials verbatim.

- Diagnostics error redaction no longer leaves URL tails behind. Free-text
  URL scanning now consumes up to whitespace only, so characters that are
  legal inside a URL (`,` `)` and the `]` of an IPv6 host) cannot truncate the
  token and leak a query secret; a token that still does not parse is
  replaced, never echoed. The transport error path additionally prefers
  structured redaction: the reqwest error is rendered with `without_url()`
  (category + status kept, request URL removed) and the result is redacted
  again as a safety net. New tests cover the three reproduced IPv4/IPv6
  comma/parenthesis cases and a real loopback reqwest error; the same tests
  fail against the previous scanner (reproducing the exact leak).

- Server-dependent async results are tagged with the session generation they
  were produced for and applied only to the matching target, so a /metrics
  reply for server A that lands after a switch to B (or a buffered reply from
  before) can no longer be shown under B or enter B's history; A→B→A is
  covered because generations are monotonic. The fast snapshot's GPU mapping
  is gated the same way, while its system/CPU data still applies. A new
  process on the same endpoint (a restart, not just a relabel) is signalled to
  the LLM worker separately and drops the server-dependent caches (counter
  baselines, cached /props) without starting a new UI session. Deterministic
  tests exercise the held-A → B → release-A flow, the A→B→A case and the
  stale-mapping rejection; they fail against the previous untagged flow. The
  guarantee is bounded by detection: until a restart is observed and the
  generation is advanced, results are still treated as current — the
  generation prevents applying old results after invalidation, it does not
  retroactively recognise a restart that has not been detected yet.

- The settings dialog preserves the endpoint it was opened with. Only host and
  port are edited; scheme, path, userinfo, query and fragment are kept, and
  an unchanged host/port returns the original string byte for byte, so
  opening the dialog and saving (or editing only refresh/GPU) can no longer
  downgrade `https` to `http` or silently drop a path. URLs without an
  explicit port show the scheme default (443/80) and keep it implicit. Tests
  go through `open_settings` → `settings_config` for HTTPS with and without a
  port, IPv4, hostnames, IPv6 and a path; they fail against the previous
  always-`http://host:port` rebuild.

- A successful `/props` refresh now replaces the cached speculative state
  instead of accumulating it: an explicit disable (`speculative: false`,
  `n_max: 0`, empty `types`) clears a previously active MTP state and a
  changed `n_max` (3 → 8) is adopted, while a response that says nothing about
  speculation (or a failed fetch) keeps the cache. `default_generation_settings`
  takes precedence over root fields per field. The local server process config
  fills only the fields `/props` did not decide (see the granular rule below);
  a server that explicitly disables speculation is never overridden. Regression
  tests cover the A→B disable, 3→8, no-info, failed-fetch and nested/root
  priority cases; they fail against the previous `|=` accumulation.

- `orsiktop diag` now honors the same one-off CLI overrides as the TUI:
  `--server`, `--gpu`/`--gpu-index` and `--interval-ms` are resolved once,
  before subcommand dispatch, and the diagnostics report uses the resulting
  configuration. `--server` and `--gpu` are reflected in the report (endpoint
  and provider selector); the report has no refresh-interval section, so
  `--interval-ms` only affects the settings it shares with the TUI. Previously
  `orsiktop --server … diag` silently ignored the override and always
  auto-discovered, and `--gpu` never changed the reported selector.

- Speculative-decoding classification is now unambiguous and driven by what
  the server actually reports, with the local process CLI filling only the
  gaps: a server `speculative` boolean is authoritative for on/off; a server
  `speculative.types` list decides the type when it names a real type
  (`draft-mtp` → MTP; any other named type → not MTP); a list that names
  nothing (`none`, empty or absent) leaves the field to the process CLI, so a
  server reporting only `speculative.types: "none"` still shows the MTP the
  process was launched with; a server `speculative.n_max` (including an
  explicit `0`) is authoritative; and an explicit server `speculative: false`
  is never overridden to MTP by the CLI. The SPEC TOK row now says the neutral
  `no counters` instead of asserting a server build number when speculative is
  enabled but no counters are exposed.

- The GPU-dispatch error-path test no longer depends on the host's real GPUs:
  it drives `new_gpu_provider_with` over an empty `FixtureSys`, so the AMD and
  Intel backends deterministically report their device-specific error. (On a
  machine whose real dGPU shares the fabricated BDF the previous test read
  live sysfs and failed.)

- Per-slot throughput no longer treats the array position as a slot identity.
  A delta is only computed when every slot carries a unique `id` that also
  exists in the previous sample and its task did not switch; missing,
  duplicate or newly appeared ids, a first sample or a task change make the
  slot-delta path abstain and fall back to the aggregated `/metrics`
  counters, so reordering id-less slots no longer fabricates 900/90 tok/s.
  Context/slot display is unchanged. Tests cover reordered id-less slots,
  stable ids under reordering, duplicate ids and a new slot; they fail
  against the previous index-as-id pairing.

## [0.2.5] - 2026-09-18

### Added

- The llama.cpp→GPU mapping is now visible in the TUI. When the shown GPU
  is one the inference server is attributed to, the GPU panel title gains
  an `LLM` marker, and the LLM panel's state line gains a `GPU
  <identity>` entry naming the mapped device by PCI BDF or vendor UUID.
  A GPU without a stable identity, or an unresolved mapping, never shows
  the marker — no fake attribution; on a multi-GPU mapping the LLM panel
  names the first mapped device. Verified live on test-desktop (RTX 4090,
  S24): the marker and the identity line agree with `orsiktop diag`.

- NVIDIA MIG awareness (S17). MIG-capable systems are now understood end to
  end: at construction the NVIDIA provider builds each physical device's MIG
  topology (`mig_mode` enabled → probe every MIG device slot); a MIG child is
  a first-class identity keyed by its driver MIG UUID
  (`MIG-GPU-<parent>-<gi>-<ci>`, with a synthetic `{parent}#mig-{slot}`
  fallback when a driver exposes no MIG UUID), selectable via
  `--gpu <MIG-uuid>`, and sampled through its own MIG device handle — child
  panels are titled `… MIG <slot>`, and metrics the driver does not expose
  per child (temperature, power, fan, clocks, PCIe) render `—` rather than
  fake zeros. The llama.cpp→GPU mapping attributes a process's NVML
  placements to the specific MIG child they run on
  (`gpu_instance_id`/`compute_instance_id`), one placement yielding exactly
  one identity, and the TUI's `LLM` chip matches a MIG child with its
  physical parent panel and vice versa. Non-MIG systems are unaffected: a
  device whose `mig_mode` reports unsupported (e.g. an RTX 4090) builds an
  empty topology and takes the original sampling path. Fixture-tested; not
  live-verified — no MIG hardware (A100/H100-class) is available, and the
  `Device::uuid()`-on-a-MIG-child assumption is documented in
  `docs/HARDWARE_SUPPORT.md`. The MIG topology is captured at construction
  only; an admin re-partition requires an OrsikTop restart.

### Fixed

- On llama.cpp servers before b10700, which do not expose
  speculative-decoding token counters, the LLM panel's SPEC row showed
  `0 draft / 0 accepted` — indistinguishable from a spec run that
  accepted nothing. An enabled spec run whose counters all read zero now
  shows the explicit hint `no data (server < b10700)` instead of the
  misleading zeros.

- On a llama.cpp server with `--parallel` (multiple slots), the LLM panel's
  context pair (`CTX used / size`) could mix values from two different slots:
  `used` was the maximum across all slots while `size` was the maximum
  `n_ctx`, and once slot capacities differ those maxima come from different
  slots. The pair is now always read from a single display slot — the
  most-used busy slot, or the most-used slot overall when no slot is busy —
  because an idle slot keeps its last task's context and its `used` value is
  stale. Verified live against a `--parallel 2` server: idle frames show the
  most-used slot's retained pair and busy frames show the busy slot's own
  pair, each cross-checked against the server's `/slots` output at the same
  moment.

- On NVIDIA machines the GPU's PCI BDF arrived in two different forms: NVML
  reports an 8-digit domain prefix (`00000000:01:00.0`) while the sysfs/DRM
  discovery path reports the 4-digit form (`0000:01:00.0`). The two never
  matched, so the llama.cpp→GPU mapping key did not unify with the
  discovered device — the LLM panel's `GPU …` identity line rendered the
  8-digit NVML form, the mapping's name/vendor fell back to unresolved, and
  the lspci-form selection `--gpu 0000:01:00.0` did not resolve the device.
  BDFs are now normalized to the canonical 4-digit form at every ingress
  point (device identity, GPU selector, NVML device list, NVML compute-app
  evidence), so one physical GPU carries one identity end to end. Verified on
  an RTX 4090: discovery, the mapping key, and the identity line all agree on
  `0000:01:00.0`, and `--gpu 0000:01:00.0` selects the GPU.

### Changed

- The NVIDIA backend no longer re-reads the device name, the enforced power
  limit, and the PCIe link speed/width on every sample. The device name is
  fetched once — it is immutable for the device's lifetime — and the three
  slow properties are refreshed at most once per second, keeping the last
  good values when a refresh fails. This removes four NVML driver round-trips
  from the default 10 Hz sampling path; measured on an RTX 4090 the process
  syscall rate drops by ~30/s and the steady-state telemetry-thread CPU by
  ~0.2 % of one core. Displayed values are unchanged in practice: power
  limits and PCIe link parameters only change on user action or link retrain,
  so a 1 s refresh is indistinguishable from live for them.

## [0.2.4] - 2026-09-16

### Fixed

- The SYSTEM panel's per-core minibar now renders on small hybrid CPUs. The
  full-view height gate was hard-coded to 15 rows, calibrated against an
  8-row hybrid box (e.g. an i9-12900K, 8P+8E). Hybrid boxes with fewer than
  7 max(P,E) physical core rows — e.g. a 4P+4E Core Ultra (such as the 288V)
  — got an inner panel height of 12 and silently collapsed to the compact
  4-line view (CPU and RAM meters only), hiding the P-CORES/E-CORES minibar
  entirely. The decision now lives in a single `system_full_view` check with
  a height floor matching the minimum full-view content, and the line budget
  of the full view fits the panel height the layout allocates exactly.

## [0.2.3] - 2026-09-16

### Fixed

- A bare-number GPU selection (`gpu=0`, `--gpu 0`, `--gpu-index 0`) no longer
  reports `no GPU matches the selection` on machines **without** an NVIDIA
  GPU. Since 0.2.1 the number meant the n-th *NVIDIA* device (the legacy
  NVML ordinal); on an NVIDIA-less box (e.g. an Intel APU laptop) that matched
  nothing and a legacy `gpu=0` config broke. The NVIDIA-ordinal
  interpretation is now used only when an NVIDIA GPU is present; otherwise it
  falls back to the n-th device overall (the pre-0.2.1 behavior). Boxes with
  an NVIDIA GPU are unaffected: `gpu=0` still selects the first NVIDIA device
  even when an iGPU is BDF-sorted first.

## [0.2.2] - 2026-09-16

### Changed

- Intel GPU/APU panels now show a short, real device name for a known
  device ID instead of the bare `card0` sysfs name (e.g. `Intel Arc (Core
  Ultra 200V iGPU)`). The kernel exposes no product name for these devices, so
  the map is intentionally small; unknown device IDs keep the previous `cardN`
  name — nothing regresses and no name is invented.

### Note

- On an Intel APU (e.g. Core Ultra iGPU) the xe driver exposes only the
  graphics clock and throttle reason; utilization, VRAM, temperature, power,
  fan, and PCIe have no value source and are shown as `—` (unavailable), never
  as a fake zero. This is driver behavior, not a detection failure — the GPU
  is detected and its available metrics are shown.

## [0.2.1] - 2026-09-16

### Fixed

- `gpu=0` (and `--gpu` / `--gpu-index` with a bare number) no longer selects
  the first *discovered* device overall — it again selects the n-th **NVIDIA**
  GPU (the legacy NVML ordinal the value always meant). On iGPU + dGPU
  machines the iGPU is usually BDF-sorted first, so a migrated `gpu_index=0`
  config silently pointed at the iGPU and the GPU panel showed nothing. The
  fix keeps `Auto`, `--gpu <BDF>` and `--gpu GPU-…` selection unchanged and is
  consistent with how the NVIDIA provider already resolves numeric indices.

## [0.2.0] - 2026-09-16

### Added

- AMD GPU/APU telemetry backend (`src/providers/amd.rs`) reading the amdgpu
  sysfs and its hwmon: utilization, memory bandwidth, VRAM total/used, package
  temperature, power draw, GPU/memory clocks, and fan.
- Intel GPU/APU telemetry backend (`src/providers/intel.rs`) reading the i915 and
  xe kernel sysfs plus the Intel hwmon: graphics clock (MHz) and throttle reason
  from the GT sysfs, package temperature and the PL1 power limit from the hwmon.
  `new_gpu_provider` now dispatches NVIDIA → NVML, AMD → amdgpu sysfs, Intel →
  i915/xe sysfs, choosing the backend from the *discovered device's* vendor.
- Process-level GPU telemetry via DRM fdinfo (`src/drm.rs`): for every process
  holding a DRM render node, per-engine utilization (i915/amdgpu busy-nanoseconds
  over wall time; xe busy/total cycles) and resident GPU memory, one entry per
  PCI BDF. The wide process table gains a `GPU` resident-memory column (`—` when
  the process has no DRM fd); compact mode is unchanged.
- Intel low-power E-core (LP-E) classification: the kernel's `cpu_lowpower`
  perf-PMU mask (mutually disjoint from `cpu_core`/`cpu_atom`) now yields a
  distinct `LowPower` core kind, counted in the new `low_power_cores`
  topology field. The CPU heatmap marks LP cores with an `L` suffix and the
  panel title appends `+{n}L` when LP cores are present; P/E-only boxes are
  unchanged.
- CPU sensor telemetry (`src/cpu_sensors.rs`): the SYSTEM panel now reports CPU
  frequency, temperature, and package power. Frequency is the cpufreq
  `scaling_cur_freq` weighted average across policies (falling back to
  `/proc/cpuinfo` `cpu MHz`); temperature is the CPU hwmon package/Tctl reading
  (per-core fallback); power is the RAPL `intel-rapl` package zone read twice a
  short window apart. Sensor discovery runs once and is cached; samples only
  re-read the dynamic counters. An unavailable metric (no cpufreq, no CPU
  hwmon, or a root-only `energy_uj` counter) reports an explicit `None` and
  renders as `—`, never a fake zero. `SystemStats` gains `cpu_power_w`.
- `orsiktop diag` subcommand: a human-readable, no-secrets diagnostics dump for
  bug reports. It prints CPU topology (vendor/model/logical/physical, P/E/LP-E
  classes, hybrid state, per-core kinds), DRM GPU discovery (card, BDF,
  vendor/device IDs, PCI class, driver, render node, outputs), the one-shot
  `Auto` provider capability matrix (which normalized metrics the chosen backend
  can expose vs. report `None`), CPU sensor discovery, and llama.cpp
  endpoint/server discovery plus the computed server→GPU mapping. Missing data is
  an explicit `—`/`not computed`/`unknown` state, never a fake zero; process
  evidence is PID-only (command lines are never printed), and the only network
  contact is one bounded read-only probe of the resolved llama endpoint.

### Changed

- GPU utilization, memory-bandwidth utilization, and VRAM used/total in
  `GpuStats` are now explicit `Option`s. A vendor whose driver does not expose a
  given metric (e.g. Intel has no GPU-busy counter, no VRAM figures, no
  instantaneous power, or no fan-speed maximum in sysfs) reports `None` — an
  honest "unavailable" — instead of a fake `0.0`. The UI renders these as `—`.
- Adaptive sampling: CPU temperature and RAPL power now update on a separate
  1 s cadence and are reused on the 250 ms system cycles, instead of
  resampling (and, for power, blocking ~50 ms for the RAPL two-read window)
  every 250 ms. CPU frequency, usage, load and memory keep the fast cadence;
  GPU, process-table, and llama.cpp polling cadences are unchanged. A fast UI
  refresh no longer forces the slow sensor sources to run at that rate.
- Owned worker shutdown: the two telemetry workers (system/GPU and
  llama.cpp) are now joined after `stop` is set, with a bounded (5 s) wait,
  so the process exits with both workers verified-stopped instead of detached.
  The render loop and exit path never block on a worker longer than that
  bound.
- `orsiktop update` no longer blocks forever if the `orsiktop-update` helper
  hangs: the updater now runs under a bounded 10 minute deadline (polling
  `try_wait`), and a hung process is terminated and reported instead of
  wedging the command.
- The local llama-server spec-decoding probe (CLI args + the two
  spec-decoding env vars, loopback endpoints only) is cached per
  `LlamaMonitor` and re-scanned at most every 30 s, instead of re-walking
  `/proc` on every 250 ms LLM sample.

## [0.1.4] - 2026-09-15

### Changed

- GPU telemetry now runs behind a vendor-neutral `GpuProvider` interface
  (`src/providers/`). The NVIDIA NVML backend is the first implementation;
  application code and the UI no longer reference NVML or any vendor API
  directly, which is the seam for AMD and Intel backends.
- NVML device enumeration (PCI BDF / UUID per device) is cached when the
  provider is created instead of re-enumerated on every sample.
- Each GPU sample now carries the stable device identity (PCI BDF + vendor
  UUID) used for selection; rendering it in the dashboard is a follow-up.

## [0.1.3] - 2026-09-15

### Added

- Vendor-neutral GPU discovery from Linux DRM/sysfs: PCI BDF, vendor/device
  and class IDs, bound driver, render node and connected outputs, independent of
  enumeration order.
- Stable GPU selection by PCI BDF or vendor UUID through the new `--gpu`
  option (env `ORSIKTOP_GPU`) and the in-app settings; `--gpu-index` is kept as
  a legacy alias.

### Changed

- GPU selection no longer depends on a fragile ordinal NVML index. The config
  stores a stable selector (`gpu=`) and migrates legacy `gpu_index=` values
  automatically (a `gpu=` key always wins).
- Telemetry is split into normalized domain models behind a small filesystem
  abstraction so hardware parsing is fixture-testable without physical GPUs.

- `orsiktop uninstall` removes a standalone installation
  (`~/.local/bin/orsiktop` and `~/.local/bin/orsiktop-update`) and prints
  every file it removed. `orsiktop uninstall --purge` additionally removes
  the config directory. Cargo installations are detected and answered with
  `cargo uninstall orsiktop` instead of being touched.

- README restructured around a quick start (install, start llama.cpp with
  metrics, run orsiktop), with a dedicated uninstalling section and
  condensed installation/PATH text.
- SECURITY.md release integrity section now references the actual release
  artifact names (`orsiktop-x86_64-unknown-linux-gnu.tar.xz`) and documents
  GitHub artifact attestations with a verified `gh attestation verify`
  command, replacing the outdated "not cryptographically signed" statement.

## [0.1.2] - 2026-09-14

### Fixed

- Standalone installer no longer executes `orsiktop` / `orsiktop update` during
  installation. Backticks in the `dist` install success message were embedded in
  a double-quoted shell line and expanded as command substitutions, which made
  the installer appear to hang after "installing to ~/.local/bin".

### Security

- Pinned `rustls` 0.23.45 in Cargo.lock, fixing RUSTSEC-2026-0285 (medium:
  TLS 1.3 handshake messages accepted across encryption level boundaries).
  No manifest or API changes.

## [0.1.1] - 2026-09-14

### Added

- Standalone Linux x86_64 installation through a `dist`-generated shell installer.
- Installation into `~/.local/bin` with PATH setup when required.
- Standalone `orsiktop-update` updater and the user-facing `orsiktop update` command.
- SHA-256 release checksums and GitHub artifact attestations for release artifacts.
- RustSec dependency auditing in CI, with warnings such as soundness advisories treated as failures.
- Dependabot configuration for Cargo and GitHub Actions.
- Repository security policy.

### Changed

- Release packaging and GitHub Release publishing now use `dist` 0.33.0.
- `ratatui` updated from 0.29.0 to 0.30.2, removing the vulnerable transitive `lru` version.
- `crossterm` updated from 0.28.1 to 0.29.0.
- `sysinfo` updated from 0.33.1 to 0.39.6.
- Cargo installation remains available as a developer and fallback installation path.
- CLI package description now consistently uses “Fast terminal monitoring for local LLM Orks”.

## [0.1.0] - 2026-09-13

### Added

- Fast Rust/ratatui terminal UI for monitoring local LLM inference, NVIDIA GPU telemetry, Linux system load and processes.
- llama.cpp `/metrics` support using current Prometheus metric names.
- llama.cpp `/slots` support for live slot and context telemetry.
- Cached `/props` metadata lookup, including configured slot-count fallback.
- Local llama.cpp auto discovery from running `llama-server` / `llama serve` processes.
- Configurable local or remote llama.cpp endpoint with persistent in-app settings.
- Live prompt-processing / prefill and decode / generation throughput.
- Average prompt/generation throughput from monotonic counters with legacy gauge fallbacks.
- Prompt, prompt-cache and generated token counters.
- Active/deferred request and slot monitoring.
- Sampling-window speculative decoding / MTP state and acceptance telemetry.
- 60-second prefill and decode history graphs.
- LLM connection state, uptime, smoothed polling latency and transient reconnect grace handling.
- Direct NVIDIA NVML telemetry without per-refresh `nvidia-smi` subprocesses.
- GPU utilization, VRAM, clocks, temperature, power, P-state, fan, encoder/decoder and PCIe throughput.
- Runtime GPU selection via settings and `--gpu-index` / `ORSIKTOP_GPU_INDEX`.
- 60-second GPU and VRAM history.
- Linux CPU, per-core, RAM, swap, load-average and I/O-wait monitoring.
- Intel P-core / E-core grouping when exposed by Linux.
- 60-second CPU and RAM history.
- Grouped process view for processes with the same program name.
- Expand/collapse process groups with right-click.
- Process sorting, keyboard navigation, mouse scrolling and process pinning.
- `/` process search by program, command or PID.
- Configurable 100–10,000 ms main refresh interval.
- Separate process refresh interval and offline grace period.
- Clickable `[ - ]` and `[ + ]` refresh controls plus keyboard shortcuts.
- Persistent settings for endpoint, GPU index, refresh intervals, offline grace and auto discovery.
- Help and settings overlays with mouse/keyboard controls.
- Separate fast GPU/system and llama.cpp telemetry workers so HTTP latency cannot delay GPU sampling.
- Unit tests and llama.cpp fixtures for metrics and slot telemetry.
- GitHub Actions CI for format, build, Clippy, tests and CLI smoke testing.
- Automated Linux x86_64 release workflow with checksum generation and tag/version validation.

### Changed

- `/slots` failures are represented as unavailable instead of misleading `0/0` slot telemetry.
- Prometheus labels are preserved instead of implicitly collapsing all same-name series.
- Unsupported NVML values render as unavailable instead of false zeroes.
- PCIe throughput follows NVML's documented KB/s source unit and is displayed as MB/s.
- Fan telemetry no longer clamps valid NVML readings above 100%.
- CPU/RAM refresh uses only the required sysinfo data instead of `refresh_all()`.
- Footer/help keybindings now use `Esc` to quit and `q` to open settings.
- Terminal state restoration is guarded so raw mode, mouse capture and cursor state are restored on errors/unwind.
- README now documents the current feature set, controls, settings, installation flow and includes a repository-hosted screenshot.

### Scope

The first release intentionally targets Linux + NVIDIA + llama.cpp only.
