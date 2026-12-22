# Roadmap to OrsikTop 1.0

Updated: 2026-12-22. Baseline: v0.9.0, `1e7100b`; Linux CI 757 passed, 11 ignored, 7 Python tests passed. Windows and MSRV CI green. This is the active release sequence, not a claim that hardware coverage is complete. See [engineering backlog](ENGINEERING_BACKLOG.md) for historical findings.

## 0.9.1 — Telemetry correctness

- [x] Reject ambiguous remote exporter identities (duplicate explicit GPU index across identities, inconsistent index for one identity); add regression tests.
- [ ] Verify remote worker error/reconnect/staleness paths and record any additional concrete regressions.
- [ ] Check Windows download links in release documentation and release gate.
- [x] Complete Linux/Windows/MSRV CI, audit and package checks for the initial GPU-identity fix (repeat for subsequent changes).

## 0.9.2 — Real inference verification

- [ ] Harden the opt-in live test's evidence (operator-supplied version is not independently verified; record actual build identity where observable).
- [x] On cf-desktop, inventory OS, driver, GPU, VRAM, running backend and model without exposing credentials. Use the existing live checks in [LIVE_BACKEND_CHECK.md](LIVE_BACKEND_CHECK.md).
- [ ] Run llama.cpp and Strata cold/warm 128 Ki and 256 Ki token-context checks when the configured model and available memory support them. Record actual prompt usage, phase, rate provenance, nonnegative finite rates, gaps, and backend version. Do not silently downgrade context.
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
- Release workflow now appends version-specific Windows portable ZIP and SHA256 links. Both release-gate Python tests passed on Windows; full Python suite there had 6 pass, 1 error because the Linux installer test requires `sh` unavailable in service PATH. Linux CI is authoritative for the installer shell test. No release published; latest CI pending for the modifications.
