# Roadmap to OrsikTop 1.0

Updated: 2026-12-22. Baseline: v0.9.0, `1e7100b`; Linux CI 757 passed, 11 ignored, 7 Python tests passed. Windows and MSRV CI green. This is the active release sequence, not a claim that hardware coverage is complete. See [engineering backlog](ENGINEERING_BACKLOG.md) for historical findings.

## 0.9.1 — Telemetry correctness

- [x] Reject ambiguous remote exporter identities (duplicate explicit GPU index across identities, inconsistent index for one identity); add regression tests.
- [ ] Verify remote worker error/reconnect/staleness paths and record any additional concrete regressions (HTTP exporter recovery and expiry verified by the new loopback worker test; live SSH/exporter still open).
- [x] Check Windows download links in release documentation and release gate (source/CI verified; tagged publication and attestation remain RC gates).
- [x] Complete Linux/Windows/MSRV CI, audit and package checks for the initial GPU-identity fix (repeat for subsequent changes).

The v0.9.1 release branch prepares the version and changelog. Live SSH or exporter reconnect and stale-data validation against a physical NVIDIA GPU remains the open hardware check. The tagged release workflow verifies the Windows ZIP and its checksum before publication.

## 0.9.2 — Real inference verification

- [x] Inventory the backend telemetry sources and document their limits in the matrix below.
- [x] Record version provenance in the opt-in live test. Verify Strata via `/metrics`, vLLM via `/version` and SGLang via `/server_info` where exposed.
- [x] Add an opt-in vLLM model context preflight for an unambiguous `max_model_len` from `/v1/models` and record where the requested window came from.
- [ ] Verify llama.cpp build identity and SGLang model context metadata where exposed. Validate the vLLM preflight against a real server. Track request context capacity separately from aggregate KV-cache capacity.
- [x] Show a dotted CTX/KV track if capacity is known and occupancy is unavailable. Preserve the numeric distinction between missing data and measured zero.
- [x] Add a synthetic Strata schema-v1 fixture for correlated slot/request identity, distinct held tokens and prompt progress, and idle retained tokens. [Fixture](../tests/fixtures/strata_telemetry_v1_synthetic.json)
- [ ] Prioritize the versioned Strata `GET /v1/telemetry` schema. Capture it alongside the legacy endpoints from the installed Mistral build, verify authentication and version boundaries, and add sanitized fixtures for instance changes, slot identity, partial data and stale samples. Keep legacy fallback for a missing route and report authentication or schema errors distinctly. [Versioned field reference](https://github.com/Niko1221/Strata/blob/v0.2.44/docs/TERMINAL_TELEMETRY_FIELDS.md)
- [ ] Capture sanitized Strata Mistral `/metrics` and `/slots` during an existing request and idle, from the same host environment where the dashboard runs. Record the engine version and whether explicit slot occupancy and request progress are available. An idle read on cf-desktop's Windows loopback at port 8082 reported engine `0.10.0`, slot capacity `262144`, no slot occupancy or prefill counters, and HTTP 404 from `/v1/telemetry`. The port was subsequently unreachable during passive sampling and had no listener in the running Ubuntu environment. Use the same endpoint and environment as the dashboard, and verify backend identity before matching an upstream schema. Basalt's compatible API is one candidate and can be verified by the service name in `/v1/status`. [Basalt v0.10.0 status source](https://github.com/jesdga95/basalt/blob/v0.10.0/serve/service_status.py)
- [ ] Validate Strata Prefill and CTX against those samples. If the installed schema matches upstream, evaluate a separately labelled `prompt_read` progress rate only with a stable request identity, proven compute/cache semantics and reset handling. Cover idle, warm reuse, replacement and multiple slots with fixtures.
- [ ] Compare vLLM and SGLang scrape deltas with usage from the same completed requests on an authorized test host. Include idle, cold, warm and concurrent requests, and verify scheduler or engine grouping before comparing totals.
- [x] On cf-desktop, inventory OS, driver, GPU, VRAM, running backend and model without exposing credentials. Use the existing live checks in [LIVE_BACKEND_CHECK.md](LIVE_BACKEND_CHECK.md).
- [ ] Run llama.cpp and Strata cold/warm 128 Ki and 256 Ki token-context checks when the configured model and available memory support them (Strata 256 Ki cold/warm verified below; remaining windows/backends open). Record actual prompt usage, phase, rate provenance, nonnegative finite rates, gaps, and backend version. Do not silently downgrade context.
- [ ] Check SGLang/vLLM live when supported on available hosts; record unavailable hardware/software as blocked, not passed.
- [ ] Record real-system overhead/soak versus fixture baseline (60 s read-only real Strata monitor sample verified; full worker/TUI and comparative fixture baseline remain open).

- [ ] Verify SGLang full and sliding-window KV pools separately. Capture matching capacities and occupancy for ordinary and hybrid models before mapping a pool to the UI. The generic `num_used_tokens` can reflect the most occupied pool. [Pinned collector source](https://github.com/sgl-project/sglang/blob/v1.0.1/python/sglang/srt/observability/metrics_collector.py)
- [ ] Refresh the historical backend compatibility tables. Keep past live observations tied to their versions and list newer fixture-covered behavior separately.

### Telemetry sources and display semantics

| Backend | Passive telemetry | Request usage and limits | OrsikTop evidence and gap |
| --- | --- | --- | --- |
| Strata | JSON `/metrics` reports engine version/context, live decode, request prefill mean and progress while reading. In upstream app tag v0.2.44, `/slots` reports `n_prompt_tokens` but omits `n_prompt_tokens_processed`. Slot counts can represent request or held tokens depending on mode. [Metrics source](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L6852-L6905) · [Slot source](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L9941-L9959) | Chat responses can report prompt, completion, cache and reasoning counts. Streaming usage and optional progress are visible to the inference client. [Usage source](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L9015-L9029) · [Streaming source](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L10700-L10725) | OrsikTop reads explicit slot CTX, observed live decode and the separate request prefill mean. Its live Prefill graph requires a supported progress counter. Prior Strata 0.1.79 and Qwen results below establish the sample behavior for that setup. The Mistral instance and its installed schema still need a read-only capture. Upstream versioned telemetry adds sample time, server instance and request identities, model context, slot/work state, rates and quality metadata. These are candidates for a fixture-tested adapter. In the pinned implementation, `rates.prefill_tok_s` carries the request prefill mean. Keep that value labelled as a mean. [Rate mapping](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/strata_cli/client.py#L554-L577) [Versioned endpoint](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L9646-L9653) |
| vLLM | V1 Prometheus `/metrics` provides generation totals, prompt tokens by source, running and waiting requests, prefix-cache counters and KV usage per engine. Prompt stats can arrive at the first output. [Metrics](https://docs.vllm.ai/en/stable/usage/metrics/) · [Reporting cadence](https://github.com/vllm-project/vllm/blob/v0.34.0/vllm/v1/metrics/stats.py) | OpenAI response usage belongs to the individual request. Optional `prompt_tokens_details.cached_tokens` can corroborate warm reuse. [Chat usage source](https://github.com/vllm-project/vllm/blob/v0.34.0/vllm/entrypoints/openai/chat_completion/serving.py) `/version` reports the package version and `/v1/models` can report `max_model_len` per model. [Version source](https://github.com/vllm-project/vllm/blob/v0.34.0/vllm/entrypoints/serve/instrumentator/basic.py#L51-L54) · [Model metadata](https://docs.vllm.ai/en/v0.34.0/api/vllm/entrypoints/openai/models/serving/#vllm.entrypoints.openai.models.serving.OpenAIServingModels.show_available_models) | OrsikTop uses reported local-compute and decode deltas, completed-request timing aggregates and shared KV readings with compatible per-engine capacity. First-output reporting can concentrate prefill into one scrape interval. Long-context cold/warm validation remains open. |
| SGLang | Prometheus `/metrics` exposes scheduler/rank token counters, active throughput, queue and KV pool readings with metrics enabled. Counter modes separate prefill input, compute and cache. [Metrics collector](https://github.com/sgl-project/sglang/blob/main/python/sglang/srt/observability/metrics_collector.py) | `/server_info` reports the server runtime version. Model weight version and completion usage are separate evidence. OpenAI usage can include cached prompt and reasoning details. [Usage schema](https://github.com/sgl-project/sglang/blob/v1.0.1/python/sglang/srt/entrypoints/openai/protocol.py) [HTTP source](https://github.com/sgl-project/sglang/blob/main/python/sglang/srt/entrypoints/http_server.py) · [Native API](https://github.com/sgl-project/sglang/blob/main/docs/docs/basic_usage/native_api.mdx) | OrsikTop uses primary-rank readings, effective input or compute prefill deltas, active throughput, request aggregates and a shared KV pool when capacity matches. Validate source labels and rank changes on a real server. |

The upstream Mistral5 Nano engine can emit prompt progress and prefix reuse. The serving layer exposes progress conditionally, so capture the installed server's API responses before mapping those values. Check route support by version as well. The historical Strata 0.1.79 check observed a 404 for legacy completions, and the newer upstream route surface can differ. [Mistral engine protocol](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/nemochonk_kind.py#L1-L20) · [Serving-layer mapping](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L3616-L3633)

A request's token count, configured context limit, slot occupancy and shared KV capacity have different scopes. Preserve those scopes in the UI and fixtures. Keep unavailable readings explicit. Completed-request timing and usage can validate the dashboard against an external record. Live histories require time-aligned samples with known provenance.


### Implementation plan for CTX, Prefill and Decode

**Display contract**

- [ ] Attach source, measurement scope, timestamp and freshness to each displayed value. Distinguish current slot context, retained slot context, shared KV pool and capacity-only states. Use a filled track only for compatible measured usage and capacity. Show measured zero as zero, a dotted track when only capacity is known and a gap in history when a sample is invalid or stale.
- [ ] Separate backend-reported window rates, rates derived over a scrape interval and request means. Put the rate source and interval in diagnostics. A request mean can remain visible during Decode under its own label. Completion usage provides request totals and can validate telemetry independently.
- [ ] Keep samples attached to the endpoint, backend instance, request/slot or engine scope that produced them. Reset delta baselines on restart, reconnect, request change, counter rollback or source change. For identical counters that can be delivered late, cross-check phase/epoch and leave a gap if the interval is ambiguous.

**Adapter order**

| Priority | Backend | CTX or KV | Prefill | Decode |
| --- | --- | --- | --- | --- |
| 1 | Strata on Qwen4 | Prefer a complete, validated `/v1/telemetry` slot inventory with explicit `held_tokens`, matching request association and a compatible limit. When slot inventory is empty, use a fresh, valid legacy `/slots` pair as reported slot context. Mark idle retained context accordingly. | Keep `rates.prefill_tok_s` and `live.prefill_tok_s_mean` as request means. A prefill delta requires two fresh observations of the same request during reading and evidence of the work counted and cache reuse semantics. | Prefer a fresh backend-reported output rate with defined phase and time window. Use a documented output counter only across a valid, same-instance interval. [Strata schema](https://github.com/Niko1221/Strata/blob/v0.2.44/docs/TERMINAL_TELEMETRY_FIELDS.md) · [Rate mapping](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/strata_cli/client.py#L554-L577) |
| 2 | llama.cpp | Validate the reported selected-slot token/capacity pair for the tested build and keep any high-water mark separate. | Prefer measured `/slots` counter deltas with stable task IDs. Label aggregated counter fallback with its actual reporting interval and scope. | Validate slot-derived and aggregate output deltas across request completion. Avoid double-counting the tokens already seen in the slot. [Server API](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) |
| 3 | vLLM | Use a shared KV-pool track with usage and capacity matched per engine. Report per-model `max_model_len` separately. | Label local-compute counter deltas as reported work per scrape interval. The first output can publish prefill statistics in a batch. Keep finished-request averages separate. | Use matched generation counter deltas with clear engine scope. Reset when the reported engine set changes. [Metrics](https://docs.vllm.ai/en/stable/usage/metrics/) · [Reporting cadence](https://github.com/vllm-project/vllm/blob/v0.34.0/vllm/v1/engine/output_processor.py) |
| 4 | SGLang | Match usage and capacity by rank and pool. Verify the full and sliding-window pools independently before displaying a hybrid model's KV track. | Use verified scheduler/rank counters. Keep compute, effective input and cache hits distinguishable. | Use the active scheduler's reported throughput or a matched generation delta with its actual interval. Avoid counting replicated ranks twice. [Metrics collector](https://github.com/sgl-project/sglang/blob/v1.0.1/python/sglang/srt/observability/metrics_collector.py) |
| 5 | Mistral endpoint and other compatible servers | Verify that endpoint's backend identity first. If it is Basalt, confirm the semantics of `ctx_used/n_ctx` and keep logical context separate from GPU KV. An API that provides only model limits can display capacity only. | For Basalt, require same-request `prefill_done` deltas within prefill and verified cache semantics. An API with only completion usage has no passive live rate. | Verify Basalt's rate and phase or use validated deltas. For other servers, require an independently identified source before enabling live telemetry. [Basalt slot source](https://github.com/jesdga95/basalt/blob/v0.10.0/serve/service_status.py#L134-L187) |

**Required coverage and how to obtain it**

For each supported backend profile, require an occupied context and measurable
Prefill and Decode for a controlled active request. A profile identifies the
server version, enabled telemetry and scope. If the stock API is insufficient,
the profile includes the collector or server instrumentation needed to pass
the checks. Track incomplete profiles until the required measurements work.

- [ ] Keep all three dashboard rows populated with a number or an actionable
  state. Show 0 tok/s for current activity only when a reliable phase or
  empty active-request inventory confirms idle. Keep a last measured rate
  with its age when useful. If setup is incomplete, display the missing input
  and how to enable it. Capacity alone does not establish context occupancy.
- [ ] Add an opt-in client metrics feed for existing inference requests. Consume
  explicit token counts, prompt progress and timing from the existing response
  stream where supported. Export only numeric telemetry, phase and ephemeral
  correlation. Avoid request content, completion text, credentials and any
  extra inference. Use timestamps and token-count changes for client-observed
  throughput. HTTP chunks and text length are not token counters.
- [ ] **Strata and llama.cpp:** combine server slot counters with optional
  stream `prompt_progress` where the normal client supports it. Validate
  cached-prefix semantics on both cold and warm runs. If a Strata build only
  exposes the request mean or a fixed prompt length, add an upstream/server
  export for computed Prefill tokens and occupied slot context at decode time.
  [Strata stream source](https://github.com/Niko1221/Strata/blob/v0.2.44/terminal/serve/server.py#L8915-L8931) · [llama.cpp server API](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- [ ] **vLLM and SGLang:** use measured engine or scheduler throughput and
  matching shared KV-pool counters for the server overview. For per-request
  context and continuous Prefill, validate backend scheduler events or extend
  the server export to expose processed input, output and current context
  against the same request and limit. An output stream can supplement Decode
  when it carries explicit output-token counts. [vLLM metrics](https://docs.vllm.ai/en/stable/usage/metrics/) · [SGLang collector](https://github.com/sgl-project/sglang/blob/v1.0.1/python/sglang/srt/observability/metrics_collector.py)
- [ ] **Mistral on a compatible backend:** verify which server it is and test
  its own explicit context and phase counters. For Basalt, validate
  `ctx_used`, request-correlated `prefill_done` and decode `tok_s` before
  graduating the adapter. For a generic OpenAI-compatible endpoint, use a
  client feed or a server exporter. Request usage alone can support a final
  token total and cannot recover live prefill or resident context.
  [Basalt slot producer](https://github.com/jesdga95/basalt/blob/v0.10.0/serve/service_status.py)

**Verification and rollout**

- [ ] Expose the full validated slot inventory in a scrollable dashboard view. Add engine, rank and pool rows for batching backends with their own scope labels. The field inventory and sources are in [Telemetry verification](TELEMETRY_VERIFICATION.md#dashboard-field-inventory-for-v092). Single-server diagnostics lists all reported, identified slots.

- [ ] First change: add sanitized Qwen4 schema-v1 and legacy fixtures for the observed empty versioned slot inventory, legacy busy/idle slot and request prefill mean. Assert that an empty inventory preserves the legacy CTX pair and produces no live Prefill point from the mean. Implement the smallest adapter change that passes these fixtures.
- [ ] Add fixture sequences for each backend covering idle, prefill, decode, completion, reconnect, restart, slot reuse, missing fields, stale samples, duplicate series and multiple active requests. Include a warm prefix case and mismatched engine/rank/pool capacities. Assert exact source labels, dashboard tracks and graph gaps, in addition to numeric values.
- [ ] Confirm each backend on a named build with existing traffic and read-only capture. Record endpoint, phase, scope and sample time, with prompt text, request IDs and credentials removed from the evidence. Use short timeouts, bounded response sizes and existing endpoint credentials. Treat HTTP 404 as an absent optional route and show auth or schema failures explicitly. Release each adapter after both fixture and live checks, and keep unavailable capabilities recorded per backend.

### Evidence — passive Qwen4 observation on cf-desktop

On 2026-12-26, the Windows and Ubuntu loopbacks both reached port 8080.
Strata reported engine 0.1.79 and model `qwen4-35b-a3b-ud-q4_k_m`.
During existing generation, legacy `/slots` reported a busy slot with
`n_prompt_tokens=79` and `n_ctx=262144`. The same count persisted in an
idle sample. The slot did not report `n_prompt_tokens_processed` or
`held_tokens`. Legacy `/metrics` reported a request prefill mean of
650.9 tok/s and reached 614.6 tok/s on a subsequent request. No reading
phase was observed during this capture.

`GET /v1/telemetry` returned schema 1 with a context of 262144. Its
`rates.prefill_tok_s` matched the reported request mean. A later active
sample reported one effective slot, but its `work.slots` array was empty.
Keep the legacy context observation available for this build when the
versioned response has a partial slot inventory. This observation covers
Qwen4 on 8080. Live Prefill during reading and the Mistral endpoint are still
open. The capture submitted no inference request.

### Evidence — passive Mistral observation on cf-desktop

On 2026-12-26, the Windows loopback at port 8082 reported
`/v1/status.service=basalt`, engine 0.10.0 and `mistral-5-nano`.
The JSON metrics shape included `conversation`, `live.slots.queue_depth`
and `live.kv`. The current adapter recognizes this shape as Basalt.
`/v1/telemetry` returned HTTP 404.

During an existing request, `/slots` reported logical context rising from
166576 to 166808 tokens out of 262144. Idle retained context was 166822
tokens. During prefill the slot returned a planned prompt length in
`ctx_used` and no `prefill_done` progress sample. The adapter now uses
`ctx_used` for decoding and idle slots and shows capacity only during
prefill. It displays the backend's reported Decode rate, observed from
145.7 to 155.8 tok/s, and separately labels the engine's latest Prefill
mean as `PP LAST AVG`. That mean was 525.5 tok/s across a request boundary
and cannot be assigned to the next request or used in the live history.
Live Prefill and occupied context during prefill remain open. No inference
request was submitted. [Basalt slot and rate source](https://github.com/jesdga95/basalt/blob/v0.10.0/serve/service_status.py)

## 0.9.3 — Hardware and remote sources

- [ ] Physical Windows NVIDIA validation on cf-desktop (if Windows is active) with NVML, processes, clocks and CLI diagnostics (repeated native build/driver cross-check; WDDM per-process VRAM and local process mapping unavailable).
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

## Evidence: 2026-12-22 — Windows diagnostics correction and read-only soak

- Reproduced misleading CPU classification on physical cf-desktop using the verified v0.9.0 portable binary and explicit loopback Strata endpoint: Windows reports Intel i9-12900K, 16 physical / 24 logical CPUs; OrsikTop reported `classes: P=— E=— LP=—`, all 24 core kinds unknown but `hybrid: no`. The current Windows topology implementation does not classify P/E cores, so a definite negative was not justified. Scoped fix `e7ec491b89d41b6e64792ebc1b67b2ef6d7ea394` reports `hybrid: unknown (P/E classes unavailable)` when unresolved, preserving the verified P/E rendering and no fabricated topology. Added regression test; no new CPU classification algorithm.
- Built that exact source on physical Windows in the existing isolated validation workspace (installed Rust 1.98.1, offline locked dependencies, two build jobs). Both targeted CPU diagnostics tests passed and the new native executable's `diag` exited 0 with the corrected unknown status. Actual NVIDIA NVML vs independent nvidia-smi: 23013/24564 MiB VRAM on both, 1% GPU load on both, 30 °C vs 30.02 °C, 52.0 vs 51.86 W, driver 621.47; driver clocks 2565/10251 MHz; OrsikTop reported clocks/fan/PCIe/encoder-decode capability and native CPU frequency 4419 MHz. 24 process-memory rows queried by nvidia-smi, all N/A under WDDM; diagnostic local process mapping not computed. No process-VRAM or P/E detection claim. [CI 51014329361](https://github.com/exclude-barrier/OrsikTop/actions/runs/51014329361) and [release plan 51014329229](https://github.com/exclude-barrier/OrsikTop/actions/runs/51014329229) passed; Linux 763/11 ignored, Windows 750/11 ignored, zero failures, Python 7/7.
- Added opt-in `live_monitor_read_only_soak` (`788d25ba4432ac9590e058bbfbc99c317d210352`), bounded to 60 s and 500 ms cadence. Only samples real monitor HTTP telemetry; never sends a completion. SentinelX job `job_a6a4155fa001` completed successfully (exit 0; harness explicitly 1 passed, 0 failed, 60.07 s; wrapper did not print a numeric child exit code). Same Strata 0.1.79, 262144 window, idle before/after, request count 3→3 (no inference request). **120/120 connected metric samples**, zero invalid/non-finite/negative/mismatched-provenance live rates. Monitor sample latency avg 4.71 ms, p95 5.74 ms, max 6.98 ms. Actual Windows debug test process: 30 observations; working set 6.01→16.98 MiB (peak 16.98), peak private 5.70 MiB, 0.688 CPU-seconds through 58.33 s (~1.18% of one logical CPU). Startup allocations, not evidence of a stable memory plateau. These are short, idle, single-monitor measurements, not sustained active-server/worker-queue/TUI soak, not a release-build benchmark, and no comparable fixture baseline measured yet.
- Initial soak test commit failed formatting; corrected only rustfmt in `ed4f7625941f56b3443049877442a41a70569085`. [CI 51015097931](https://github.com/exclude-barrier/OrsikTop/actions/runs/51015097931) and [release plan 51015097964](https://github.com/exclude-barrier/OrsikTop/actions/runs/51015097964) passed at that exact head: Linux 763 passed/12 ignored and Windows 750 passed/12 ignored, zero failures, Python 7/7; extra ignored test is the explicitly opt-in soak run above. The only enrolled host is cf-desktop; other hardware/backends, 128 Ki configured window and live SSH/exporter coverage remain blocked or pending. No merges to main, tags, releases, installs, reboots or user-setting changes.
