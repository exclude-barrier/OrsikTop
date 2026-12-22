# Roadmap to OrsikTop 1.0

Updated: 2026-12-22. Baseline: v0.9.0, `1e7100b`; Linux CI 757 passed, 11 ignored, 7 Python tests passed. Windows and MSRV CI green. This is the active release sequence, not a claim that hardware coverage is complete. See [engineering backlog](ENGINEERING_BACKLOG.md) for historical findings.

## 0.9.1 — Telemetry correctness

- [x] Reject ambiguous remote exporter identities (duplicate explicit GPU index across identities, inconsistent index for one identity); add regression tests.
- [ ] Verify remote worker error/reconnect/staleness paths and record any additional concrete regressions (HTTP exporter recovery and expiry verified by the new loopback worker test; live SSH/exporter still open).
- [x] Check Windows download links in release documentation and release gate (source/CI verified; tagged publication and attestation remain RC gates).
- [x] Complete Linux/Windows/MSRV CI, audit and package checks for the initial GPU-identity fix (repeat for subsequent changes).

## 0.9.2 — Real inference verification

- [ ] Harden the opt-in live test's evidence (operator-supplied version is not independently verified; record actual build identity where observable).
- [x] On cf-desktop, inventory OS, driver, GPU, VRAM, running backend and model without exposing credentials. Use the existing live checks in [LIVE_BACKEND_CHECK.md](LIVE_BACKEND_CHECK.md).
- [ ] Run llama.cpp and Strata cold/warm 128 Ki and 256 Ki token-context checks when the configured model and available memory support them (Strata 256 Ki cold/warm verified below; remaining windows/backends open). Record actual prompt usage, phase, rate provenance, nonnegative finite rates, gaps, and backend version. Do not silently downgrade context.
- [ ] Check SGLang/vLLM live when supported on available hosts; record unavailable hardware/software as blocked, not passed.
- [ ] Record real-system overhead/soak versus fixture baseline.

## 0.9.3 — Hardware and remote sources

- [ ] Physical Windows NVIDIA validation on cf-desktop (if Windows is active) with NVML, processes, clocks and CLI diagnostics.
- [ ] Linux NVIDIA validation on cf-desktop if Linux is active; use a separate host or approved boot plan for other OS coverage.
- [ ] SSH and exporter source tests with a real NVIDIA GPU; compare readings to independent nvidia-smi, check host matching, disconnect/reconnect, stale data and shutdown.
- [ ] Intel Arc 140V laptop validation if accessible; remaining AMD/MIG/multi-GPU/RAPL coverage recorded according to [HARDWARE_TEST_MATRIX.md](HARDWARE_TEST_MATRIX.md). Never claim hardware coverage from fixtures.

## 1.0.0 RC — Release readiness

- [ ] Long-running real-server soak; bounded worker/queue and memory behavior.
- [ ] Verify clean installs, upgrades, checksums, attestations and Windows portable package.
- [ ] Triage any remaining reproducible critical/major bugs; no speculative rewrites.
- [ ] Update compatibility documentation with only confirmed results, explicit limitations, and test evidence.

## 1.0.0 — Stable release

- [ ] All required gates green, no known critical telemetry correctness issues, verified primary supported paths or prominently documented limitations.
- [ ] Human review of RC and explicit approval to tag/publish. No automatic release merely because CI passes.

## Execution

Use isolated branches and reviewable PRs; keep main unchanged until review. Verify fmt, check, clippy, tests, release-script tests as applicable and CI per [DEVELOPMENT.md](DEVELOPMENT.md). Attach evidence with commit SHA and sanitized output. Mark only demonstrated items done; record blockers explicitly.

Hardware access: cf-desktop (RTX 4090, i9-12900K, 64 GB RAM) requires authorized remote execution. Prefer an enrolled agent constrained to the test workspace or manually started, trusted tests on a restricted private runner; never attach a persistent personal-computer runner to arbitrary public PR execution. Do not expose SSH or metrics ports publicly, share secrets, reboot, interrupt running jobs, or install software without approval. Use disposable worktrees and bounded inference jobs. Access verified via the enrolled agent; builds are isolated in its workspace.

## Evidence: 2026-12-22 — physical Windows baseline

