//! GPU telemetry of remote inference hosts.
//!
//! OrsikTop's own GPU panels describe the machine it runs on. A server on
//! another box would otherwise show only its LLM activity. A *remote GPU
//! source* fills that gap without installing anything that keeps running on
//! the remote host:
//!
//! - `ssh://[user@]host[:port]` runs `nvidia-smi` on the host over the user's
//!   own SSH setup (key authentication, `BatchMode`). `nvidia-smi` streams one
//!   CSV line per GPU and interval and exits when the connection closes.
//! - `http(s)://host:port[/path]` reads an existing Prometheus GPU exporter:
//!   the NVIDIA DCGM exporter (`DCGM_FI_DEV_*`) or `nvidia_gpu_exporter`
//!   (`nvidia_smi_*`). A bare host URL reads `/metrics`.
//!
//! A source belongs to every monitored server on the same host (the URL host,
//! case-insensitive). An SSH alias that differs from the server's address
//! names the server host with `?host=<address>`.
//!
//! Everything here is pure: parsing, matching and aggregation. The worker
//! threads live in `app::remote_gpu_worker`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::domain::{DeviceId, GpuStats, HostGpuLoad, ServerSummary};
use crate::llama::prometheus::{metric_label, parse_prometheus};

/// Fields requested from `nvidia-smi --query-gpu`, in column order. `count`
/// comes first so a reader knows when one interval's batch is complete.
pub(crate) const NVIDIA_SMI_FIELDS: &str = "count,index,uuid,name,utilization.gpu,\
utilization.memory,memory.used,memory.total,temperature.gpu,power.draw,power.limit,\
pstate,clocks.gr,clocks.mem,fan.speed";

/// How a source is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SourceKind {
    /// `nvidia-smi` over SSH. `destination` is `user@host` or `host`.
    Ssh {
        destination: String,
        port: Option<u16>,
    },
    /// A Prometheus GPU exporter URL, fetched as given.
    Exporter { url: String },
}

/// One configured remote GPU source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteGpuSource {
    /// Stable identity: the configured string, trimmed.
    pub key: String,
    pub kind: SourceKind,
    /// Lower-case host the source is matched against server endpoints with.
    pub host: String,
    /// Secret-free display label (`ssh desktop`, `exporter host:9400`), without
    /// user names, paths or query values.
    pub label: String,
}

impl RemoteGpuSource {
    /// Short transport name for titles.
    pub(crate) fn via(&self) -> &'static str {
        match self.kind {
            SourceKind::Ssh { .. } => "ssh",
            SourceKind::Exporter { .. } => "exporter",
        }
    }
}

/// Parse one configured source. Errors are secret-free.
pub(crate) fn parse_source(raw: &str) -> Result<RemoteGpuSource, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("GPU source must not be empty".to_string());
    }
    let Ok(url) = reqwest::Url::parse(trimmed) else {
        return Err(format!(
            "not a valid GPU source: {}",
            crate::redact::safe_endpoint(trimmed)
        ));
    };
    let Some(url_host) = url.host_str().map(normalize_host).filter(|h| !h.is_empty()) else {
        return Err(format!(
            "GPU source needs a host: {}",
            crate::redact::safe_endpoint(trimmed)
        ));
    };
    match url.scheme() {
        "ssh" => {
            if url.password().is_some() {
                return Err("ssh GPU source must not contain a password; use SSH keys".to_string());
            }
            if !is_safe_ssh_word(&url_host) {
                return Err("ssh GPU source has an unsupported host name".to_string());
            }
            let user = url.username();
            if !user.is_empty() && !is_safe_ssh_word(user) {
                return Err("ssh GPU source has an unsupported user name".to_string());
            }
            let destination = if user.is_empty() {
                url_host.clone()
            } else {
                format!("{user}@{url_host}")
            };
            let host = url
                .query_pairs()
                .find(|(key, _)| key == "host")
                .map(|(_, value)| normalize_host(&value))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| url_host.clone());
            if !is_safe_ssh_word(&host) {
                return Err("ssh GPU source has an unsupported match host".to_string());
            }
            // The label never carries the user name: it is shown in the TUI
            // and printed by `diag`, which users paste into bug reports.
            let label = match url.port() {
                Some(port) => format!("ssh {url_host}:{port}"),
                None => format!("ssh {url_host}"),
            };
            Ok(RemoteGpuSource {
                key: trimmed.to_string(),
                kind: SourceKind::Ssh {
                    destination,
                    port: url.port(),
                },
                host,
                label,
            })
        }
        "http" | "https" => {
            let mut fetch = url.clone();
            if matches!(fetch.path(), "" | "/") {
                fetch.set_path("/metrics");
            }
            let label = match url.port_or_known_default() {
                Some(port) => format!("exporter {url_host}:{port}"),
                None => format!("exporter {url_host}"),
            };
            Ok(RemoteGpuSource {
                key: trimmed.to_string(),
                kind: SourceKind::Exporter {
                    url: fetch.to_string(),
                },
                host: url_host,
                label,
            })
        }
        _ => Err(format!(
            "GPU source must use ssh://, http:// or https://: {}",
            crate::redact::safe_endpoint(trimmed)
        )),
    }
}

