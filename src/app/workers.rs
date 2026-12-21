//! Background workers: the fast system/GPU sampling loop and the LLM poll loop.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use super::process::process_refresh_kind;
use sysinfo::{ProcessesToUpdate, System};

#[cfg(not(windows))]
use crate::cpu::detect_cpu_topology;
use crate::cpu::CpuTopology;
use crate::cpu_sensors::CpuSensors;
use crate::discovery::discover_gpus;
use crate::domain::LocalServerIdentity;
use crate::domain::{
    FastSnapshot, GpuMapping, GpuSelector, ProcessStats, SystemStats, MAX_REFRESH_MS,
    MIN_LLM_POLL_MS, MIN_REFRESH_MS,
};
use crate::drm::DrmSamplerState;
use crate::gpu::{new_gpu_provider, GpuFleet};
use crate::gpu_map::{nvml_compute_gpus, process_render_gpus, wsl_cuda_gpu};
use crate::llama::LlmStats;
use crate::providers::nvidia::{discover_mig_children, init_nvml, sample_process_vram};
use crate::system::RealSys;

use super::*;

use super::{try_send_snapshot, SnapshotSender};

/// Clears a server's in-flight flag even if the poll thread unwinds.
struct PollFlag(Arc<AtomicBool>);

impl Drop for PollFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn spawn_fast_worker(
    gpu_selector: Arc<RwLock<GpuSelector>>,
    process_refresh_ms: Arc<AtomicU64>,
    refresh_ms: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    tx: SnapshotSender<FastSnapshot>,
    drops: Arc<AtomicU64>,
    server_identity_rx: Receiver<(u64, Option<LocalServerIdentity>)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut current_selector = gpu_selector
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let static_gpus = discover_gpus(&RealSys);
        let mut gpu = new_gpu_provider(current_selector.clone(), &static_gpus);
        // Multi-GPU table: every GPU of the host (empty with fewer than two).
        let mut fleet = GpuFleet::discover(&static_gpus);
        // sysinfo 0.40: `System::new()` is fallible (e.g. /proc unreadable).
        // Retry every cycle until it succeeds; while unavailable, the system
        // and process cadences are skipped and their last values stay
        // published (GPU and LLM telemetry are unaffected).
        let mut system = System::new().ok();
        let mut system_stats = SystemStats::default();
        let mut last_system_refresh: Option<Instant> = None;
        let mut last_process_refresh: Option<Instant> = None;
        let mut process_cache = ProcessCache::default();
        // S8: baseline for DRM fdinfo engine-utilization deltas, keyed by
        // (process identity, BDF, engine). Pruned on the process cadence.
        let mut drm_state = DrmSamplerState::default();
        let mut process_stats = Arc::<[ProcessStats]>::default();
        let mut previous_cpu_times = read_cpu_times();
        let mut cpu_topology: Option<CpuTopology> = None;
        // S12: slow-changing CPU sensors (temperature, power) sampled on their
        // own cadence; cached values are reused on the fast system cycles.
        let mut last_sensor_refresh: Option<Instant> = None;
        let mut cpu_temperature_c: Option<f64> = None;
        let mut cpu_power_w: Option<f64> = None;
        // S11: one-shot sensor discovery (cpufreq policies, CPU hwmon, RAPL
        // package zone); samples only re-read the dynamic counters.
        let mut cpu_sensors = CpuSensors::default();
        cpu_sensors.discover(&RealSys);
        // Windows has no cpufreq or /proc/cpuinfo; the live clock comes from
        // the PDH processor-performance counters instead.
        #[cfg(windows)]
        let mut windows_frequency = crate::windows_host::CpuFrequencyCounter::open();

        // S16: server→GPU mapping state. Static topology and NVML are cached
        // once; the mapping itself is recomputed on the process-refresh cadence.
        let mut server_identity: Option<LocalServerIdentity> = None;
        // Mapping generation the current `server_identity` was published with;
        // stamped into every snapshot so the app can drop stale mappings.
        let mut server_generation: u64 = 0;
        let nvml_handle = init_nvml().ok();
        // MIG topology is static: captured once at startup and never re-probed
        // on the process-refresh cadence (no static NVML polling in the loop).
        let mig_children = nvml_handle
            .as_ref()
            .map(discover_mig_children)
            .unwrap_or_default();
        let mut gpu_map: GpuMapping = GpuMapping::None;
        while !stop.load(Ordering::Relaxed) {
            let cycle_started = Instant::now();
            let requested_selector = gpu_selector
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if requested_selector != current_selector {
                current_selector = requested_selector;
                gpu = new_gpu_provider(current_selector.clone(), &static_gpus);
            }
            // Drain any server-identity updates (initial + resync/settings).
            while let Ok((generation, identity)) = server_identity_rx.try_recv() {
                server_generation = generation;
                server_identity = identity;
                gpu_map = GpuMapping::None;
            }
            let process_interval =
                Duration::from_millis(process_refresh_ms.load(Ordering::Relaxed).clamp(
                    config::MIN_PROCESS_REFRESH_MS,
                    config::MAX_PROCESS_REFRESH_MS,
                ));

            if system.is_none() {
                system = System::new().ok();
            }

            if let Some(system) = &mut system {
                if last_process_refresh
                    .map(|at| at.elapsed() >= process_interval)
                    .unwrap_or(true)
                {
                    system.refresh_processes_specifics(
                        ProcessesToUpdate::All,
                        true,
                        process_refresh_kind(),
                    );
                    let mut processes =
                        collect_process_stats(system, &mut process_cache, &mut drm_state);
                    if let Some(nvml) = nvml_handle.as_ref() {
                        sample_process_vram(nvml, &mut processes);
                    }
                    process_stats = processes.into();
                    last_process_refresh = Some(Instant::now());

                    // S16: recompute the server→GPU mapping on the process cadence.
                    // The mapping is only trusted while the PID still carries the
                    // start time read at discovery, so a reused PID is invalidated
                    // immediately — before the next server resync.
                    if let Some(expected) = server_identity {
                        let current_start =
                            crate::discovery_llm::read_process_start_time(&RealSys, expected.pid);
                        let render = process_render_gpus(&RealSys, expected.pid, &static_gpus);
                        let nvml =
                            nvml_compute_gpus(nvml_handle.as_ref(), expected.pid, &mig_children);
                        // WSL2 reports no NVML compute processes; only then
                        // look for the paravirtualized CUDA evidence.
                        let wsl = (render.is_empty() && nvml.is_empty())
                            .then(|| wsl_cuda_gpu(&RealSys, nvml_handle.as_ref(), expected.pid))
                            .flatten();
                        gpu_map = map_server_identity(
                            expected,
                            current_start,
                            render,
                            nvml,
                            wsl,
                            &static_gpus,
                        );
                    } else {
                        // No local server process (configured/remote endpoint) →
                        // there is no process to attribute; keep the mapping empty.
                        gpu_map = GpuMapping::None;
                    }
                }
            }

            // S12: slow-changing CPU thermal/power on their own cadence. The
            // RAPL power sample blocks ~50 ms for its two-read window, so it
            // must not run on the 250 ms system cadence.
            if last_sensor_refresh
                .map(|at| at.elapsed() >= SLOW_SENSOR_REFRESH_INTERVAL)
                .unwrap_or(true)
            {
                // PDH may be unavailable at startup (early autostart, counter
                // rebuild): retry on this slow cadence instead of giving up.
                #[cfg(windows)]
                if windows_frequency.is_none() {
                    windows_frequency = crate::windows_host::CpuFrequencyCounter::open();
                }
                cpu_temperature_c = cpu_sensors.sample_temperature_c(&RealSys);
                cpu_power_w = cpu_sensors.sample_power_w(&RealSys);
                last_sensor_refresh = Some(Instant::now());
            }

            if let Some(system) = &mut system {
                if last_system_refresh
                    .map(|at| at.elapsed() >= SYSTEM_REFRESH_INTERVAL)
                    .unwrap_or(true)
                {
                    system.refresh_cpu_usage();
                    system.refresh_memory();

                    let current_cpu_times = read_cpu_times();
                    let io_wait_pct = previous_cpu_times
                        .zip(current_cpu_times)
                        .and_then(|(previous, current)| io_wait_percent(previous, current));
                    if current_cpu_times.is_some() {
                        previous_cpu_times = current_cpu_times;
                    }

                    // Unknown when /proc/loadavg is unreadable: kept as `None`
                    // and rendered `—`, never silently turned into a fake zero.
                    let load_average = read_load_average();
                    let per_cpu_pairs = system
                        .cpus()
                        .iter()
                        .map(|cpu| (cpu.name(), cpu.usage()))
                        .collect::<Vec<_>>();
                    let per_cpu_usage = per_cpu_usage_by_id(&per_cpu_pairs);
                    #[cfg(windows)]
                    let native_frequency = windows_frequency
                        .as_mut()
                        .and_then(|counter| counter.sample_mhz());
                    #[cfg(not(windows))]
                    let native_frequency = None;
                    // S11: cpufreq first, /proc/cpuinfo as fallback (cheap,
                    // so it stays on the fast system cadence).
                    let cpu_frequency_mhz = native_frequency.or_else(|| {
                        cpu_sensors
                            .sample_frequency_mhz(&RealSys)
                            .or_else(|| read_cpu_frequency_mhz(&RealSys))
                    });
                    let topology = cpu_topology
                        .get_or_insert_with(|| {
                            #[cfg(windows)]
                            return crate::cpu::windows_cpu_topology(system);
                            #[cfg(not(windows))]
                            detect_cpu_topology(per_cpu_usage.len())
                        })
                        .clone();
                    system_stats = SystemStats {
                        cpu_usage: system.global_cpu_usage() as f64,
                        per_cpu_usage,
                        cpu_topology: topology,
                        cpu_frequency_mhz,
                        // S12: reused from the slower sensor cadence.
                        cpu_temperature_c,
                        cpu_power_w,
                        io_wait_pct,
                        load_one: load_average.map(|(one, _, _)| one),
                        load_five: load_average.map(|(_, five, _)| five),
                        load_fifteen: load_average.map(|(_, _, fifteen)| fifteen),
                        memory_used_bytes: system.used_memory(),
                        memory_total_bytes: system.total_memory(),
                        swap_used_bytes: system.used_swap(),
                        swap_total_bytes: system.total_swap(),
                        processes: process_stats.clone(),
                    };
                    last_system_refresh = Some(Instant::now());
                }
            }

            let gpu_stats = gpu.sample();
            let gpus = fleet.sample(&gpu_stats);
            let snapshot = FastSnapshot {
                gpu: gpu_stats,
                system: system_stats.clone(),
                gpu_map: gpu_map.clone(),
                mapping_generation: server_generation,
                gpus,
            };

            if !try_send_snapshot(&tx, snapshot, &drops) {
                break;
            }

            sleep_until_next_cycle(cycle_started, &refresh_ms, MIN_REFRESH_MS, &stop);
        }
    })
}