- Code commit `fb0eb8af257e427b67106a4a5108737c459f9a55`: [CI workflow completed successfully](https://github.com/exclude-barrier/OrsikTop/actions/runs/51002861402); three new exporter regression tests included. [Release plan](https://github.com/exclude-barrier/OrsikTop/actions/runs/51002861364) successful. No release produced by this PR.
- Physical host: Windows 11 build 26300, Intel Core i9-12900K, 16 physical / 24 logical CPUs, 64 GB RAM, NVIDIA GeForce RTX 4090, driver 621.47. No recognized local inference server running; operator confirmed Strata and Qwen4 35B-A3B available, but Windows paths and launch settings are not yet established. 128 Ki/256 Ki checks pending.
- Official Windows v0.9.0 ZIP SHA256 verified against the GitHub release digest before extraction into an isolated test workspace. `orsiktop --version` returned 0.9.0; `orsiktop diag` exited 0.
- Independent `nvidia-smi`: VRAM 1073 / 24564 MiB, utilization 2%, temperature ~43 °C, power ~55.11 W. OrsikTop NVML: VRAM 1073 / 24564 MiB, utilization 2%, temperature 43 °C, power 55.4 W; clocks, fan, PCIe and encoder/decoder capability reported. CPU frequency 4390 MHz; CPU temperature/power unavailable, not fabricated. CPU hybrid classification reported no / unknown core classes; note for targeted review, not a confirmed regression.
- This confirms physical Windows NVIDIA NVML diagnostic sampling (not load test, process mapping, interactive terminal rendering, or remote GPU streaming). The larger hardware checklist remains open.
- Isolated checkout of PR head on physical host; targeted Rust exporter tests launched using installed Rust 1.98.1 with separate Cargo home/target and two build jobs. Targeted suite **24 passed, 0 failed** in 158.2 s including compilation; full Windows hardware-free suite **747 passed, 0 failed, 11 ignored** in 4.82 s test execution (Rust 1.98.1, commit `fb0eb8a`). These are actual runs on the physical host, not evidence of live inference.

## Evidence: 2026-12-22 — real Strata and release notes

- Started the existing user-configured Strata scheduled task without changing its settings. `/health` returned OK on loopback; model `qwen4-35b-a3b-ud-q4_k_m`; engine 0.1.79; configured and maximum context 262144; one slot; INT8 KV, 32768 KV resident, MTP max 3. NVIDIA VRAM 23001 / 24564 MiB after loading.
- Reproduced an actual live-test incompatibility: Strata returns HTTP 404 from `/v1/completions` and `/tokenize`; `/v1/chat/completions` succeeded (1059 prompt tokens, 8 completion tokens). Updated live test to use chat for Strata and to check actual engine version and configured context, with request route regression coverage. Other backend versions remain operator-reported.
- Launching a 256 Ki configured-window test using a synthetic non-sensitive prompt calibrated from the small completion; verify actual token usage, rate provenance and decode before marking passed. 128 Ki configured-window test remains open because the existing configuration is 256 Ki and was not changed. No private prompts captured.
- Release workflow now appends version-specific Windows portable ZIP and SHA256 links. Both release-gate Python tests passed on Windows; full Python suite there had 6 pass, 1 error because the Linux installer test requires `sh` unavailable in service PATH. Linux CI is authoritative for the installer shell test. No release published; CI subsequently passed; see the exact-head evidence below.

## Evidence: 2026-12-22 — completed 256 Ki Strata run and CI

- SentinelX job `job_e08d2fc38ff3` completed at 09:03:21 CET, exit 0 (52.08 s overall). Windows checkout `6acfc861eac09110d35244daeda034df062e3e14`; route regression 1 passed, opt-in `live_long_context_backend --ignored --nocapture` 1 passed, 35.83 s. Real server: Strata 0.1.79, Qwen4 35B-A3B UD Q4_K_M on RTX 4090, reported configured window 262144 tokens; the harness independently checked `/metrics` engine version and context. OpenAI response usage: **251071 prompt tokens (95.78% of window)** and 128 completion tokens. This satisfies the 95% threshold with output headroom; it is not a full 262144-token prompt.
- Sanitized sample summary (140 observations): Idle 1 (previous 1059-token request), Prefill 137, Generating 2. Context usage during prefill/decode was 251071/262144, not a KV pool. There was **no live PP delta** (`pp=None pp_source=None` throughout); request mean 7196.4–8706.4 tok/s (137 observations), kept separate from live prefill. Initial prefill samples had no rate; no zeros substituted. Decode 156.0 and 204.9 tok/s at 35.3/35.5 s, both `StrataWindow`; positive finite values with matching provenance. Final harness flags: `prefill=false request_mean=true decode=true context=true`. These are sampled rates, not a sustained decode benchmark. No prompt or completion text retained.
- Cache state not independently established by this job (prior small request observed); do not count it as both cold and warm or claim full matrix coverage. The 128 Ki configured window remains blocked by the existing 256 Ki settings; no configuration/restart or redundant replay was performed. llama.cpp, SGLang, vLLM and full overhead/soak remain pending.
- Physical Windows read-only driver cross-check afterward: RTX 4090 driver 621.47, 23011/24564 MiB VRAM, 1% utilization, 30.42 °C, 52.34 W, graphics/memory clocks 2565/10251 MHz. `nvidia-smi --query-compute-apps=pid,used_memory --format=csv` returned N/A per PID (WDDM limitation); process-memory comparison not demonstrated. Existing validation checkout still at `6acfc86`, tracked worktree clean; no installed desktop software or settings changed.
- PR #169 head verified as `0f6c53b2407303e3daf9922b9794e0872f74aa6a` (only documentation changed since live-tested `6acfc86`). [CI run 51006320964](https://github.com/exclude-barrier/OrsikTop/actions/runs/51006320964): Linux 761 passed/11 ignored, Windows 748 passed/11 ignored, zero failures, Python release regressions 7/7. Fmt, check, clippy, release build, audit, deny, SBOM, CLI smoke, MSRV check and Windows ZIP/checksum packaging all succeeded. [Release plan 51006321004](https://github.com/exclude-barrier/OrsikTop/actions/runs/51006321004) succeeded (dist archive checksum OK; one improperly formatted checksum line warning). No extra status contexts or push workflows were returned for this head. No tagged release/attestation/publication was exercised.
- Remote worker review at the same head: logs confirm passing error/redaction, spawn failure, HTTP non-GPU response, bounded queue/SSH line/probe, closed stdout, shutdown panic, stale source expiry and UI history gap tests. Worker source reviewed for timed SSH reconnect/backoff and exporter retry. No new reproducible defect from these checks; end-to-end live reconnect and real SSH/exporter GPU source remain open (explicitly ignored live test, no authorized remote source configured for it). Release workflow source appends version-specific Windows ZIP/checksum links, both gate regressions passed in Linux; actual published links still require separately authorized tagged release.

## Evidence: 2026-12-22 — cold/warm separation and exporter recovery

- On the same cf-desktop Strata 0.1.79 / Qwen4 35B-A3B server, read-only `/metrics` before replay established that the previous 251071-token request was cold with respect to prompt reuse: `reused=0, prompt_read=251071, prompt_total=251071, prompt_ms=34888.4`, 128 output tokens. Exactly two prior requests were recorded; the second was the long-context test described above. No server reset was needed or performed.
- Verified server idle/queue=0, unchanged version/window and exact existing validation checkout `6acfc861eac09110d35244daeda034df062e3e14`. Replayed the same previously generated synthetic prompt, using the existing Windows Rust test binary and `live_long_context_backend --ignored --nocapture`. Harness exit **0**, 1 passed, 0 failed, 0.81 s. Configured context 262144, actual response usage 251071/128 prompt/output tokens; context observed. Server request record: **251067 reused (99.9984%), 4 prompt tokens actually read**, prompt_ms=17.3, decode_ms=548.8. Cache counters advanced exactly one request (2→3), one reused request (0→1), reused tokens (0→251067), last_reused=251067. This independently proves a warm replay, not merely an identical input assumption.
- Warm observations: Idle at 0.0 s, Generating at 0.3/0.5 s; live PP rate/source absent, request mean 175 tok/s (computed input only; not comparable with cold full prefill), TG 148 and 241.2 tok/s (`StrataWindow`, finite positive). No prefill phase sampled during the very short warm prefill. The test's final flags were `prefill=false request_mean=true decode=true context=true`. No raw prompt or generated text stored in Git. Strata 256 Ki cold/warm is now demonstrated; 128 Ki configured window and other backends remain open, unchanged user settings.
- Added one cross-platform, hardware-free test `exporter_worker_recovers_after_errors_and_expires_silent_data`: actual asynchronous HTTP worker polls loopback mock through success, HTTP 503, non-GPU response, fresh success, and stops via the normal bounded join. App-side host state clears stale rows on errors, preserves last successful timestamp, restores changed VRAM and expires silent data with a synthetic elapsed interval. This is worker/fixture evidence, not a physical GPU/SSH disconnect/reconnect result. No production changes or new reproducible production defect.
- Isolated test commit `c91aaade6c81b8bad63a1cffb15d6a672d522591` failed CI formatting only; applied the reported rustfmt change in `ec219f031824cc9070e7d9f7e3fdf1eb65ae9fdf`. At that exact head [CI 51010854027](https://github.com/exclude-barrier/OrsikTop/actions/runs/51010854027) and [release plan 51010853948](https://github.com/exclude-barrier/OrsikTop/actions/runs/51010853948) passed. New worker test passed on Linux and Windows; Linux 762 passed/11 ignored, Windows 749 passed/11 ignored, 0 failures, Python release tests 7/7. Fmt, check, clippy, MSRV, audit/deny, SBOM, build, smoke and Windows package gates green. No merge, tag, release, install, reboot or user configuration change.