/// Host or user names passed to `ssh` must not be readable as an option and
/// carry no shell metacharacters.
fn is_safe_ssh_word(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

/// Lower-case a host and strip IPv6 brackets.
fn normalize_host(host: &str) -> String {
    let host = host.trim();
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .to_ascii_lowercase()
}

/// The host of a server endpoint, normalized like a source host.
pub(crate) fn endpoint_host(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint.trim()).ok()?;
    url.host_str().map(normalize_host).filter(|h| !h.is_empty())
}

/// True when `host` is this machine (loopback, `localhost`, unspecified).
pub(crate) fn is_local_host(host: &str) -> bool {
    use std::str::FromStr as _;
    if host == "localhost" {
        return true;
    }
    std::net::IpAddr::from_str(host).is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// The `ssh` arguments for an `nvidia-smi` query: streamed every
/// `interval_ms`, or a single sample with `None`. Stdin is never forwarded
/// and no password prompt can appear.
pub(crate) fn ssh_args(
    destination: &str,
    port: Option<u16>,
    interval_ms: Option<u64>,
) -> Vec<String> {
    let mut args = vec![
        "-T".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=5".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=5".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=2".to_string(),
    ];
    if let Some(port) = port {
        args.push("-p".to_string());
        args.push(port.to_string());
    }
    args.push(destination.to_string());
    let mut command =
        format!("nvidia-smi --query-gpu={NVIDIA_SMI_FIELDS} --format=csv,noheader,nounits");
    if let Some(interval_ms) = interval_ms {
        command.push_str(&format!(" -lms {}", interval_ms.clamp(250, 10_000)));
    }
    args.push(command);
    args
}

// Keep a remote host bounded even with corrupt or malicious exporter output.
const MAX_REMOTE_GPUS: usize = 256;
const MAX_GPU_MEMORY_MIB: f64 = 16.0 * 1024.0 * 1024.0;

fn bounded(value: Option<f64>, max: f64) -> Option<f64> {
    value.filter(|value| value.is_finite() && (0.0..=max).contains(value))
}

fn safe_text(value: &str) -> String {
    crate::redact::sanitize_display_text(&crate::redact::redact_urls(value), 120)
}

/// Plausibility checks apply after units have been normalized. Outliers,
/// including positive exporter error sentinels, are unavailable, not zero.
fn validate_gpu(mut gpu: GpuStats) -> GpuStats {
    gpu.utilization = bounded(gpu.utilization, 100.0);
    gpu.memory_utilization = bounded(gpu.memory_utilization, 100.0);
    gpu.fan_percent = bounded(gpu.fan_percent, 100.0);
    gpu.temperature_c = bounded(gpu.temperature_c, 200.0);
    gpu.power_w = bounded(gpu.power_w, 10_000.0);
    gpu.power_limit_w = bounded(gpu.power_limit_w, 10_000.0).filter(|v| *v > 0.0);
    gpu.graphics_clock_mhz = bounded(gpu.graphics_clock_mhz, 100_000.0);
    gpu.memory_clock_mhz = bounded(gpu.memory_clock_mhz, 100_000.0);
    gpu.memory_used_mib = bounded(gpu.memory_used_mib, MAX_GPU_MEMORY_MIB);
    gpu.memory_total_mib = bounded(gpu.memory_total_mib, MAX_GPU_MEMORY_MIB).filter(|v| *v > 0.0);
    if gpu
        .memory_used_mib
        .zip(gpu.memory_total_mib)
        .is_some_and(|(used, total)| used > total)
    {
        gpu.memory_used_mib = None;
    }
    gpu.name = safe_text(&gpu.name);
    gpu.pstate = safe_text(&gpu.pstate);
    gpu
}

/// One `nvidia-smi` CSV line: the batch size (`count`) and the GPU.
pub(crate) fn parse_nvidia_smi_line(line: &str) -> Option<(usize, GpuStats)> {
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 15 {
        return None;
    }
    let count = cols[0]
        .parse::<usize>()
        .ok()
        .filter(|&c| (1..=MAX_REMOTE_GPUS).contains(&c))?;
    let index = cols[1].parse::<u32>().ok()?;
    let num = |col: &str| -> Option<f64> {
        col.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
    };
    let text = |col: &str| -> String {
        if col.is_empty() || col.contains("N/A") || col.contains("Not Supported") {
            String::new()
        } else {
            col.to_string()
        }
    };
    let uuid = Some(text(cols[2])).filter(|value| !value.is_empty());
    Some((
        count,
        validate_gpu(GpuStats {
            available: true,
            index,
            device: DeviceId::new(None, uuid),
            name: text(cols[3]),
            utilization: num(cols[4]),
            memory_utilization: num(cols[5]),
            memory_used_mib: num(cols[6]),
            memory_total_mib: num(cols[7]).filter(|value| *value > 0.0),
            temperature_c: num(cols[8]),
            power_w: num(cols[9]),
            power_limit_w: num(cols[10]).filter(|value| *value > 0.0),
            pstate: text(cols[11]),
            graphics_clock_mhz: num(cols[12]),
            memory_clock_mhz: num(cols[13]),
            fan_percent: num(cols[14]),
            ..GpuStats::default()
        }),
    ))
}

/// Groups streamed `nvidia-smi` lines into complete per-interval batches.
#[derive(Debug, Default)]
pub(crate) struct SmiBatcher {
    pending: Vec<GpuStats>,
    expected: usize,
}

impl SmiBatcher {
    /// Feed one line. Returns the full batch once every GPU of the interval
    /// has arrived. Unparseable lines (banners, errors) are ignored.
    pub(crate) fn push_line(&mut self, line: &str) -> Option<Vec<GpuStats>> {
        let (count, gpu) = parse_nvidia_smi_line(line)?;
        // A repeated or lower index starts a new interval: drop a partial one.
        if self.expected != count
            || self
                .pending
                .last()
                .is_some_and(|last| gpu.index <= last.index)
        {
            self.pending.clear();
        }
        self.expected = count;
        self.pending.push(gpu);
        if self.pending.len() >= count {
            let mut batch = std::mem::take(&mut self.pending);
            batch.sort_by_key(|gpu| gpu.index);
            Some(batch)
        } else {
            None
        }
    }
}

/// Parse a Prometheus GPU exporter response (DCGM exporter or
/// `nvidia_gpu_exporter`) into one row per GPU, ordered by index.
pub(crate) fn parse_exporter(body: &str) -> Vec<GpuStats> {
    #[derive(Default)]
    struct Row {
        gpu: GpuStats,
        has_index: bool,
        fb_free: Option<f64>,
        fb_reserved: Option<f64>,
        reserved_reported: bool,
        seen: bool,
    }
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    let mut observations = BTreeMap::new();
    for sample in parse_prometheus(body) {
        let name = sample.name.as_str();
        let is_dcgm = name.starts_with("DCGM_FI_DEV_");
        let is_smi = name.starts_with("nvidia_smi_");
        if !is_dcgm && !is_smi {
            continue;
        }
        let uuid = metric_label(&sample, "uuid")
            .filter(|value| !value.is_empty())
            .or_else(|| metric_label(&sample, "UUID").filter(|value| !value.is_empty()));
        let gpu_label = metric_label(&sample, "gpu").filter(|value| !value.is_empty());
        // MIG instances and per-process series are not whole-GPU rows.
        if metric_label(&sample, "GPU_I_ID").is_some_and(|v| !v.is_empty())
            || metric_label(&sample, "gpu_instance_id").is_some()
            || metric_label(&sample, "pid").is_some()
            || metric_label(&sample, "vgpu_uuid").is_some()
        {
            continue;
        }
        let Some(id) = uuid.clone().or_else(|| gpu_label.clone()) else {
            continue;
        };
        if !rows.contains_key(&id) && rows.len() >= MAX_REMOTE_GPUS {
            return Vec::new();
        }
        let row = rows.entry(id.clone()).or_default();
        if row.gpu.device.uuid.is_none() {
            if let Some(uuid) = uuid {
                row.gpu.device = DeviceId::new(None, Some(uuid));
            }
        }
        let index = if is_dcgm {
            gpu_label.clone()
        } else {
            metric_label(&sample, "index")
        };
        if let Some(index) = index.and_then(|value| value.parse::<u32>().ok()) {
            if row.has_index && row.gpu.index != index {
                return Vec::new();
            }
            row.gpu.index = index;
            row.has_index = true;
        }
        if row.gpu.name.is_empty() {
            if let Some(model) = metric_label(&sample, "modelName")
                .or_else(|| metric_label(&sample, "name").filter(|_| is_smi))
            {
                row.gpu.name = model;
            }
        }
        if row.gpu.device.pci_bdf.is_none() {
            if let Some(bdf) = metric_label(&sample, "pci_bus_id")
                .or_else(|| metric_label(&sample, "pci_bus_id_value"))
                .filter(|value| !value.is_empty())
            {
                let uuid = row.gpu.device.uuid.clone();
                row.gpu.device = DeviceId::new(Some(bdf), uuid);
            }
        }
        let value = sample.value;
        let ok = value.is_finite() && value >= 0.0;
        let gpu = &mut row.gpu;
        let mut used = true;
        match name {
            "DCGM_FI_DEV_GPU_UTIL" => gpu.utilization = ok.then_some(value),
            "DCGM_FI_DEV_MEM_COPY_UTIL" => gpu.memory_utilization = ok.then_some(value),
            "DCGM_FI_DEV_FB_USED" => gpu.memory_used_mib = bounded(Some(value), MAX_GPU_MEMORY_MIB),
            "DCGM_FI_DEV_FB_FREE" => row.fb_free = bounded(Some(value), MAX_GPU_MEMORY_MIB),
            "DCGM_FI_DEV_FB_RESERVED" => {
                row.reserved_reported = true;
                row.fb_reserved = bounded(Some(value), MAX_GPU_MEMORY_MIB);
            }
            "DCGM_FI_DEV_GPU_TEMP" => gpu.temperature_c = ok.then_some(value),
            "DCGM_FI_DEV_POWER_USAGE" => gpu.power_w = ok.then_some(value),
            "DCGM_FI_DEV_POWER_MGMT_LIMIT" | "DCGM_FI_DEV_ENFORCED_POWER_LIMIT" => {
                gpu.power_limit_w = ok.then_some(value).filter(|v| *v > 0.0)
            }
            "DCGM_FI_DEV_SM_CLOCK" => gpu.graphics_clock_mhz = ok.then_some(value),
            "DCGM_FI_DEV_MEM_CLOCK" => gpu.memory_clock_mhz = ok.then_some(value),
            "DCGM_FI_DEV_FAN_SPEED" => gpu.fan_percent = ok.then_some(value),
            "nvidia_smi_gpu_info" => {}
            // Older exporter versions publish the index as its own series.
            "nvidia_smi_index"
                if ok && value.fract() == 0.0 && value <= u32::MAX as f64 && !row.has_index =>
            {
                gpu.index = value as u32;
                row.has_index = true;
            }
            "nvidia_smi_utilization_gpu_ratio" => gpu.utilization = ok.then_some(value * 100.0),
            "nvidia_smi_utilization_memory_ratio" => {
                gpu.memory_utilization = ok.then_some(value * 100.0)
            }
            "nvidia_smi_memory_used_bytes" => {
                gpu.memory_used_mib = ok.then_some(value / 1_048_576.0)
            }
            "nvidia_smi_memory_total_bytes" => {
                gpu.memory_total_mib = ok.then_some(value / 1_048_576.0).filter(|v| *v > 0.0)
            }
            "nvidia_smi_temperature_gpu" => gpu.temperature_c = ok.then_some(value),
            "nvidia_smi_power_draw_watts" => gpu.power_w = ok.then_some(value),
            "nvidia_smi_enforced_power_limit_watts" => {
                gpu.power_limit_w = ok.then_some(value).filter(|v| *v > 0.0)
            }
            "nvidia_smi_power_limit_watts" if gpu.power_limit_w.is_none() => {
                gpu.power_limit_w = ok.then_some(value).filter(|v| *v > 0.0)
            }
            "nvidia_smi_fan_speed_ratio" => gpu.fan_percent = ok.then_some(value * 100.0),
            "nvidia_smi_pstate" if ok && value.fract() == 0.0 && value <= 15.0 => {
                gpu.pstate = format!("P{}", value as u32)
            }
            _ => used = false,
        }
        row.seen |= used;
        // An exporter aggregating conflicting observations for the same
        // physical GPU cannot prove one coherent sample.
        if used
            && observations
                .insert((id, sample.name.clone()), sample.value)
                .is_some_and(|previous| previous != sample.value)
        {
            return Vec::new();
        }
    }
    // An index-only row and a UUID row can describe the same device.
    // Reject ambiguous identities rather than double-counting VRAM or
    // merging rows on an ordinal alone. Unknown indices are not evidence.
    let mut indices = BTreeSet::new();
    if rows
        .values()
        .filter(|row| row.seen && row.has_index)
        .any(|row| !indices.insert(row.gpu.index))
    {
        return Vec::new();
    }
    let mut out: Vec<GpuStats> = rows
        .into_values()
        .filter(|row| row.seen)
        .map(|mut row| {
            if row.gpu.memory_total_mib.is_none()
                && (!row.reserved_reported || row.fb_reserved.is_some())
            {
                if let (Some(used), Some(free)) = (row.gpu.memory_used_mib, row.fb_free) {
                    let total = used + free + row.fb_reserved.unwrap_or(0.0);
                    row.gpu.memory_total_mib = (total > 0.0).then_some(total);
                }
            }
            row.gpu.available = true;
            validate_gpu(row.gpu)
        })
        .collect();
    out.sort_by_key(|gpu| gpu.index);
    out
}

/// One update from a source worker.
#[derive(Clone, Debug, Default)]
pub(crate) struct RemoteGpuUpdate {
    pub key: String,
    /// GPUs of the latest complete sample. Empty with `error` set on failure.
    pub gpus: Vec<GpuStats>,
    /// Secret-free failure description; empty on success.
    pub error: String,
}

/// Latest known state of one remote source, as held by the app.
#[derive(Clone, Debug)]
pub(crate) struct RemoteGpuHost {
    pub key: String,
    pub host: String,
    pub label: String,
    pub via: &'static str,
    pub gpus: Vec<GpuStats>,
    pub error: String,
    /// When the last successful sample arrived.
    pub updated: Option<Instant>,
}

impl RemoteGpuHost {
    pub(crate) fn new(source: &RemoteGpuSource) -> Self {
        Self {
            key: source.key.clone(),
            host: source.host.clone(),
            label: source.label.clone(),
            via: source.via(),
            gpus: Vec::new(),
            error: "connecting…".to_string(),
            updated: None,
        }
    }

    /// Apply a worker update received at `now`. A failure keeps the held
    /// rows only until they are marked stale by [`Self::expire`].
    pub(crate) fn apply(&mut self, update: RemoteGpuUpdate, now: Instant) {
        if update.error.is_empty() && !update.gpus.is_empty() {
            self.gpus = update.gpus;
            self.error.clear();
            self.updated = Some(now);
        } else {
            self.gpus.clear();
            self.error = if update.error.is_empty() {
                "no GPU data".to_string()
            } else {
                update.error
            };
        }
    }

    /// Drop rows older than `max_age_ms`, so a silent source never shows a
    /// frozen reading as live.
    pub(crate) fn expire(&mut self, now: Instant, max_age_ms: u64) {
        let Some(updated) = self.updated else {
            return;
        };
        let age = now.saturating_duration_since(updated).as_millis() as u64;
        if !self.gpus.is_empty() && age > max_age_ms {
            self.gpus.clear();
            self.error = format!("no data for {}s", age / 1000);
        }
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.gpus.is_empty() && self.error.is_empty()
    }
}

/// Sum VRAM and take the peak utilization over `gpus`. `None` when no GPU
/// reports both used and total VRAM.
pub(crate) fn aggregate(gpus: &[GpuStats], remote: bool) -> Option<HostGpuLoad> {
    let mut load = HostGpuLoad {
        remote,
        ..HostGpuLoad::default()
    };
    if remote
        && gpus.iter().any(|gpu| {
            !gpu.available || gpu.memory_used_mib.is_none() || gpu.memory_total_mib.is_none()
        })
    {
        return None;
    }
    for gpu in gpus.iter().filter(|gpu| gpu.available) {
        if let (Some(used), Some(total)) = (gpu.memory_used_mib, gpu.memory_total_mib) {
            load.vram_used_mib += used;
            load.vram_total_mib += total;
            load.gpu_count += 1;
        }
        if let Some(util) = gpu.utilization {
            load.utilization = Some(load.utilization.map_or(util, |peak: f64| peak.max(util)));
        }
    }
    (load.gpu_count > 0).then_some(load)
}

/// The remote source that covers the server at `endpoint`, if any. Local
/// servers never match: their GPUs are this machine's.
pub(crate) fn host_for<'a>(
    endpoint: &str,
    remote: &'a [RemoteGpuHost],
) -> Option<&'a RemoteGpuHost> {
    let host = endpoint_host(endpoint)?;
    if is_local_host(&host) {
        return None;
    }
    // Prefer a live source when several cover one host.
    remote
        .iter()
        .filter(|source| source.host == host)
        .max_by_key(|source| source.is_live())
}

