//! Process metadata cache, CPU-time helpers and the per-refresh collector.
//!
//! This is the production collector used by the fast worker. It reads the
//! process table and DRM fdinfo but owns no sampling loop; cadence and
//! snapshot delivery stay in `app::spawn_fast_worker`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use sysinfo::{ProcessRefreshKind, System, UpdateKind};

use crate::domain::{ProcessIdentity, ProcessStats};
use crate::drm::{sample_process_gpus, DrmSamplerState};
use crate::system::{RealSys, Sys};

/// Process rows are thread-group leaders, not individual Linux tasks. sysinfo's
/// `nothing()` still enables tasks by default: scanning them repeats shared
/// memory and DRM FD tables. Process CPU already includes the group's threads;
/// the dynamic THR column is read separately from /proc/<pid>/status.
pub(crate) fn process_refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .without_tasks()
        .with_memory()
        .with_cpu()
        // execve keeps PID/start time, so the executable must remain dynamic.
        .with_exe(UpdateKind::Always)
}

/// Cached *static* process metadata, keyed by [`ProcessIdentity`].
///
/// The kernel recycles PIDs, so identity is `pid + start_time`. Once a
/// process has been seen, its static metadata (program name, executable
/// path) is cached and reused; only the dynamic counters (CPU, memory,
/// thread count) are resampled on each process refresh.
///
/// The thread count is deliberately **not** cached here: a process can create
/// and destroy threads at any time, so a cached value goes stale immediately,
/// and a one-off read failure must not pin a fabricated count forever. It is
/// re-read from `/proc/<pid>/status` on every process refresh (not per UI
/// frame) and reported as `Option`: an unreadable process is `None` and the
/// next refresh retries.
#[derive(Default)]
pub(crate) struct ProcessCache {
    pub(crate) entries: HashMap<ProcessIdentity, CachedProcess>,
}

pub(crate) struct CachedProcess {
    program: String,
    command: String,
}

impl ProcessCache {
    /// Return the cached static metadata for `identity`, computing and storing
    /// it on first sight. Only identity-bound, stable fields are cached.
    pub(crate) fn stable(
        &mut self,
        identity: ProcessIdentity,
        program: &str,
        command: &str,
    ) -> (String, String) {
        let entry = self
            .entries
            .entry(identity)
            .or_insert_with(|| CachedProcess {
                program: program.to_string(),
                command: command.to_string(),
            });
        // `execve` keeps the PID and start time, so the same identity can name a
        // new image. Refresh the cached names when the freshly read ones change
        // (an empty read is transient and keeps the last good value).
        if !program.is_empty() && entry.program != program {
            entry.program = program.to_string();
        }
        if !command.is_empty() && entry.command != command {
            entry.command = command.to_string();
        }
        (entry.program.clone(), entry.command.clone())
    }

    /// Drop entries for identities that no longer exist (exited processes).
    pub(crate) fn retain(&mut self, live: impl Iterator<Item = ProcessIdentity>) {
        let live: HashSet<_> = live.collect();
        self.entries.retain(|identity, _| live.contains(identity));
    }
}

/// Per-CPU usage indexed by kernel CPU id (matching the id-indexed topology
/// vectors), so a non-prefix online set does not misalign the heatmap. sysinfo
/// only reports the online CPUs; offline holes stay `0.0`. When the ids are
/// not recoverable from the names the compact order is kept.
pub(crate) fn per_cpu_usage_by_id(cpus: &[(&str, f32)]) -> Vec<f64> {
    let ids: Option<Vec<usize>> = cpus
        .iter()
        .map(|(name, _)| {
            name.strip_prefix("cpu")
                .and_then(|id| id.parse::<usize>().ok())
        })
        .collect();
    match ids {
        Some(ids) => {
            let span = ids.iter().copied().max().map_or(0, |max| max + 1);
            let mut usage = vec![0.0; span];
            for ((_, value), id) in cpus.iter().zip(ids) {
                if let Some(slot) = usage.get_mut(id) {
                    *slot = *value as f64;
                }
            }
            usage
        }
        None => cpus.iter().map(|(_, value)| *value as f64).collect(),
    }
}

