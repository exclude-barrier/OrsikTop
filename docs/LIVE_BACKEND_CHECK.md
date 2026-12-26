# Live backend and long-context verification

This is an opt-in integration check, not a hardware benchmark or a claim that
every server exposes each metric. Existing captured fixtures and mock HTTP
tests run on every CI build. The following test uses a real inference server
and must be run separately on the machine hosting that server.

## Matrix

Run each supported backend with its actual server version, once with a 128 Ki
token window (131072) and once with a 256 Ki token window (262144), where the
model, memory and backend support that capacity. Use a single request and a
cold prompt cache for the first run; repeat with a warm cache if supported.

| Backend | Live prefill source | Live decode source |
| --- | --- | --- |
| llama.cpp | Verified slot deltas, otherwise aggregate metric deltas | Same |
| Strata | Verified slot deltas, if available; otherwise separately labeled request mean | Windowed live.tok_s |
| SGLang | Effective input or realtime compute delta | Active-rank gen_throughput |
| vLLM | Per-engine local_compute delta (not cached tokens) | Per-engine generation delta |

The KPI labels SLOT, DELTA, WIN and GAUGE describe the rate source; the full
source is also printed in diagnostic output when a rate is available.
PP REQ AVG is not a live graph sample. Missing telemetry is unknown, not zero.
A KV pool (SGLang/vLLM) is not a request context window.

## On the inference host (Linux, bash)

Start the desired backend with metrics enabled and the chosen context size.
Use the actual model identifier accepted by its OpenAI-compatible completions
endpoint. Prepare a non-sensitive text file with the model's own tokenizer:
target 95–99% of the context window and reserve at least 128 output tokens.
Use a prompt that encourages a sufficiently long answer. For a cold test,
change the first tokens or clear the cache before running.

```bash
export ORSIKTOP_LIVE_SERVER=http://127.0.0.1:8080
export ORSIKTOP_LIVE_BACKEND=strata # llama.cpp, strata, sglang, vllm
export ORSIKTOP_LIVE_VERSION='YOUR_ACTUAL_SERVER_VERSION'
export ORSIKTOP_LIVE_MODEL='YOUR_MODEL_ID'
export ORSIKTOP_LIVE_CONTEXT=131072 # repeat with 262144
export ORSIKTOP_LIVE_PROMPT=/path/to/tokenizer-sized-prompt.txt
# Optional, if the completion endpoint requires a key:
# export ORSIKTOP_LIVE_API_KEY=...
cargo test --locked live_long_context_backend -- --ignored --nocapture
```

The test confirms backend identity. Strata uses `/v1/chat/completions` (the legacy `/v1/completions` route is not available on verified Strata 0.1.79), and its reported engine version and configured context must match the test configuration. Other backends use `/v1/completions`. The summary records version provenance as
`metrics.engine.version` for Strata, `version.version` for vLLM and
`server_info.version` for SGLang. The vLLM and SGLang metadata probes are
read-only and time out after five seconds. A missing route (HTTP 404) or an
operator-supplied llama.cpp version is recorded as `version_source=operator`.
The summary also records `context_source`. For vLLM, the harness checks the
selected model's `max_model_len` from `GET /v1/models` before sending a completion,
when the route and an unambiguous limit are available. Strata uses
`metrics.engine.context`. If no supported metadata confirms a limit, the
configured window is recorded as operator-supplied. Request capacity and
shared KV-cache capacity are reported separately. The harness samples OrsikTop's real monitor every
250 ms plus HTTP latency during one completion, checks rate provenance and
finiteness, and verifies the returned prompt-token count rather than estimating
it from file size. It reports whether live prefill, request mean, decode and
context/KV occupancy were observed. A Strata request mean can satisfy the
prefill evidence requirement but it is reported separately from live prefill.
A missing decode or prefill observation fails the test (repeat with a longer
answer/uncached prompt or record the unavailable capability). The reported
context flag is observational, not a requirement for backends without it.
The test logs numbers and backend/version only, not prompt or completion text.

To observe an existing workload for 60 seconds, set `ORSIKTOP_LIVE_SERVER` to
the loopback endpoint in the dashboard's environment and run:

```sh
cargo test --locked live_monitor_read_only_soak -- --ignored --nocapture
```

This monitor check submits no completion. It reports samples with active work
and samples in prefill, then counts live prefill, request prefill mean and
reported slot occupancy separately. With zero active samples, those counts
describe the capture only and leave active-request support undetermined.
It exits with failure if the server doesn't return token usage or the prompt
doesn't fill at least 95% of the configured window. The completion timeout
is 30 minutes. Use localhost; no external inference endpoint is contacted.

## Compatibility evidence

Record the backend build, model, context configuration, GPU, test output and
any missing sources. Extend the captured fixtures with representative,
sanitized metrics from each new exporter version, then run
`cargo test --locked` before updating the supported-version documentation.
Do not store raw prompts, credentials, or responses in the repository.
The 128k and 256k fixture tests validate counter logic, not GPU feasibility.