/// Attach each server's host GPU load: this machine's GPUs for local
/// servers, the matching remote source for remote ones.
pub(crate) fn annotate_servers(
    servers: &mut [ServerSummary],
    remote: &[RemoteGpuHost],
    local: &[GpuStats],
) {
    let local_load = aggregate(local, false);
    for server in servers.iter_mut() {
        server.host_gpu = match endpoint_host(&server.endpoint) {
            Some(host) if is_local_host(&host) => local_load,
            Some(_) => host_for(&server.endpoint, remote)
                .filter(|source| source.is_live())
                .and_then(|source| aggregate(&source.gpus, true)),
            None => None,
        };
    }
}

/// Compact `used/total` VRAM text in GiB (`18.2/24G`).
pub(crate) fn vram_text(load: &HostGpuLoad) -> String {
    let used = load.vram_used_mib / 1024.0;
    let total = load.vram_total_mib / 1024.0;
    let fmt = |value: f64| {
        if value >= 100.0 || (value - value.round()).abs() < 0.05 {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        }
    };
    format!("{}/{}G", fmt(used), fmt(total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_source_parses_user_host_port_and_match_host() {
        let source = parse_source("ssh://chris@192.168.178.89").unwrap();
        assert_eq!(
            source.kind,
            SourceKind::Ssh {
                destination: "chris@192.168.178.89".into(),
                port: None
            }
        );
        assert_eq!(source.host, "192.168.178.89");
        assert_eq!(source.label, "ssh 192.168.178.89");

        let alias = parse_source("ssh://desktop:2222?host=192.168.178.89").unwrap();
        assert_eq!(
            alias.kind,
            SourceKind::Ssh {
                destination: "desktop".into(),
                port: Some(2222)
            }
        );
        assert_eq!(alias.host, "192.168.178.89");
        assert_eq!(alias.label, "ssh desktop:2222");
    }

    #[test]
    fn ssh_source_rejects_passwords_and_option_like_names() {
        assert!(parse_source("ssh://chris:secret@host").is_err());
        let err = parse_source("ssh://chris:secret@host").unwrap_err();
        assert!(!err.contains("secret"));
        assert!(parse_source("ssh://-oProxyCommand=x@host").is_err());
        assert!(parse_source("ftp://host").is_err());
        assert!(parse_source("").is_err());
        assert!(parse_source("not a url").is_err());
    }

    #[test]
    fn exporter_source_defaults_to_metrics_path() {
        let source = parse_source("http://GPU-Box:9400").unwrap();
        assert_eq!(
            source.kind,
            SourceKind::Exporter {
                url: "http://gpu-box:9400/metrics".into()
            }
        );
        assert_eq!(source.host, "gpu-box");
        assert_eq!(source.label, "exporter gpu-box:9400");
        let custom = parse_source("https://box/gpu/metrics?token=x").unwrap();
        assert_eq!(
            custom.kind,
            SourceKind::Exporter {
                url: "https://box/gpu/metrics?token=x".into()
            }
        );
        assert!(!custom.label.contains("token"));
    }

    #[test]
    fn ssh_args_never_allow_prompts_and_clamp_the_interval() {
        let args = ssh_args("chris@box", Some(2222), Some(50));
        assert!(args.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
        assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
        let remote = args.last().unwrap();
        assert!(remote.starts_with("nvidia-smi --query-gpu=count,index,"));
        assert!(remote.ends_with("-lms 250"));
        assert_eq!(args[args.len() - 2], "chris@box");
        let once = ssh_args("box", None, None);
        assert!(once
            .last()
            .unwrap()
            .ends_with("--format=csv,noheader,nounits"));
        assert!(!once.iter().any(|arg| arg == "-p"));
    }

    #[test]
    fn nvidia_smi_line_maps_fields_and_unavailable_values() {
        let line = "1, 0, GPU-abc, NVIDIA GeForce RTX 4090, 87, 41, 21504, 24564, 66, 335.20, 450.00, P2, 2730, 10501, 54";
        let (count, gpu) = parse_nvidia_smi_line(line).unwrap();
        assert_eq!(count, 1);
        assert_eq!(gpu.index, 0);
        assert_eq!(gpu.device.uuid.as_deref(), Some("GPU-abc"));
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 4090");
        assert_eq!(gpu.utilization, Some(87.0));
        assert_eq!(gpu.memory_used_mib, Some(21504.0));
        assert_eq!(gpu.memory_total_mib, Some(24564.0));
        assert_eq!(gpu.power_w, Some(335.2));
        assert_eq!(gpu.power_limit_w, Some(450.0));
        assert_eq!(gpu.pstate, "P2");
        assert!(gpu.available);

        let missing = "1, 0, GPU-abc, Tesla T4, [N/A], [N/A], 100, 15360, 40, [N/A], [N/A], P8, 300, 405, [N/A]";
        let (_, gpu) = parse_nvidia_smi_line(missing).unwrap();
        assert_eq!(gpu.utilization, None);
        assert_eq!(gpu.power_w, None);
        assert_eq!(gpu.fan_percent, None);

        assert!(parse_nvidia_smi_line("Failed to initialize NVML").is_none());
        assert!(parse_nvidia_smi_line("").is_none());
    }

    fn smi(count: usize, index: u32, util: u32) -> String {
        format!("{count}, {index}, GPU-{index}, RTX, {util}, 0, 1000, 24000, 50, 100, 450, P2, 1, 1, 30")
    }

    #[test]
    fn batcher_emits_complete_intervals_and_drops_partial_ones() {
        let mut batcher = SmiBatcher::default();
        assert!(batcher.push_line(&smi(2, 0, 10)).is_none());
        let batch = batcher.push_line(&smi(2, 1, 20)).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[1].utilization, Some(20.0));
        // A partial interval (GPU 1 missing) is dropped when GPU 0 repeats.
        assert!(batcher.push_line(&smi(2, 0, 30)).is_none());
        assert!(batcher.push_line(&smi(2, 0, 40)).is_none());
        let batch = batcher.push_line(&smi(2, 1, 50)).unwrap();
        assert_eq!(batch[0].utilization, Some(40.0));
        // Single GPU: every line is a batch.
        let mut single = SmiBatcher::default();
        assert_eq!(single.push_line(&smi(1, 0, 5)).unwrap().len(), 1);
        assert_eq!(single.push_line(&smi(1, 0, 6)).unwrap().len(), 1);
    }

    #[test]
    fn exporter_parses_dcgm_with_free_memory_total() {
        let body = r#"
# HELP DCGM_FI_DEV_GPU_UTIL GPU utilization (in %).
# TYPE DCGM_FI_DEV_GPU_UTIL gauge
DCGM_FI_DEV_GPU_UTIL{gpu="1",UUID="GPU-b",device="nvidia1",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 12
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 97
DCGM_FI_DEV_FB_USED{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 70000
DCGM_FI_DEV_FB_FREE{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 11000
DCGM_FI_DEV_FB_RESERVED{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 920
DCGM_FI_DEV_GPU_TEMP{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 61
DCGM_FI_DEV_POWER_USAGE{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA A100-SXM4-80GB",Hostname="box"} 312.5
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a",GPU_I_ID="1",GPU_I_PROFILE="1g.10gb",device="nvidia0",modelName="x"} 5
process_cpu_seconds_total 3
"#;
        let gpus = parse_exporter(body);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].index, 0);
        assert_eq!(gpus[0].device.uuid.as_deref(), Some("GPU-a"));
        assert_eq!(gpus[0].name, "NVIDIA A100-SXM4-80GB");
        assert_eq!(gpus[0].utilization, Some(97.0));
        assert_eq!(gpus[0].memory_used_mib, Some(70000.0));
        assert_eq!(gpus[0].memory_total_mib, Some(81920.0));
        assert_eq!(gpus[0].power_w, Some(312.5));
        assert_eq!(gpus[1].index, 1);
        assert_eq!(gpus[1].utilization, Some(12.0));
        assert_eq!(gpus[1].memory_total_mib, None);
    }

    #[test]
    fn exporter_uses_gpu_index_when_uuid_is_empty() {
        let body = r#"
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID=""} 97
DCGM_FI_DEV_GPU_UTIL{gpu="1",UUID=""} 12
DCGM_FI_DEV_GPU_UTIL{gpu="",UUID=""} 18
nvidia_smi_utilization_gpu_ratio{uuid=""} 0.1
"#;
        let gpus = parse_exporter(body);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].index, 0);
        assert_eq!(gpus[0].utilization, Some(97.0));
        assert_eq!(gpus[1].index, 1);
        assert_eq!(gpus[1].utilization, Some(12.0));
        assert!(gpus.iter().all(|gpu| gpu.device.uuid.is_none()));
    }

    #[test]
    fn exporter_parses_nvidia_gpu_exporter_units() {
        let body = r#"
nvidia_smi_gpu_info{uuid="df6e7a7c",name="NVIDIA GeForce RTX 4090",driver_version="571.11",pci_bus_id="00000000:01:00.0",index="0"} 1
nvidia_smi_utilization_gpu_ratio{uuid="df6e7a7c"} 0.87
nvidia_smi_memory_used_bytes{uuid="df6e7a7c"} 2.2548578304e+10
nvidia_smi_memory_total_bytes{uuid="df6e7a7c"} 2.5757220864e+10
nvidia_smi_temperature_gpu{uuid="df6e7a7c"} 66
nvidia_smi_power_draw_watts{uuid="df6e7a7c"} 335.2
nvidia_smi_enforced_power_limit_watts{uuid="df6e7a7c"} 450
nvidia_smi_fan_speed_ratio{uuid="df6e7a7c"} 0.54
nvidia_smi_pstate{uuid="df6e7a7c"} 2
nvidia_smi_process_app_used_memory_bytes{uuid="df6e7a7c",pid="42",process_name="llama-server"} 1e10
nvidia_smi_command_exit_code 0
"#;
        let gpus = parse_exporter(body);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].index, 0);
        let gpu = &gpus[0];
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 4090");
        assert_eq!(gpu.device.pci_bdf.as_deref(), Some("0000:01:00.0"));
        assert!((gpu.utilization.unwrap() - 87.0).abs() < 1e-9);
        assert_eq!(gpu.memory_used_mib, Some(21504.0));
        assert_eq!(gpu.memory_total_mib, Some(24564.0));
        assert_eq!(gpu.power_limit_w, Some(450.0));
        assert!((gpu.fan_percent.unwrap() - 54.0).abs() < 1e-9);
        assert_eq!(gpu.pstate, "P2");
    }

    #[test]
    fn exporter_reads_the_index_series_when_gpu_info_has_no_index_label() {
        let body = r#"
nvidia_smi_gpu_info{uuid="b",name="RTX 3090"} 1
nvidia_smi_index{uuid="b"} 1
nvidia_smi_memory_used_bytes{uuid="b"} 1048576
nvidia_smi_gpu_info{uuid="a",name="RTX 4090"} 1
nvidia_smi_index{uuid="a"} 0
nvidia_smi_memory_used_bytes{uuid="a"} 1048576
"#;
        let gpus = parse_exporter(body);
        assert_eq!(gpus.len(), 2);
        assert_eq!((gpus[0].index, gpus[0].name.as_str()), (0, "RTX 4090"));
        assert_eq!((gpus[1].index, gpus[1].name.as_str()), (1, "RTX 3090"));
    }

    #[test]
    fn exporter_without_gpu_metrics_is_empty() {
        assert!(parse_exporter("node_load1 0.5\n").is_empty());
        assert!(parse_exporter("").is_empty());
    }

    fn gpu(used: f64, total: f64, util: f64) -> GpuStats {
        GpuStats {
            available: true,
            memory_used_mib: Some(used),
            memory_total_mib: Some(total),
            utilization: Some(util),
            ..GpuStats::default()
        }
    }

    fn host(key: &str, host: &str, gpus: Vec<GpuStats>) -> RemoteGpuHost {
        RemoteGpuHost {
            key: key.into(),
            host: host.into(),
            label: format!("ssh {host}"),
            via: "ssh",
            gpus,
            error: String::new(),
            updated: Some(Instant::now()),
        }
    }

    fn summary(endpoint: &str) -> ServerSummary {
        ServerSummary {
            key: endpoint.into(),
            endpoint: endpoint.into(),
            ..ServerSummary::default()
        }
    }

    #[test]
    fn annotate_uses_local_gpus_for_loopback_and_sources_for_remote_hosts() {
        let remote = vec![host(
            "ssh://desk",
            "192.168.178.89",
            vec![gpu(20_000.0, 24_000.0, 90.0)],
        )];
        let local = vec![gpu(1_000.0, 8_000.0, 5.0), gpu(3_000.0, 8_000.0, 40.0)];
        let mut servers = vec![
            summary("http://127.0.0.1:8080"),
            summary("http://192.168.178.89:8080"),
            summary("http://other:8000"),
        ];
        annotate_servers(&mut servers, &remote, &local);
        let local_load = servers[0].host_gpu.unwrap();
        assert_eq!(local_load.vram_used_mib, 4_000.0);
        assert_eq!(local_load.vram_total_mib, 16_000.0);
        assert_eq!(local_load.utilization, Some(40.0));
        assert!(!local_load.remote);
        let remote_load = servers[1].host_gpu.unwrap();
        assert_eq!(remote_load.vram_used_mib, 20_000.0);
        assert!(remote_load.remote);
        assert_eq!(servers[2].host_gpu, None);
    }

    #[test]
    fn annotate_ignores_failed_sources() {
        let mut failed = host("ssh://desk", "desk", vec![]);
        failed.error = "Permission denied (publickey)".into();
        let mut servers = vec![summary("http://desk:8080")];
        annotate_servers(&mut servers, &[failed], &[]);
        assert_eq!(servers[0].host_gpu, None);
    }

    #[test]
    fn host_state_applies_updates_and_expires_silent_sources() {
        let source = parse_source("ssh://desk").unwrap();
        let mut state = RemoteGpuHost::new(&source);
        assert!(!state.is_live());
        let start = Instant::now();
        state.apply(
            RemoteGpuUpdate {
                key: source.key.clone(),
                gpus: vec![gpu(1.0, 2.0, 3.0)],
                error: String::new(),
            },
            start,
        );
        assert!(state.is_live());
        state.expire(start + std::time::Duration::from_secs(2), 5_000);
        assert!(state.is_live());
        state.expire(start + std::time::Duration::from_secs(9), 5_000);
        assert!(!state.is_live());
        assert_eq!(state.error, "no data for 9s");
        state.apply(
            RemoteGpuUpdate {
                key: source.key.clone(),
                gpus: vec![],
                error: "ssh: connect to host desk port 22: Connection refused".into(),
            },
            start,
        );
        assert!(state.error.contains("Connection refused"));
    }

    #[test]
    fn vram_text_is_compact() {
        let load = HostGpuLoad {
            vram_used_mib: 18_636.8,
            vram_total_mib: 24_576.0,
            ..HostGpuLoad::default()
        };
        assert_eq!(vram_text(&load), "18.2/24G");
    }

    #[test]
    fn local_hosts_are_recognized() {
        assert!(is_local_host("localhost"));
        assert!(is_local_host("127.0.0.1"));
        assert!(is_local_host("::1"));
        assert!(is_local_host("0.0.0.0"));
        assert!(!is_local_host("192.168.178.89"));
        assert_eq!(endpoint_host("http://[::1]:8080").as_deref(), Some("::1"));
    }

    #[test]
    fn rejects_implausible_ssh_measurements_and_batch_counts() {
        let line = "1, 0, GPU-a, RTX, 999, 101, 25000, 24000, 999, 1e30, 450, P2, 2700, 10000, 200";
        let (_, gpu) = parse_nvidia_smi_line(line).unwrap();
        assert_eq!(gpu.utilization, None);
        assert_eq!(gpu.memory_utilization, None);
        assert_eq!(gpu.memory_used_mib, None);
        assert_eq!(gpu.memory_total_mib, Some(24000.0));
        assert_eq!(gpu.temperature_c, None);
        assert_eq!(gpu.power_w, None);
        assert_eq!(gpu.fan_percent, None);
        assert!(parse_nvidia_smi_line(&smi(MAX_REMOTE_GPUS + 1, 0, 1)).is_none());
    }

    #[test]
    fn exporter_rejects_outliers_and_impossible_memory_totals() {
        let body = r#"
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a"} 101
DCGM_FI_DEV_GPU_TEMP{gpu="0",UUID="GPU-a"} 9223372036854775807
DCGM_FI_DEV_FB_USED{gpu="0",UUID="GPU-a"} 1234
DCGM_FI_DEV_FB_FREE{gpu="0",UUID="GPU-a"} 9223372036854775807
nvidia_smi_fan_speed_ratio{uuid="GPU-b"} 1.1
nvidia_smi_memory_used_bytes{uuid="GPU-b"} 10485760
nvidia_smi_memory_total_bytes{uuid="GPU-b"} 1048576
"#;
        let gpus = parse_exporter(body);
        assert_eq!(gpus.len(), 2);
        for gpu in &gpus {
            assert_eq!(gpu.utilization, None);
            assert_eq!(gpu.temperature_c, None);
            assert_eq!(gpu.fan_percent, None);
        }
        assert_eq!(gpus[0].memory_total_mib, None);
        assert_eq!(gpus[1].memory_used_mib, None);
        assert!(aggregate(&gpus, true).is_none());
    }

    #[test]
    fn exporter_abstains_on_conflicting_gpu_observations() {
        let body = r#"
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a",Hostname="box1"} 10
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a",Hostname="box2"} 90
"#;
        assert!(parse_exporter(body).is_empty());
    }

    #[test]
    fn exporter_rejects_mixed_uuid_and_index_rows_for_one_gpu() {
        let body = r#"
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a"} 10
DCGM_FI_DEV_FB_USED{gpu="0"} 1000
DCGM_FI_DEV_FB_FREE{gpu="0"} 23000
"#;
        assert!(parse_exporter(body).is_empty());
    }

    #[test]
    fn exporter_rejects_conflicting_indices_for_one_uuid() {
        let body = r#"
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a"} 10
DCGM_FI_DEV_FB_USED{gpu="1",UUID="GPU-a"} 1000
"#;
        assert!(parse_exporter(body).is_empty());
    }

    #[test]
    fn exporter_does_not_confuse_unknown_indices_with_explicit_zero() {
        let body = r#"
nvidia_smi_gpu_info{uuid="a",index="0"} 1
nvidia_smi_utilization_gpu_ratio{uuid="b"} 0.1
"#;
        assert_eq!(parse_exporter(body).len(), 2);
    }

    #[test]
    fn batcher_never_mixes_different_gpu_counts() {
        let mut batcher = SmiBatcher::default();
        assert!(batcher.push_line(&smi(3, 0, 10)).is_none());
        assert!(batcher.push_line(&smi(2, 1, 20)).is_none());
    }

    #[test]
    fn external_display_values_are_sanitized() {
        let raw = "GPU\x1b[31m\nInjected";
        let text = safe_text(raw);
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\n'));
        assert!(parse_source("ssh://host?host=bad%0Ahost").is_err());
    }
}