/// Static metadata from the cache plus a freshly read dynamic thread count.
///
/// `read_threads` is injected so the refresh behavior is testable without a
/// live `/proc`: the count is read on every call (never taken from the
/// cache), and a failed read yields `None` rather than a substitute value.
pub(crate) fn refresh_process_metadata<F>(
    cache: &mut ProcessCache,
    identity: ProcessIdentity,
    program: &str,
    command: &str,
    read_threads: F,
) -> (String, String, Option<usize>)
where
    F: FnOnce(u32) -> Option<usize>,
{
    let (program, command) = cache.stable(identity, program, command);
    (program, command, read_threads(identity.pid))
}

pub(crate) fn collect_process_stats(
    system: &System,
    cache: &mut ProcessCache,
    drm: &mut DrmSamplerState,
) -> Vec<ProcessStats> {
    let now = Instant::now();
    #[cfg(windows)]
    let thread_counts = crate::windows_host::process_thread_counts();
    let mut stats = Vec::with_capacity(system.processes().len());
    let mut live = Vec::new();
    for (pid, process) in system.processes().iter() {
        let identity = ProcessIdentity::new(pid.as_u32(), process.start_time());
        live.push(identity);

        let program = process.name().to_string_lossy().into_owned();
        let command = process
            .exe()
            .map(|path| path.display().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| program.clone());

        #[cfg(windows)]
        let read_threads = |pid| thread_counts.get(&pid).copied();
        // One `/proc/<pid>/status` read carries both the thread count and the
        // private (anonymous + shmem) resident size.
        #[cfg(not(windows))]
        let status =
            RealSys.read_to_string(&PathBuf::from(format!("/proc/{}/status", identity.pid)));
        #[cfg(not(windows))]
        let read_threads = |_| status.as_deref().and_then(parse_status_threads);
        let (program, command, threads) =
            refresh_process_metadata(cache, identity, &program, &command, read_threads);

        // S8: per-device GPU usage from the process's DRM fdinfo entries.
        let gpu = if cfg!(windows) {
            Vec::new()
        } else {
            sample_process_gpus(&RealSys, now, identity, drm)
        };

        #[cfg(not(windows))]
        let memory_bytes = private_memory_bytes(process, status.as_deref());
        #[cfg(windows)]
        let memory_bytes = private_memory_bytes(process);

        stats.push(ProcessStats {
            pid: identity.pid,
            program,
            command,
            cpu_pct: process.cpu_usage() as f64,
            memory_bytes,
            threads,
            start_time: identity.start_time,
            gpu,
        });
    }
    cache.retain(live.iter().copied());
    drm.retain(live.into_iter());
    stats
}

#[cfg(test)]
pub(crate) fn read_process_thread_count(pid: u32) -> Option<usize> {
    let status = RealSys.read_to_string(&PathBuf::from(format!("/proc/{pid}/status")))?;
    parse_status_threads(&status)
}

#[cfg(any(not(windows), test))]
pub(crate) fn parse_status_threads(status: &str) -> Option<usize> {
    status.lines().find_map(|line| {
        let value = line.strip_prefix("Threads:")?;
        value.trim().parse().ok()
    })
}

/// Private resident memory from `/proc/<pid>/status`: `RssAnon + RssShmem`.
///
/// Plain RSS also counts file-backed pages, so a llama.cpp server that
/// mmaps a 20 GiB GGUF read as 20+ GiB while the system reported a few GiB
/// in use: those pages are reclaimable page cache, not process memory.
#[cfg(any(not(windows), test))]
pub(crate) fn parse_status_private_bytes(status: &str) -> Option<u64> {
    let field = |name: &str| {
        status.lines().find_map(|line| {
            let value = line.strip_prefix(name)?.trim();
            let kib = value.strip_suffix("kB").unwrap_or(value).trim();
            kib.parse::<u64>().ok()
        })
    };
    let anon = field("RssAnon:")?;
    Some((anon + field("RssShmem:").unwrap_or(0)) * 1024)
}

/// The RAM column: memory the process itself holds, without mapped files.
/// Linux reads `RssAnon + RssShmem` and falls back to RSS on kernels that do
/// not report them; Windows takes the smaller of working set and private
/// bytes, so neither a mapped model nor uncommitted reservations count.
#[cfg(not(windows))]
fn private_memory_bytes(process: &sysinfo::Process, status: Option<&str>) -> u64 {
    status
        .and_then(parse_status_private_bytes)
        .unwrap_or_else(|| process.memory())
}

