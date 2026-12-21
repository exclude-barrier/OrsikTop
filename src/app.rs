use std::{
    collections::BTreeMap,
    io::Stdout,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, RwLock,
    },
    time::{Duration, Instant},
};

use crossterm::event::{self, Event};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::{
    config,
    domain::{
        DashboardSnapshot, FastSnapshot, LocalServerIdentity, MAX_MONITORED_SERVERS,
        MAX_REFRESH_MS, MIN_REFRESH_MS, REFRESH_STEP_MS,
    },
    llama::LlmStats,
    ui::{self, UiState},
};

// The monitored-server spec is a domain type (the UI and diagnostics consume
// the same description); the app owns only the reconciliation of the set.
// Re-exported so the app's own code and its test modules keep one import path.
pub(crate) use crate::domain::ServerSpec;

#[cfg(test)]
use crate::domain::{GpuMapping, ProcessStats, SystemStats, MIN_LLM_POLL_MS};
#[cfg(test)]
use crate::drm::DrmSamplerState;
#[cfg(test)]
use crate::system::RealSys;

mod channels;
mod loop_events;
mod process;
mod remote_gpu_worker;
mod server;
mod workers;

pub(crate) use channels::snapshot_channel;
use channels::{drain_try_recv, join_bounded, try_send_snapshot};
pub(crate) use channels::{SnapshotReceiver, SnapshotSender};
use loop_events::{apply_server_selection, handle_key_event, handle_mouse_event, pump_snapshots};
pub(crate) use remote_gpu_worker::probe_source as probe_remote_gpu_source;
#[cfg(test)]
use workers::next_cycle_target;
#[cfg(test)]
use workers::poll_with_panic_report;
use workers::{spawn_fast_worker, spawn_llm_worker};

pub(crate) use server::{
    auto_failover_target, build_server_summaries, map_server_identity, publish_selected_mapping,
    rebuild_poll_slots, selected_identity_of, stabilize_llm_sample, sync_server_set,
    update_resolved_server, LlmCommand, LlmPollSlot,
};
#[cfg(test)]
pub(crate) use server::{changed_identity_keys, reconcile_server, ServerChange};

pub(crate) use process::{
    collect_process_stats, io_wait_percent, per_cpu_usage_by_id, read_cpu_frequency_mhz,
    read_cpu_times, read_load_average, ProcessCache,
};
#[cfg(test)]
pub(crate) use process::{parse_cpu_times, read_process_thread_count, refresh_process_metadata};

const SYSTEM_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
/// S12: CPU temperature and power are slow-changing; they are sampled on this
/// slower cadence (not the 250 ms system cadence) and reused in between.
/// Power additionally blocks ~50 ms for the RAPL two-read window. Frequency
/// stays on the fast cadence — it is cheap and changes quickly.
const SLOW_SENSOR_REFRESH_INTERVAL: Duration = Duration::from_millis(1_000);
/// How often auto-discovery re-resolves the local server's endpoint/PID while
/// the TUI runs (only in auto-discovery mode). A llama.cpp restart or exit is
/// reflected within at most this interval; the endpoint/PID are resolved with
/// a single `/proc` scan, never per UI frame. Manual endpoints are static, so
/// no scan happens for them.
const SERVER_RESYNC_INTERVAL: Duration = Duration::from_secs(5);

/// Maximum time the render loop may go without repainting when nothing changed.
///
/// The loop used to repaint in every iteration, and an idle iteration was
/// bounded by `event::poll(50 ms)` — about 20 full redraws per second with no
/// new data. A repaint now happens only when the visible state changed or when
/// this tick elapses. The tick is kept because parts of the view are
/// wall-clock-relative ("{age} ago", uptime) and the transient CONNECTED flash
/// must be able to expire; 250 ms bounds that staleness while an idle dashboard
/// drops to ~4 repaints/s.
const IDLE_REDRAW_INTERVAL: Duration = Duration::from_millis(250);

/// Upper bound on how long `event::poll` may block before the loop re-checks
/// its channels. This preserves the original ~50 ms data-drain latency, so a
/// configured 100 ms refresh still reaches the screen promptly; only the
/// repaint itself is paced, not the collection cadence.
const MAX_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Paces repaints for the render loop.
///
/// A repaint is requested (`mark_dirty`) whenever an applied snapshot/sample or
/// an input event can change what is on screen; `should_paint` also fires once
/// per `interval` so time-relative text keeps advancing while idle. Keeping the
/// decision in one place is what makes the idle redraw rate measurable without
/// a terminal.
struct RedrawScheduler {
    dirty: bool,
    next_tick: Instant,
    interval: Duration,
}

