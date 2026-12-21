# OrsikTop

**Fast terminal monitoring for local LLM Orks.**

[![Latest release](https://img.shields.io/github/v/release/exclude-barrier/OrsikTop)](https://github.com/exclude-barrier/OrsikTop/releases/latest)
[![CI](https://github.com/exclude-barrier/OrsikTop/actions/workflows/ci.yml/badge.svg)](https://github.com/exclude-barrier/OrsikTop/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-green.svg)](LICENSE)

OrsikTop brings **LLM inference, GPU telemetry, system load and processes** into one terminal dashboard. Monitor llama.cpp, Strata, SGLang or vLLM endpoints alongside the Linux or Windows machine running OrsikTop, without a browser, daemon, database or account. Monitoring is read-only: OrsikTop does not start, stop or reconfigure your inference servers.

![OrsikTop v0.9.0 dashboard with four inference backends, remote GPUs, KV-cache occupancy and throughput](assets/orsiktop.png)

*The v0.9.0 dashboard at 160×48 cells, rendered by the actual TUI code with clearly labeled fixture data: vLLM with two remote RTX 4090 GPUs, KV-cache occupancy, prefill/decode history and local system telemetry, alongside llama.cpp, SGLang and Strata. This is a UI demonstration, not a live benchmark. Fields marked `—` are unavailable, not measured zeroes.*

[Quick start](#quick-start) · [Everyday use](#everyday-use) · [Compatibility](#compatibility-and-limits) · [Documentation](#documentation)

## Highlights

- **Inference at a glance:** a KPI row with decode, prefill, context and queue, 60-second DECODE and PREFILL history lanes, lifetime averages, request progress, slots and speculative-decoding metrics (MTP, SPEC) when the backend exposes them.
- **Four backends:** llama.cpp, vLLM, SGLang and Strata. The backend is recognized from the `/metrics` response, not guessed from the port. Local llama.cpp servers are discovered automatically, and on Linux also vLLM and SGLang.
- **Multiple servers:** monitor up to 16 endpoints concurrently. With more than one server a strip under the header shows each one with its model and live rate; offline servers fold into one `○ N offline` chip. Servers poll independently, so a slow endpoint never delays the healthy ones, and switching servers keeps their histories.
- **Auto failover:** when the selected server goes offline and another monitored server is online, the dashboard switches to the first online one. A server you picked while it was already offline stays selected.
- **Remote GPUs without an agent:** point a server's host at `ssh://user@host` (runs `nvidia-smi` over your SSH keys) or an existing DCGM / `nvidia_gpu_exporter` endpoint. The server strip then shows each box's VRAM, and selecting a remote server adds a `REMOTE GPUs` table. See [Remote GPUs](docs/USAGE.md#remote-gpus).
- **Multi-GPU table:** hosts with two or more GPUs get a `GPUs · N detected` table with utilization, VRAM, power, temperature and a trend per GPU. `LLM` marks the GPUs the selected server uses; a click on a row opens that GPU in the detail panel.
- **Settings in the TUI:** add, edit and remove additional endpoints; change GPU selection and refresh settings without restarting.
- **GPU and system telemetry:** NVIDIA, AMD and Intel backends, CPU/core activity, RAM, swap, sensors and 60-second histories. Available metrics depend on hardware, drivers and permissions.
- **Interactive processes:** sort, search, group and pin processes, with per-process GPU telemetry where available, including NVIDIA VRAM from NVML. Each process appears once, not once per thread; CPU and memory cover the whole process, while `THR` shows its current thread count.
- **Explicit uncertainty:** unknown fields and missing or expired history readings show `—`; a measured zero stays zero. Held samples are marked stale. Unknown activity is not guessed to be idle.
- **Calm, structured design:** rounded panels with one accent color each (GPU violet, LLM cyan, system amber, processes slate); green, yellow and red are reserved for states.

![Multi-GPU table above the GPU detail panel, with the server strip in the header](assets/multi-gpu.png)

*Multi-GPU table on a two-GPU host (rendered with sample values). `▸` marks the GPU shown in the detail panel below.*

## Quick start

GPU readings need a working vendor driver and LLM readings need a reachable supported server. Missing telemetry does not prevent the rest of the dashboard from working.

### Windows x64

Download `orsiktop-x86_64-pc-windows-msvc.zip` from the [latest release](https://github.com/exclude-barrier/OrsikTop/releases/latest), extract it into a user-writable folder and run it from PowerShell in that folder:

```powershell
.\orsiktop.exe --server http://127.0.0.1:8080
```

No installer or runtime is needed. Checksum and provenance verification, updating and uninstalling are covered in [Windows installation](docs/INSTALLATION.md#windows-x64).

### Linux x86_64

**1. Install the latest release:**

```bash
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/exclude-barrier/OrsikTop/releases/latest/download/orsiktop-installer.sh | sh
```

This downloads and runs the release installer. For manual downloads, Cargo installation, PATH setup and release verification, see [Installation](docs/INSTALLATION.md).

**2. Start llama.cpp with metrics enabled** if you do not already have a server:

```bash
llama-server -m /path/to/model.gguf --metrics
```

The `llama serve` form also works:

```bash
llama serve -hf user/model:Q4_K_M --metrics
```

**3. Open the dashboard:**

```bash
orsiktop
```

Local llama.cpp, vLLM (`vllm serve`, default port 8000) and SGLang (`python -m sglang.launch_server`, default port 30000) servers are discovered automatically. For a fixed or remote endpoint, and for Strata, use:

```bash
orsiktop --server http://HOST:PORT
```

Auto discovery only inspects local processes; it does not scan your LAN. See [Server discovery](docs/USAGE.md#server-discovery) for selection rules.

## Everyday use

| Action | Control |
| --- | --- |
| Quit dashboard (no dialog or help open) | `q` |
| Help and metric legend | `h` |
| Settings and additional server list | `Esc` |
| Server selector | `s` |
| Search processes | `/` |
| Navigate processes | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn` |
| Change refresh interval | `-` / `+`, or click `[ - ]` / `[ + ]` |
| Sort processes | click a column header |
| Pin a process | double-click its row |
| Show a GPU in the detail panel | click its row in the multi-GPU table |
| Close dialog | `Esc` |

`Esc` closes an open dialog first; with no dialog open it opens settings.

Press `s`, move with `↑` / `↓`, then press `Enter` to select a server. The selector shows connection state, activity phase, sample age, backend, slots, context and throughput.

![OrsikTop server selector listing a generating llama.cpp server, an idle vLLM server and an offline SGLang server](assets/server-selector.png)

*Server selector with three backends (rendered with sample values): llama.cpp shows its slot and context, vLLM its shared KV pool, the offline SGLang server stays `—`.*

To manage endpoints, open **`Esc` → SERVER LIST**: `a` adds, `e` edits and `d` removes an additional endpoint. `Enter` keeps an entry; `Enter` outside entry editing saves the whole dialog. `Esc` discards the current entry or dialog. The primary endpoint stays in the Host/IP and Port fields.

Update a Linux standalone installation with:

```bash
orsiktop update
```

There are no automatic background update checks. Full controls, configuration, CLI overrides and telemetry definitions are in the [Usage guide](docs/USAGE.md).

## Compatibility and limits

- **Platforms:** Linux x86_64 and Windows x64 (portable ZIP; the release workflow builds it next to the cargo-dist Linux installer). The Windows build supports local llama.cpp discovery (`llama-server.exe`, `llama.exe`), remote endpoints of every backend, CPU/RAM/process telemetry (live CPU clock from the PDH performance counters, as in Task Manager) and NVIDIA GPU telemetry through NVML. Linux-only sources (AMD and Intel GPUs, CPU temperature and power, load average, DRM fdinfo) show `—` on Windows. Validation on a physical Windows NVIDIA GPU is pending.
- **WSL2:** runs as a Linux build. NVML in WSL2 lists no compute processes, so a server holding `/dev/dxg` with the CUDA driver loaded is attributed to the GPU when NVML sees exactly one. Known Intel hybrid desktop CPUs (12th–14th gen) show their real core count (i9-12900K: `16C/24T`) and the SYSTEM row leaves out POWER, temperature and IOW when the host does not report them.
- **llama.cpp and Strata:** llama.cpp Prometheus `/metrics` and Strata JSON `/metrics` are detected from their responses, not merely from a reachable URL. Strata endpoints must be configured explicitly. Strata does not expose an instantaneous prefill gauge; verified slot progress can supply live prefill, otherwise the reported request mean is labeled separately as PP REQ AVG. Older slot schemas also lack current context occupancy.
- **vLLM and SGLang:** discovered automatically on Linux, or configured explicitly. SGLang needs `--enable-metrics`. vLLM is read through its V1 Prometheus counters; live prefill requires the `local_compute` token series. Both batch requests without fixed slots, so the context meter shows the shared KV pool (`KV`), `SLOTS` reads `batched`, and `AVG (LIFE)`, `TIME` and `REQ (AVG)` come from the servers' own timing metrics.
- **GPUs:** NVIDIA uses NVML on Linux and Windows. On Linux, AMD uses amdgpu sysfs/hwmon and Intel uses i915/xe sysfs/hwmon. Metrics vary by vendor, platform and driver. AMD hardware and NVIDIA MIG remain fixture-tested. See the [hardware support matrix](docs/HARDWARE_SUPPORT.md) and [backend compatibility reference](docs/BACKEND_VERSIONS.md).
- **Remote servers:** LLM telemetry can come from remote endpoints. CPU, RAM, the GPU detail panel and processes describe the machine running OrsikTop. A remote host's GPUs (utilization, VRAM, power, temperature) appear only with a [remote GPU source](docs/USAGE.md#remote-gpus); they are the box's totals, not one server process's share.
- **Server limit:** at most 16 servers are polled. Extra configured endpoints are retained and marked **NOT MONITORED — limit reached**, not reported as offline.
- **Terminal size:** the full dashboard needs at least **72×22** cells. A reduced layout works from **54×16**; smaller terminals show a resize notice. The full dashboard uses one layout at every size: header and server strip, the multi-GPU table when there are two or more GPUs, GPU detail, LLM INFERENCE beside SYSTEM, then HISTORY (including the DECODE and PREFILL lanes) beside PROCESSES. The slot count is shown in the LLM panel title. Below 100 columns HISTORY takes the full width, and short terminals drop the HISTORY row.
- **Measurements:** `CTX` is reported slot context occupancy, not request progress or exact physical KV-cache use. `REQUEST` describes the in-flight request. Process `RAM` is private memory (`RssAnon + RssShmem` on Linux), so a memory-mapped model file is not counted. Unavailable values stay `—`.
- **Configuration compatibility:** since v0.4.5 additional servers are saved as a JSON array so URLs containing commas survive restart. Legacy comma-separated lists remain readable, but versions before 0.4.5 cannot read the new format. See [configuration](docs/USAGE.md).

## Troubleshooting

- **`orsiktop: command not found`:** activate `~/.local/bin` in your shell. See [PATH setup](docs/INSTALLATION.md#path-setup).
- **Offline or incomplete LLM telemetry:** check the endpoint and ensure llama.cpp was started with `--metrics`. `/slots` is optional; missing fields remain unavailable. See [Telemetry troubleshooting](docs/USAGE.md#troubleshooting).
- **Missing GPU readings:** check drivers, permissions and the [hardware support matrix](docs/HARDWARE_SUPPORT.md). Not every GPU exposes every metric.

For a bug report, collect the read-only diagnostics:

```bash
orsiktop diag
orsiktop diag --servers
```

Diagnostics redact endpoint credentials, paths and query values. Review the report before publishing it: it still contains hardware details, hostnames and addresses.

## Documentation

- [Installation](docs/INSTALLATION.md): standalone and Cargo installs, shell PATH, updating, uninstalling, checksums and attestations.
- [Usage](docs/USAGE.md): controls, settings, multi-server behavior, configuration, CLI and metric meanings.
- [Development](docs/DEVELOPMENT.md): source build, module responsibilities and validation commands.
- [Hardware support](docs/HARDWARE_SUPPORT.md) and [hardware test matrix](docs/HARDWARE_TEST_MATRIX.md): implemented paths, live evidence and remaining gaps.
- [Backend versions](docs/BACKEND_VERSIONS.md) and [live vs fixture evidence](docs/LIVE_VS_FIXTURE.md): telemetry schema support and verification limits.
- [Changelog](CHANGELOG.md) and [releases](https://github.com/exclude-barrier/OrsikTop/releases).

## Contributing

Bug reports and focused feature requests are welcome through [GitHub Issues](https://github.com/exclude-barrier/OrsikTop/issues). Include your OrsikTop version, expected behavior, steps to reproduce and reviewed diagnostics where useful. Keep changes focused on making monitoring clearer and more useful.

For source builds and checks before submitting changes, see [Development](docs/DEVELOPMENT.md).

Tag-triggered publication requires successful Rust checks, script regression tests,
security checks and an MSRV build through the reusable CI workflow. See
[Development](docs/DEVELOPMENT.md) for the validation commands.

### Backend compatibility checks

Run the opt-in [live backend and long-context test](docs/LIVE_BACKEND_CHECK.md)
against an actual local inference server. Live throughput provenance is shown
in the KPI labels when space permits and in diagnostic output.

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