#[cfg(windows)]
fn private_memory_bytes(process: &sysinfo::Process) -> u64 {
    match process.virtual_memory() {
        0 => process.memory(),
        private => process.memory().min(private),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct CpuTimes {
    pub(crate) total: u64,
    pub(crate) io_wait: u64,
}

pub(crate) fn read_cpu_times() -> Option<CpuTimes> {
    let text = RealSys.read_to_string(std::path::Path::new("/proc/stat"))?;
    parse_cpu_times(&text)
}

pub(crate) fn parse_cpu_times(text: &str) -> Option<CpuTimes> {
    let line = text.lines().find(|line| line.starts_with("cpu "))?;
    let values = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if values.len() < 5 {
        return None;
    }

    Some(CpuTimes {
        total: values.iter().copied().sum(),
        io_wait: values[4],
    })
}

pub(crate) fn io_wait_percent(previous: CpuTimes, current: CpuTimes) -> Option<f64> {
    let total_delta = current.total.saturating_sub(previous.total);
    if total_delta == 0 {
        return None;
    }
    let io_wait_delta = current.io_wait.saturating_sub(previous.io_wait);
    Some(io_wait_delta as f64 / total_delta as f64 * 100.0)
}

pub(crate) fn read_load_average() -> Option<(f64, f64, f64)> {
    let text = RealSys.read_to_string(std::path::Path::new("/proc/loadavg"))?;
    let mut fields = text.split_whitespace();
    Some((
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    ))
}

/// Average `cpu MHz` from `/proc/cpuinfo`, the fallback when cpufreq is absent.
///
/// x86 kernels compute a live value only with APERF/MPERF. Without that flag
/// (WSL2, most VMs) the field is the fixed TSC frequency, so it is reported as
/// unavailable instead of as a clock that never moves.
pub(crate) fn read_cpu_frequency_mhz(sys: &dyn Sys) -> Option<f64> {
    let text = sys.read_to_string(&PathBuf::from("/proc/cpuinfo"))?;
    parse_cpu_frequency_mhz(&text)
}

fn parse_cpu_frequency_mhz(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut count = 0u64;

    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "flags" && !value.split_whitespace().any(|flag| flag == "aperfmperf") {
            return None;
        }
        if key.trim() != "cpu MHz" {
            continue;
        }
        let Ok(mhz) = value.trim().parse::<f64>() else {
            continue;
        };
        if mhz.is_finite() && mhz > 0.0 {
            total += mhz;
            count += 1;
        }
    }

    (count > 0).then_some(total / count as f64)
}

#[cfg(test)]
mod status_tests {
    use super::{parse_status_private_bytes, parse_status_threads};

    const STATUS: &str = "Name:\tllama-server\nVmRSS:\t26214400 kB\nRssAnon:\t 3145728 kB\n\
                          RssFile:\t23068672 kB\nRssShmem:\t    1024 kB\nThreads:\t43\n";

    #[test]
    fn private_memory_excludes_mapped_model_file() {
        assert_eq!(
            parse_status_private_bytes(STATUS),
            Some((3_145_728 + 1_024) * 1024)
        );
        assert_eq!(parse_status_threads(STATUS), Some(43));
    }

    #[test]
    fn missing_rss_anon_falls_back() {
        assert_eq!(parse_status_private_bytes("VmRSS:\t100 kB\n"), None);
    }
}

#[cfg(test)]
mod cpu_frequency_tests {
    use super::parse_cpu_frequency_mhz;

    #[test]
    fn averages_live_cpuinfo_frequency() {
        let text =
            "processor\t: 0\nflags\t\t: fpu constant_tsc aperfmperf\ncpu MHz\t\t: 4000.0\n\n\
                    processor\t: 1\nflags\t\t: fpu constant_tsc aperfmperf\ncpu MHz\t\t: 3000.0\n";
        assert_eq!(parse_cpu_frequency_mhz(text), Some(3500.0));
    }

    #[test]
    fn static_tsc_frequency_without_aperfmperf_is_unavailable() {
        // WSL2 / Hyper-V guest: constant 3187 MHz, no APERF/MPERF.
        let text =
            "processor\t: 0\nflags\t\t: fpu constant_tsc hypervisor\ncpu MHz\t\t: 3187.199\n";
        assert_eq!(parse_cpu_frequency_mhz(text), None);
    }

    #[test]
    fn cpuinfo_without_flags_line_keeps_reported_frequency() {
        assert_eq!(
            parse_cpu_frequency_mhz("cpu MHz\t\t: 2000.0\n"),
            Some(2000.0)
        );
    }
}