impl RedrawScheduler {
    fn new(now: Instant, interval: Duration) -> Self {
        Self {
            dirty: true,
            next_tick: now,
            interval,
        }
    }

    /// Request a repaint at the next opportunity (state or input changed).
    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Whether the view must be painted at `now`. Advances the idle tick on
    /// every paint so a stationary dashboard repaints at a bounded rate.
    fn should_paint(&mut self, now: Instant) -> bool {
        if self.dirty || now >= self.next_tick {
            self.dirty = false;
            self.next_tick = now + self.interval;
            true
        } else {
            false
        }
    }

    /// How long `event::poll` may block. A dirty view returns zero so the
    /// repaint is not delayed; a clean view waits for the next idle tick but
    /// never longer than `MAX_POLL_INTERVAL`, so newly arrived samples are
    /// still drained promptly. Input wakes the poll immediately either way.
    fn poll_timeout(&self, now: Instant) -> Duration {
        if self.dirty {
            Duration::ZERO
        } else {
            self.next_tick
                .saturating_duration_since(now)
                .min(MAX_POLL_INTERVAL)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    server: &str,
    // Stable identity (PID + start time) of the discovered server process
    // (S16), when present.
    server_identity: Option<LocalServerIdentity>,
    initial_settings: config::AppConfig,
    // True when `server` was resolved via local auto-discovery.
    server_auto: bool,
    // Full set of servers to monitor, in display order (configured + locally
    // discovered), already de-duplicated, plus any configured endpoints that
    // exceed the monitoring cap.
    servers: crate::ServerList,
    // Stable key of the server selected at startup.
    default_selected: String,
    // Remote GPU sources for this run (saved plus `--gpu-source`), already
    // validated by `main`.
    gpu_sources: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    // Endpoint, local server identity and origin are tracked together but
    // compared independently: a stable URL can still get a new identity, and
    // the origin can flip while the URL stays the same (see `reconcile_server`).
    let mut resolved = crate::ResolvedServer {
        endpoint: server.to_string(),
        identity: server_identity,
        auto: server_auto,
    };
    let mut settings = initial_settings.sanitized();
    let mut refresh_ms = settings.refresh_ms.clamp(MIN_REFRESH_MS, MAX_REFRESH_MS);
    settings.refresh_ms = refresh_ms;
    let refresh_shared = Arc::new(AtomicU64::new(refresh_ms));
    let process_refresh_shared = Arc::new(AtomicU64::new(settings.process_refresh_ms));
    let offline_grace_shared = Arc::new(AtomicU64::new(settings.offline_grace_ms));
    let gpu_selector_shared = Arc::new(RwLock::new(settings.gpu_selector.clone()));
    let stop = Arc::new(AtomicBool::new(false));
    let (fast_tx, fast_rx) = snapshot_channel::<FastSnapshot>(2);
    // One sample per server per cycle must fit without being dropped, so the
    // bound matches the server cap rather than the single-server size.
    let (llm_tx, llm_rx) = snapshot_channel::<LlmSample>(MAX_MONITORED_SERVERS);
    let fast_drops = Arc::new(AtomicU64::new(0));
    let llm_drops = Arc::new(AtomicU64::new(0));
    // Server-set changes are carried with a monotonically increasing
    // generation so a result produced for a previous set can be rejected
    // instead of being shown under the new one (see `sync_server_set`).
    let (server_tx, server_rx) = mpsc::channel::<LlmCommand>();
    let (server_identity_tx, server_identity_rx) =
        mpsc::channel::<(u64, Option<LocalServerIdentity>)>();
    let mut llm_generation: u64 = 0;
    let mut mapping_generation: u64 = 0;

    // Remote GPU sources: GPU telemetry of other inference hosts. Invalid
    // entries were rejected before the TUI started (`main`).
    let remote_sources: Vec<crate::remote_gpu::RemoteGpuSource> = gpu_sources
        .iter()
        .filter_map(|raw| crate::remote_gpu::parse_source(raw).ok())
        .collect();
    let mut remote_hosts: Vec<crate::remote_gpu::RemoteGpuHost> = remote_sources
        .iter()
        .map(crate::remote_gpu::RemoteGpuHost::new)
        .collect();
    let (remote_tx, remote_rx) =
        snapshot_channel::<(Instant, crate::remote_gpu::RemoteGpuUpdate)>(64);

    // Multi-server registry: the full endpoint set to monitor, keyed by stable
    // identity, in a deterministic display order. `resolved` describes the
    // primary endpoint. The dashboard follows the selected server.
    let mut server_list = servers.monitored;
    // Endpoints past the cap: shown as "limit reached", never polled.
    let mut overflow: Vec<ServerSpec> = servers.overflow;
    let mut order: Vec<String> = server_list.iter().map(|spec| spec.key.clone()).collect();
    let mut endpoints: BTreeMap<String, String> = server_list
        .iter()
        .map(|spec| (spec.key.clone(), spec.endpoint.clone()))
        .collect();
    let mut registry: BTreeMap<String, LlmStats> = BTreeMap::new();
    let mut selected = if endpoints.contains_key(&default_selected) {
        default_selected
    } else {
        order.first().cloned().unwrap_or_default()
    };
    // Attribute the initially selected server from its verified process
    // identity. A remote/configured server has no identity => Unknown.
    publish_selected_mapping(
        selected_identity_of(&server_list, &selected),
        &mut mapping_generation,
        &server_identity_tx,
    );

    let fast_worker = spawn_fast_worker(
        Arc::clone(&gpu_selector_shared),
        Arc::clone(&process_refresh_shared),
        Arc::clone(&refresh_shared),
        Arc::clone(&stop),
        fast_tx,
        Arc::clone(&fast_drops),
        server_identity_rx,
    );
    let llm_worker = spawn_llm_worker(
        server_list.clone(),
        Arc::clone(&refresh_shared),
        Arc::clone(&offline_grace_shared),
        Arc::clone(&stop),
        llm_tx,
        Arc::clone(&llm_drops),
        server_rx,
    );

    let remote_workers = remote_gpu_worker::spawn_remote_gpu_workers(
        &remote_sources,
        Arc::clone(&refresh_shared),
        Arc::clone(&stop),
        remote_tx,
    );

    let mut snapshot = DashboardSnapshot::default();
    let mut ui_state = UiState::default();
    let mut last_server_resync = Instant::now();
    let mut scheduler = RedrawScheduler::new(Instant::now(), IDLE_REDRAW_INTERVAL);

    // Capture terminal/worker errors so no early `?` can skip shutdown.
    let loop_result = (|| -> Result<(), Box<dyn std::error::Error>> {
        loop {
            pump_snapshots(
                &fast_rx,
                &llm_rx,
                llm_generation,
                mapping_generation,
                &order,
                &endpoints,
                &mut registry,
                &selected,
                &fast_drops,
                &llm_drops,
                &mut snapshot,
                &mut ui_state,
                &mut scheduler,
            )?;
            if pump_remote_gpus(&remote_rx, &mut remote_hosts, &mut ui_state, refresh_ms) {
                scheduler.mark_dirty();
            }

            // A pinned server that came back online is no longer a deliberate
            // offline pick; a later outage may fail over again.
            // A pin for a server that is no longer selected (a server-set
            // change moved the selection) is stale as well.
            if ui_state.offline_server_pin().is_some_and(|pin| {
                pin != selected
                    || registry
                        .get(pin)
                        .is_some_and(|stats| stats.connected && !stats.reconnecting)
            }) {
                ui_state.set_offline_server_pin(None);
            }
            // Auto failover: an offline selected server gives way to the first
            // online one, so a dead default does not leave the dashboard empty.
            if let Some(key) =
                auto_failover_target(&order, &registry, &selected, ui_state.offline_server_pin())
            {
                apply_server_selection(
                    &key,
                    &mut selected,
                    &registry,
                    &server_list,
                    &mut mapping_generation,
                    &server_identity_tx,
                    &mut snapshot,
                    &mut ui_state,
                );
                snapshot.servers = build_server_summaries(
                    &order,
                    &endpoints,
                    &registry,
                    &ui_state,
                    Instant::now(),
                );
                scheduler.mark_dirty();
            }

            // S16: an auto-discovered server is dynamic — it can restart on the
            // same port (new PID) or exit entirely during a run. Re-resolve on a
            // bounded cadence so the local GPU mapping and the auto label cannot
            // stay pinned to a stale PID. Manual/remote endpoints are static, so
            // this is skipped for them. The UI thread never scans `/proc` per
            // frame; the worst-case staleness is `SERVER_RESYNC_INTERVAL`.
            if settings.auto_discovery && last_server_resync.elapsed() >= SERVER_RESYNC_INTERVAL {
                let next = crate::resolve_monitor_target(&settings);
                update_resolved_server(&mut resolved, next);
                sync_server_set(
                    &settings,
                    &mut server_list,
                    &mut overflow,
                    &mut order,
                    &mut endpoints,
                    &mut registry,
                    &mut selected,
                    &mut llm_generation,
                    &mut mapping_generation,
                    &server_tx,
                    &server_identity_tx,
                    &mut snapshot,
                    &mut ui_state,
                );
                last_server_resync = Instant::now();
                // A resync can add/remove/replace a monitored server.
                scheduler.mark_dirty();
            }

            if scheduler.should_paint(Instant::now()) {
                let endpoint = endpoints.get(&selected).unwrap_or(&resolved.endpoint);
                // The GPU box behind every server, and the remote GPUs of the
                // selected server's host for the REMOTE GPUs table.
                ui_state
                    .set_remote_gpu(crate::remote_gpu::host_for(endpoint, &remote_hosts).cloned());
                let local_gpus = ui_state.local_gpu_rows(&snapshot.gpu);
                crate::remote_gpu::annotate_servers(
                    &mut snapshot.servers,
                    &remote_hosts,
                    &local_gpus,
                );
                let auto = if endpoint == &resolved.endpoint {
                    resolved.auto
                } else {
                    selected_identity_of(&server_list, &selected).is_some()
                };
                terminal.draw(|frame| {
                    ui::draw(
                        frame,
                        &snapshot.system,
                        &snapshot.llm,
                        &snapshot.gpu,
                        &snapshot.gpu_map,
                        &snapshot.servers,
                        &snapshot.selected_server,
                        &overflow,
                        &mut ui_state,
                        endpoint,
                        refresh_ms,
                        auto,
                    )
                })?;
            }

            if event::poll(scheduler.poll_timeout(Instant::now()))? {
                // Any input/resize can change the rendered view; let the next
                // iteration repaint promptly instead of waiting for the idle tick.
                scheduler.mark_dirty();
                match event::read()? {
                    Event::Key(key) => {
                        if handle_key_event(
                            key,
                            &mut ui_state,
                            &mut settings,
                            &mut refresh_ms,
                            &refresh_shared,
                            &process_refresh_shared,
                            &offline_grace_shared,
                            &gpu_selector_shared,
                            &mut resolved,
                            &mut server_list,
                            &mut overflow,
                            &mut order,
                            &mut endpoints,
                            &mut registry,
                            &mut selected,
                            &mut llm_generation,
                            &mut mapping_generation,
                            &server_tx,
                            &server_identity_tx,
                            &mut snapshot,
                            &mut last_server_resync,
                        ) {
                            break;
                        }
                    }
                    Event::Mouse(mouse)
                        if !ui_state.is_help_open()
                            && !ui_state.is_settings_open()
                            && !ui_state.is_process_search_open()
                            && !ui_state.is_server_selector_open()
                            && handle_mouse_event(
                                mouse,
                                &mut ui_state,
                                &mut refresh_ms,
                                &refresh_shared,
                                &mut settings,
                                &gpu_selector_shared,
                            )? =>
                    {
                        continue;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();

    finish_workers(loop_result, &stop, llm_worker, fast_worker, remote_workers)
}

fn finish_workers(
    loop_result: Result<(), Box<dyn std::error::Error>>,
    stop: &AtomicBool,
    llm_worker: std::thread::JoinHandle<()>,
    fast_worker: std::thread::JoinHandle<()>,
    remote_workers: Vec<std::thread::JoinHandle<()>>,
) -> Result<(), Box<dyn std::error::Error>> {
    stop.store(true, Ordering::Relaxed);
    // S13: owned, clean shutdown — wait for the workers to observe `stop` and
    // exit before returning. Each `sleep_until_next_cycle` polls `stop` at 25 ms
    // granularity, so a healthy worker exits within a couple of cycles. The
    // join is bounded so a worker wedged in a slow vendor/filesystem call can
    // never hold the process open indefinitely (the OS reclaims it on exit).
    let llm_join = join_bounded(llm_worker, "LLM monitoring", Duration::from_secs(5));
    let fast_join = join_bounded(fast_worker, "fast monitoring", Duration::from_secs(5));
    // SSH observes stop quickly; an in-progress HTTP request may need its
    // full three-second timeout. Retain the first failure but join every worker.
    let mut remote_join = Ok(());
    for worker in remote_workers {
        let result = join_bounded(worker, "remote GPU", Duration::from_secs(4));
        remote_join = remote_join.and(result);
    }
    // Preserve the original loop error after all cleanup has been attempted.
    loop_result?;
    llm_join.and(fast_join).and(remote_join)?;
    Ok(())
}

fn change_refresh(refresh_ms: &mut u64, increase: bool, shared: &AtomicU64) {
    *refresh_ms = if increase {
        refresh_ms
            .saturating_add(REFRESH_STEP_MS)
            .min(MAX_REFRESH_MS)
    } else {
        refresh_ms
            .saturating_sub(REFRESH_STEP_MS)
            .max(MIN_REFRESH_MS)
    };
    shared.store(*refresh_ms, Ordering::Relaxed);
}

/// Apply pending remote GPU updates and expire silent sources. Returns true
/// when anything visible changed.
fn pump_remote_gpus(
    rx: &SnapshotReceiver<(Instant, crate::remote_gpu::RemoteGpuUpdate)>,
    hosts: &mut [crate::remote_gpu::RemoteGpuHost],
    ui_state: &mut UiState,
    refresh_ms: u64,
) -> bool {
    let now = Instant::now();
    let mut changed = false;
    let max_age_ms = refresh_ms.saturating_mul(5).max(5_000);
    for _ in 0..64 {
        let Ok((received, update)) = rx.try_recv() else {
            break;
        };
        if now.saturating_duration_since(received).as_millis() > u128::from(max_age_ms) {
            continue;
        }
        if let Some(host) = hosts.iter_mut().find(|host| host.key == update.key) {
            ui_state.expire_remote_gpu(host, received, max_age_ms);
            host.apply(update, received);
            ui_state.push_remote_gpu_sample(host, received);
            changed = true;
        }
    }
    // Several missed intervals, but never less than 5 s, before a held
    // reading is dropped as stale.
    for host in hosts.iter_mut() {
        changed |= ui_state.expire_remote_gpu(host, now, max_age_ms);
    }
    changed
}

/// One LLM sample tagged with the session generation it was produced for.
///
/// A sample is sampled synchronously by the LLM worker, so an endpoint change
/// can land while a request for the previous server is still in flight. The
/// tag lets the app reject that late sample instead of showing it under the
/// new endpoint. Generations increase monotonically, so A→B→A is handled too
/// (the second A session has a different generation than the first).
struct LlmSample {
    /// Stable identity key of the server this sample was produced for.
    server: String,
    generation: u64,
    /// When the worker completed the observation, before queueing.
    sampled_at: Instant,
    stats: LlmStats,
}

/// True when an LLM sample belongs to the currently selected LLM generation.
fn accepts_llm_sample(current_generation: u64, sample: &LlmSample) -> bool {
    sample.generation == current_generation
}

/// Apply a fast snapshot.
///
/// `gpu`/`system` are always applied — they do not belong to the server
/// session. The server→GPU mapping is applied only when the snapshot was
/// computed for the current mapping generation, so a snapshot carrying the
/// previous server's mapping cannot overwrite the new state.
fn apply_fast_snapshot(
    snapshot: &mut DashboardSnapshot,
    ui_state: &mut UiState,
    current_mapping_generation: u64,
    next: FastSnapshot,
) {
    ui_state.clamp_process_selection(&next.system.processes);
    ui_state.push_sample(&next.gpu, &next.system);
    ui_state.push_fleet(&next.gpus);
    snapshot.gpu = next.gpu;
    snapshot.system = next.system;
    if next.mapping_generation == current_mapping_generation {
        snapshot.gpu_map = next.gpu_map;
    }
}

#[cfg(test)]
mod tests;