/// The human-readable text of a caught panic payload. String panics carry
/// their message; any other payload falls back to a generic marker.
fn panic_payload_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic payload".to_string())
}

/// Runs one LLM poll body, converting a panic inside it into an error
/// sample for the coordinator instead of a silent poll-thread death. A
/// panic in a per-server poll thread must reach the app as a
/// `connected = false` error sample (reported like any other poll
/// failure); the `PollFlag` still clears the in-flight flag on unwind, so
/// the next cycle re-polls.
pub(super) fn poll_with_panic_report(poll: impl FnOnce() -> LlmStats) -> LlmStats {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(poll)).unwrap_or_else(|payload| {
        LlmStats {
            connected: false,
            error: format!(
                "llm poll task panicked: {}",
                panic_payload_message(&payload)
            ),
            ..Default::default()
        }
    })
}

pub(super) fn spawn_llm_worker(
    initial_servers: Vec<ServerSpec>,
    refresh_ms: Arc<AtomicU64>,
    offline_grace_ms: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    tx: SnapshotSender<LlmSample>,
    drops: Arc<AtomicU64>,
    server_rx: Receiver<LlmCommand>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        // Session generation of the current server set; every published sample
        // is tagged with it so a result from a set the app already replaced can
        // be rejected. Each server additionally carries its own key, so samples
        // never cross server boundaries.
        let mut generation: u64 = 0;
        let mut servers: Vec<LlmPollSlot> =
            initial_servers.into_iter().map(LlmPollSlot::new).collect();
        let (sample_tx, sample_rx) = mpsc::channel::<LlmSample>();

        while !stop.load(Ordering::Relaxed) {
            let cycle_started = Instant::now();
            while let Ok(command) = server_rx.try_recv() {
                match command {
                    LlmCommand::SetServers {
                        generation: next_generation,
                        servers: list,
                    } => {
                        generation = next_generation;
                        servers = rebuild_poll_slots(servers, list);
                    }
                }
            }

            let offline_grace = Duration::from_millis(
                offline_grace_ms
                    .load(Ordering::Relaxed)
                    .min(config::MAX_OFFLINE_GRACE_MS),
            );
            // One poll per server at a time. A slow or hanging server keeps
            // its own in-flight slot and is simply skipped next cycle; other
            // servers continue on their own cadence.
            for slot in &servers {
                if slot
                    .in_flight
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                let monitor = Arc::clone(&slot.monitor);
                let in_flight = Arc::clone(&slot.in_flight);
                let sample_tx = sample_tx.clone();
                let generation = generation;
                let flag_on_failure = Arc::clone(&slot.in_flight);
                let spawned = thread::Builder::new()
                    .name("orsiktop-llm-poll".to_string())
                    .spawn(move || {
                        let _flag = PollFlag(in_flight);
                        let mut server = monitor
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let key = server.key.clone();
                        let stats = poll_with_panic_report(|| {
                            let raw_stats = match server.monitor.as_mut() {
                                Some(monitor) => monitor.sample(),
                                None => LlmStats {
                                    error: server.init_error.clone(),
                                    ..Default::default()
                                },
                            };
                            stabilize_llm_sample(
                                raw_stats,
                                &mut server.last_good,
                                Instant::now(),
                                offline_grace,
                            )
                        });
                        let _ = sample_tx.send(LlmSample {
                            server: key,
                            generation,
                            sampled_at: Instant::now(),
                            stats,
                        });
                    });
                // A failed spawn (OS out of threads/memory) must not take the
                // coordinating worker down; the server is retried next cycle.
                release_on_spawn_failure(&flag_on_failure, spawned);
            }

            let mut disconnected = false;
            while let Ok(sample) = sample_rx.try_recv() {
                if !try_send_snapshot(&tx, sample, &drops) {
                    disconnected = true;
                    break;
                }
            }
            if disconnected {
                return;
            }

            sleep_until_next_cycle(cycle_started, &refresh_ms, MIN_LLM_POLL_MS, &stop);
        }

        // Do not let detached poll threads outlive the worker: bounded by the
        // request timeout plus margin. A truly wedged request is left for
        // process exit, as before.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline
            && servers
                .iter()
                .any(|slot| slot.in_flight.load(Ordering::Acquire))
        {
            thread::sleep(Duration::from_millis(25));
        }
    })
}

