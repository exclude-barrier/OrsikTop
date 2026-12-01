# Hardware support matrix

Scope: which hardware and telemetry capabilities OrsikTop implements at the
current HEAD, and which of them are live-verified versus fixture-tested only.
The source code is the source of truth; this matrix reflects it, not the
vendor abstractions. Line anchors (`file.rs:NNN`) are point-in-time records
from before the `ui.rs`/`app.rs`/`llama.rs` decomposition (PR #98, `18c5c4e`);
the named tests still exist, now under `src/<module>/tests/`.

## Evidence levels

Three levels, aligned with `docs/LIVE_VS_FIXTURE.md`:

- **implemented** — the code path exists on the current HEAD.
- **fixture-tested** — exercised by unit tests / checked-in fixtures (or
  in-process fake servers) that run in CI; never observed on the target
  hardware or backend.
- **live-verified** — additionally executed on real hardware or a real
  backend; the box / backend is named.

Live-verification environments; each live claim names its box, with one
exception: the single live backend run for Strata (build `0.1.40`, commit
`0629648`) names no box — its evidence is the commit text only (see also
`docs/LIVE_VS_FIXTURE.md`).

- **Dev box** — Intel Core Ultra 9 288V (hybrid P+E, no LP-E cores), Intel
  Arc iGPU (xe driver, PCI `0000:00:02.0`), no NVIDIA/AMD GPU, no AMD CPU,
  non-root, kernel `7.2.5-omarchy`. The opt-in live smokes
  (`discovery_real_system_smoke`, `intel_real_system_smoke`,
  `drm_real_system_smoke`; all `#[ignore]`d, not part of CI) all pass here.
- **test-desktop** — Intel Core i9-12900K (8P+8E/24T), Intel iGPU (i915,
  `0000:00:02.0`), NVIDIA GeForce RTX 4090 (`0000:01:00.0`), a local
  llama.cpp server (`llama serve`, b10909, `--parallel 2`), non-root,
  kernel `7.2.5-omarchy`. The NVIDIA + local-llama.cpp (S24) environment,
  captured 2026-09-18.
- **cf-laptop** — Windows x64, HP OmniBook Ultra Flip 14 with Intel Core Ultra 9
  288V, Intel Arc 140V and 32 GB of shared memory. Local llama.cpp b12864
  inference, captured 2026-12-01.

## Status values

- **Supported** — implemented and live-verified where applicable.
- **Partial** — implemented but with explicit gaps (see the last column).
- **Unsupported** — not implemented.
- **Untested** — implemented and fixture-tested, but never run on the target
  hardware.

A provider abstraction existing does not by itself count as support.

## Matrix

### Windows x64

The Windows build uses NVIDIA NVML for device telemetry, `sysinfo` for CPU, memory and processes, and Win32 for process discovery and thread counts. Windows NVIDIA device telemetry is implemented and pending live verification on the RTX 4090. Under WDDM, per-process GPU memory is unavailable through NVML. Windows AMD and Intel GPU telemetry, CPU temperature and power, Linux load averages, and per-process DRM metrics are outside the Windows implementation. Missing values appear as `—`.

**Live on `cf-laptop` (2026-12-01).** OrsikTop discovered a local llama.cpp
b12864 server automatically. The TUI showed active generation, an occupied
slot and live decode throughput with `Ornith-1.5-9B-Q4_K_M.gguf` on Vulkan.
The verbose 32,768-token configuration confirmed all 33 model layers offloaded
to the Intel Arc 140V, Flash Attention, Q8_0 K/V and a 544 MiB KV allocation.
With a 31-token prompt and 160 generated tokens per run, llama.cpp reported
7.93 and 9.31 tok/s at a configured context of 32,768 tokens and 8.89 tok/s at
65,536 tokens. These rates are short-run decode averages.

A Vulkan-only run with a 4,096-token context generated 640 tokens in
about 61 seconds at 10.50 tok/s. OrsikTop showed active generation, the busy
slot and live decode throughput during the request.

The multi-server run used two local b12864 processes serving the same GGUF, one
with full Vulkan offload and 4,096 context tokens and one CPU-only with
2,048 context tokens. `diag --servers` connected to both. The selector
tracked each server's slots and throughput during overlapping requests.
See [live vs. fixture verification](LIVE_VS_FIXTURE.md#multi-server).

### Linux

| Capability | Status | Evidence | Missing / why unverified |
| --- | --- | --- | --- |
| NVIDIA discrete GPU | Partial | `src/providers/nvidia.rs` (NVML via `nvml-wrapper`): utilization, memory total/used/free, encoder/decoder, power, temperature, clocks, fan, PCIe link info; `sanitize()` clamps or drops non-finite values; init failure becomes an `error` string, never a fake zero; enumeration cached at construction; device resolved by UUID or PCI bus id, never a bare ordinal; fixture tests in `providers::nvidia`. **Live-verified on an RTX 4090 (test-desktop)** during active inference: GPU 97% / VRAM 23.4/24.0 GiB / 369/450 W / 64 °C / fan 58% / PCIe TX 251.5 MB/s — semantically consistent with a same-moment `nvidia-smi` (91% / 23947/24564 MiB / 63 °C / 387.98 W) | Only a GeForce RTX 4090 is live: data-center GPUs and multi-NVIDIA index selection remain untested; MIG is implemented but untested (see the NVIDIA MIG row) |
| AMD discrete GPU | Partial (Untested) | `src/providers/amd.rs` (amdgpu sysfs + per-BDF hwmon): `gpu_busy_percent`, `mem_info_vram_total`/`_used`, `product_name`; hwmon temperature, sclk/mclk, power, fan RPM; fixtures `samples_amd_dgpu_full_sensor_set`, `malformed_sysfs_values_degrade_to_none_not_fakes` (run in CI) | No AMD hardware on the live box |
| Intel discrete GPU (Arc, xe/i915) | Partial | `src/providers/intel.rs`: xe per-GT sysfs graphics clock + throttle reasons; i915 root-GT `rps_cur_freq_mhz` + `throttle_reason_*` booleans (card dir, then `gt/gt0` fallback); hwmon exists only for dGfx and provides `temp1_input` + `power1_max` (PL1); by design `None`: GPU busy, memory bandwidth, VRAM total/used, instantaneous power draw, fan max; fixtures in `providers::intel` (i915 shapes built from kernel source) | Live-verified for the xe branch on the dev box's iGPU (`intel_real_system_smoke`, `clock=Some(800.0)`) and for i915 iGPU clocks on `cf-desktop` (2026-10-19 re-run, driver 615.78.08, `--gpu 0000:00:02.0`: clocks reported, all other GPU fields `—`; `docs/HARDWARE_TEST_MATRIX.md` row 2, `docs/LIVE_VS_FIXTURE.md`); the dGfx hwmon branch (Arc dGPU) is not live (no Arc dGPU on any box) |
| Intel integrated GPU (iGPU/APU) | Supported | xe APU at `0000:00:02.0` on the dev box: all three `#[ignore]`d smokes pass (discovery, intel, drm); clock + throttle reason from GT sysfs; temperature and power limit degrade to `None` because APU iGPUs register no hwmon (documented by design, `docs/S7_STAGE_SUMMARY.md`) | — |
| AMD integrated GPU / APU | Partial (Untested) | `src/providers/amd.rs`: VRAM is the kernel-reported system-memory carveout (`mem_info_vram_*`), reported as shared, never presented as discrete VRAM; where hwmon is absent, thermal/clock/power/fan degrade to `None`; fixtures cover the carveout shape | No AMD APU hardware |
| NVIDIA MIG | Partial (Untested) | Stage S17: `src/providers/nvidia.rs` builds the MIG topology once at construction per physical device (`mig_mode()` enabled → `mig_device_count()` → probe each `mig_device_by_index`); a child's identity is the driver UUID (`Device::uuid()`) when it carries the `MIG-` prefix — modern opaque `MIG-<uuid>` or legacy `MIG-<GPU-UUID>/<GI>/<CI>` — else the synthetic `{parent-uuid}#mig-{slot}` fallback; `is_mig_uuid` accepts any non-empty `MIG-` prefix, and GI/CI are extracted only from the legacy slash form (an opaque UUID encodes none, so nothing is fabricated); `GpuSelector::parse` classifies `MIG-…` as `Uuid` (never PCI BDF) and resolves it through `device_by_index(parent).mig_device_by_index(slot)` (name = parent name + ` MIG {slot}`); process→child mapping via `running_compute_processes()` `gpu_instance_id`/`compute_instance_id` only when a child has trustworthy instance ids (`src/gpu_map.rs` `attribute_process_keys` — one placement yields exactly one identity, unmatched placements degrade to the parent); the LLM chip matches MIG parent↔child (`src/ui.rs` `gpu_in_mapping`). Child metrics NVML does not expose per MIG handle (temp/power/fan/clocks/PCIe) render `—`, never fake zeros | **Unverified:** the exact UUID form a driver emits (no MIG hardware, A100/H100-class, on either live box) and whether `Device::uuid()` on a child handle returns a `MIG-…` value at all; nvml-wrapper 0.13 exposes no per-device GI/CI accessor (only `ProcessInfo.gpu_instance_id`/`compute_instance_id`), so GI/CI is trusted only from the legacy UUID encoding and an opaque/synthetic child is never guessed. **Limitation:** topology is captured at construction only — an admin re-partition requires an OrsikTop restart. No MIG hardware (A100/H100-class) on either live box; fixture-tested only (`providers::nvidia` `mig_child_key_*`, `gpu_map` `attribute_*`/`mig_child_evidence_*`/`combine_mig_*`, `domain` `mig_uuid_*`, `ui` `gpu_in_mapping_matches_mig_parent_and_child`) |
| Multi-GPU systems | Partial | Discovery enumerates every display-class PCI GPU, sorted by BDF (fixture `discovery::discovers_intel_xe_igpu_and_amd_dgpu_sorted_by_bdf`); **live on a 2-GPU machine (test-desktop: i915 iGPU + NVIDIA 4090)** — both enumerated and BDF-sorted in `diag`, `Auto` resolves to the NVIDIA; `GpuSelector::Index(n)` is the n-th NVIDIA on mixed machines and the n-th overall on NVIDIA-less machines (`src/gpu.rs` `resolve_discovered`, `docs/S1_S4_STAGE_SUMMARY.md`); multi-GPU process evidence yields `GpuMapping::Multi` (fixture `multi_gpu_when_process_opens_two_render_nodes`) | Index selection across multiple NVIDIA GPUs and the `Multi` mapping state remain fixture-only |
| Heterogeneous GPU systems | Partial | Mixed-vendor discovery + per-vendor provider dispatch is fixture-tested (the iGPU+dGPU discovery fixture above); **live on test-desktop (i915 iGPU + NVIDIA 4090)**: both discovered, `Auto` selects the NVIDIA (`src/gpu.rs` `resolve_discovered`), the selected GPU is sampled via its vendor provider | The iGPU's own provider was never sampled there (`Auto` takes the NVIDIA), so dual-vendor concurrent telemetry is unverified |
| Intel hybrid CPU (P + E cores) | Supported | `src/cpu.rs` `detect_topology`: hybrid-PMU cpumasks (`/sys/devices/cpu_core|cpu_atom|cpu_lowpower/cpus`), disjoint masks, each CPU in exactly one class → P/E/LP-E; live (`docs/S10_STAGE_SUMMARY.md`): P=4 E=4 LP=0, hybrid=true, matching sysfs on the 288V. LP-E (third class): implemented + fixture-tested (`fixture_detects_low_power_group_disjoint_from_atom`); UI renders the P/E minibar for two classes, LP-E via heatmap suffix + `+nL` title | LP-E not live: no LP-E cores on this box |
| Conventional Intel CPU | Partial | Same topology pipeline; non-hybrid shapes covered by `cpu::fixture_tests` (`cpu_capacity` fallback, SMT sibling heuristic); vendor/model from `/proc/cpuinfo`; cpufreq/hwmon paths are vendor-neutral | The live box is a hybrid Intel; an all-P Intel has not been live-tested |
| AMD CPU | Partial (Untested) | Vendor-neutral `/proc/cpuinfo` vendor/model; cpufreq + hwmon temperature walkers include AMD sensor names (`k10temp`, `zenpower`, `x86_pkg` — `src/cpu_sensors.rs`); no hybrid-PMU files → `cpu_capacity` fallback → SMT heuristic; fixtures in `cpu::fixture_tests` | No AMD CPU on the live box |
| cpufreq | Supported | `src/cpu_sensors.rs`: per-policy frequencies, weighted average across policies (not per-core); live (`docs/S11_STAGE_SUMMARY.md`): `freq=Some(1505.9)` MHz | — |
| hwmon temperatures / fans / power (CPU) | Partial | Temperature live on this box (coretemp, 46.0 °C; preferred package/Tctl over per-core; −20..150 °C range filter, out-of-range dropped, not clamped); power via RAPL (next row) — live result here is `None` (non-root); CPU fans: **not implemented** (no fan reading exists in `src/cpu_sensors.rs`). GPU fans: AMD hwmon fan RPM + NVIDIA NVML fan are implemented (both untested live); Intel has no fan telemetry (`None` by design) | CPU fan telemetry missing; power `None` under non-root (RAPL row) |
| RAPL | Partial | Fully implemented: `/sys/class/powercap` `intel-rapl`, two `energy_uj` reads across a bounded ~50 ms window (kernel `udelay` bound where present); fixtures `power_none_without_rapl`, `power_none_when_energy_counter_unreadable` | `power=None` on the dev box because `energy_uj` is root-only (`0400 root:root`) and OrsikTop runs non-root (`docs/S11_STAGE_SUMMARY.md` §4); reports real watts under root or on a world-readable kernel |
| DRM/sysfs discovery | Supported | `src/discovery.rs`: `/sys/class/drm` → PCI device dir, PCI class base 0x03 required, results sorted by BDF (enumeration order is never identity); vendor from driver binding (`nvidia`/`amdgpu`/`i915`/`xe`) else PCI vendor ID (0x10de/0x1002/0x8086); live: `discovery_real_system_smoke` on the xe card | — |
| DRM fdinfo per-process telemetry | Supported | `src/drm.rs`: `/proc/<pid>/fd` → filter symlinks to `/dev/dri/*`, read `/proc/<pid>/fdinfo/<fd>`, parse canonical `drm-*` keys; per-BDF resident/total bytes, per-engine `busy_ns` or `cycles_busy/cycles_total` → derived utilization; baseline state pruned each cycle; 13 fixture tests + `drm_real_system_smoke` (observed the display server's DRM fds) | — |
| Stable PCI BDF / UUID identity | Supported | `src/domain.rs` `DeviceId`: PCI BDF primary, vendor UUID secondary; `card0` names and NVML ordinals are never identity; enumeration is BDF-sorted; BDF live on both boxes (xe iGPU `0000:00:02.0` on the dev box; i915 iGPU + NVIDIA 4090 on test-desktop) — the 4090 carries one canonical 4-digit BDF (`0000:01:00.0`) through discovery, provider, and LLM mapping | UUID resolution goes through NVML enumeration only (NVIDIA); the UUID half never rendered live because the BDF is primary |
| llama.cpp server discovery | Partial | `src/discovery_llm.rs`: `/proc` cmdline scan for `llama-server` / `llama serve`, endpoint from `--host`/`--port` args, deterministic order (lowest port, then endpoint string) — never by PID — de-duplicated, all candidates kept; configured `server=` honored via `ServerSource::Configured`; no live reachability probe (S15). **Live on test-desktop (S24)**: a local `llama serve` process (b10909) was auto-discovered with no `--server`; TUI header `LLM ENDPOINT 127.0.0.1:8081 ·auto`, status connected; `diag` reports the candidate with PID attribution (pid 1224246) | Multi-candidate ordering (lowest port) remains fixture-only: one local server was observed |
| llama.cpp → GPU mapping | Partial | `src/gpu_map.rs`: render-fd evidence (the process's open `/dev/dri` nodes) + NVML compute-app evidence, de-duplicated by stable key; explicit Single/Multi/Unknown states (`src/domain.rs`, `Default == None`); surfaced in the TUI by S23 (commit `a48596a`: "LLM" chip on the GPU panel + `GPU <BDF/UUID>` line in the LLM panel); 12 `gpu_map::tests` + domain tests. **Live on test-desktop (S24)**: the local server's NVML compute-app evidence maps to `GpuMapping::Single`, key `0000:01:00.0`, evidence `NvmlCompute`; the TUI rendered the `LLM` marker on the GPU panel and the `GPU 0000:01:00.0` identity line. Live validation caught and fixed a BDF-domain mismatch (NVML's 8-digit `00000000:01:00.0` never unified with sysfs's 4-digit form — identity line rendered 8-digit, name/vendor unresolved): ingress normalization `normalize_pci_bdf` at every BDF entry point, 4 regression tests | The render-fd (non-NVML) evidence branch and the `Multi` state remain fixture-only; an explicit `--server` has no PID attribution, so its mapping is `Unknown` by design |
| Multi-slot / parallel llama.cpp | Partial | Slot-based sampling of a single server via `/slots` (slot-based live TPS, S14); **live-verified against a remote `--parallel 2` llama.cpp server (b10909, Qwen3.8-27B UD-Q4_K_M) over Tailscale**: the context pair is read from one display slot (most-used busy, else most-used) — idle frames showed the most-used slot's retained pair (98,315/115,200, cross-checked against `/slots`) and busy frames showed the busy slot's own pair (1,277/115,200 while another slot retained 79,549); **also live-verified against a local `--parallel 2` server on test-desktop (S24)**: SLOTS 1/2, per-slot CTX 98,307/115,200 tok, MTP3, spec counters 310,316 draft / 187,897 accepted (60.6%); aggregate live TPS over active slots; spec/MTP counters incl. the 3 s acceptance hold; 14 regression tests in `llama.rs`; multiple local servers remain candidates switchable via `server=`/the selector (S15); each server has its own `LlamaMonitor` (`src/app.rs` `new_server_monitor`) and every server is polled concurrently in the background (see the Multi-server polling row) | — |
| Multi-server polling | Partial | `src/app.rs` `spawn_llm_worker`: the background worker polls every **monitored** server concurrently — bounded by the `MAX_MONITORED_SERVERS = 16` cap (`src/domain.rs:25`); servers past the cap are split into `overflow` (`src/main.rs:438`) and `diag` reports them as "not polled — availability not checked" (`src/diagnostics.rs:569`). One shared `LlamaMonitor` per server (`new_server_monitor`) with one in-flight poll per server at a time; completed samples are delivered as soon as they are ready, and a slow server is skipped next cycle instead of delaying the others (F4 resolved in `docs/RUNTIME_RISKS.md`). Per-server identity is keyed by endpoint + process identity, so a same-endpoint restart rebuilds only that server's caches (`rebuild_server_monitors`). Fixture-tested against in-process fake servers: `real_worker_polls_multiple_servers_independently` (`src/app.rs:2873`), `an_unreachable_server_does_not_block_a_healthy_one` (`:2921`), `a_slow_server_does_not_delay_a_healthy_servers_delivery` (`:3044`), and — the direct test of `rebuild_server_monitors` — `rebuild_resets_monitor_on_a_same_endpoint_restart` (`:2967`); `changed_identity_keys_detects_only_restarted_servers` (`:3007`) covers the separate app-side history reset (`changed_identity_keys`, `src/app.rs:821`, called at `:758`) | The Linux target has single-server live evidence (test-desktop S24). The Windows x64 section records a separate two-server live run |
| Strata backend (JSON `/metrics`) | Partial | `src/strata.rs` recognises Strata's JSON body (vs llama.cpp's Prometheus text) and normalises `totals` + `live`: LIVE decode rate from `live.tok_s` only while generating, LIVE PP unavailable (Strata exposes no instantaneous prefill rate), AVG (LIFE) from cumulative `totals`, counter-reset/format-switch resets the baseline; CTX `used` only from a slot's `n_prompt_tokens` (never inferred from prompt/generated counts). Fixtures `maps_the_verified_strata_schema` (`src/strata.rs:439`), `live_rates_*`, and end-to-end fake-server tests `sample_reads_strata_json_metrics_end_to_end` (`src/llama.rs:1406`), `strata_old_slots_report_capacity_only_never_occupancy` (`:2208`), `strata_new_slots_report_direct_occupancy` (`:2228`). A Strata server is monitored only when configured explicitly with `server=`/`servers=`, because local auto-discovery matches llama.cpp processes only (`README.md:79-81`). Live-verified against Strata build `0.1.40` (box not named, commit `0629648`) | Only Strata `0.1.40` was observed live; the newer `/slots` shape with `n_prompt_tokens` is captured (`tests/fixtures/slots_strata_{old,new}.json`) but not live-re-verified; the live run names no box |
| Unavailable/unsupported telemetry fallback | Supported | Project invariant: missing metric → `None` → rendered "—", never a fake 0. NVML init failure → `error` string; malformed sysfs → `None` (`malformed_sysfs_values_degrade_to_none_not_fakes`); non-root RAPL → `None` (observed live on this box); APU without hwmon → temp/power `None` (observed live on this box) | — |

## Gaps → future work

Items that should become engineering tasks:

- NVIDIA coverage beyond the RTX 4090: data-center GPUs, multi-NVIDIA index selection, and the UUID half of identity (NVML-resolved, never rendered live because the BDF is primary).
- Live verification on AMD hardware (amdgpu dGPU + APU providers, AMD CPU sensor names) — needs AMD hardware.
- Live verification of the Intel Arc dGPU (i915 dGfx) hwmon branch — needs that hardware; xe iGPU and i915 iGPU clocks are already live.
- NVIDIA MIG live verification — implemented in S17 (fixture-tested), needs A100/H100-class MIG hardware; the `Device::uuid()`-on-MIG-child assumption and the restart-on-repartition limitation should be confirmed there.
- CPU fan telemetry — not implemented.
- RAPL under root (or world-readable `energy_uj`) — implemented, needs a root deployment to be live-verified.
- Multiple local llama.cpp candidates: Linux multi-server operation and the
  render-fd and `Multi` mapping branches remain fixture-tested. Windows
  two-server evidence is recorded above.
- Strata backend: only build `0.1.40` is live-verified; the newer `/slots` shape with `n_prompt_tokens` is captured, not live-re-verified.