/// Clears a poll slot's in-flight flag when its poll thread could not be
/// started, so the slot is not stuck "busy" forever. Returns whether the
/// thread was started.
pub(super) fn release_on_spawn_failure(
    in_flight: &AtomicBool,
    spawned: std::io::Result<thread::JoinHandle<()>>,
) -> bool {
    match spawned {
        Ok(_) => true,
        Err(_) => {
            in_flight.store(false, Ordering::Release);
            false
        }
    }
}

/// Sleeps until the next cycle boundary, clamping the live refresh value to
/// `[min_ms, MAX_REFRESH_MS]`. Callers pass their own floor: `MIN_REFRESH_MS`
/// for the fast worker and `MIN_LLM_POLL_MS` for the LLM worker, so a fast UI
/// refresh cannot drive the /metrics HTTP poll faster than 250 ms.
pub(super) fn next_cycle_target(refresh_ms: &AtomicU64, min_ms: u64) -> Duration {
    Duration::from_millis(
        refresh_ms
            .load(Ordering::Relaxed)
            .clamp(min_ms, MAX_REFRESH_MS),
    )
}

fn sleep_until_next_cycle(
    started: Instant,
    refresh_ms: &AtomicU64,
    min_ms: u64,
    stop: &AtomicBool,
) {
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let target = next_cycle_target(refresh_ms, min_ms);
        let elapsed = started.elapsed();
        if elapsed >= target {
            break;
        }

        thread::sleep((target - elapsed).min(Duration::from_millis(25)));
    }
}
