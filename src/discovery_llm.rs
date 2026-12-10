//! Local inference server discovery (llama.cpp, vLLM, SGLang).
//!
//! OrsikTop can auto-discover a running `llama-server` / `llama serve`, `vllm serve`
//! or SGLang `launch_server` process by scanning `/proc`. Discovery here keeps *every* candidate
//! endpoint (not just one) and selects a single endpoint to monitor with a
//! stable, documented rule — **never by PID**. The remaining candidates stay
//! available for selection (pinning `server=`) and diagnostics (S18).
//!
//! All filesystem access goes through the [`Sys`] abstraction so the process
//! scan is fixture-testable without a live llama server.

use std::path::Path;

use crate::system::Sys;

// The identity type itself lives in the domain layer (it is part of a
// `ServerSpec`, which the UI and diagnostics also consume); discovery keeps
// its own name for it so the scan reads as server discovery.
pub use crate::domain::LocalServerIdentity;

/// Where a candidate endpoint came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerSource {
    /// A running `llama-server` / `llama serve` process.
    Process { pid: u32 },
    /// The configured `server` setting or `--server` flag.
    Configured,
}

/// One candidate llama.cpp server endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlamaServerCandidate {
    /// Base URL to poll (scheme + host + port, no path).
    pub endpoint: String,
    /// Where this candidate came from.
    pub source: ServerSource,
    /// For process candidates: the command line that produced the endpoint.
    /// Consumed by diagnostics (S18).
    #[allow(dead_code)]
    pub command: Option<String>,
    /// For process candidates: the platform-native process start time.
    /// `None` when it could not be read.
    /// Together with the PID it forms a [`LocalServerIdentity`] that a reused
    /// PID cannot spoof.
    pub start_time: Option<u64>,
}

/// Scan `/proc` for running llama.cpp servers and return every distinct
/// endpoint, deterministically ordered (lowest port first, then endpoint
/// string) — never by PID.
pub fn discover_processes<S: Sys>(sys: &S) -> Vec<LlamaServerCandidate> {
    #[cfg(windows)]
    if sys.is_windows_host() {
        return sort_candidates(discover_windows_processes());
    }
    let proc_root = Path::new("/proc");
    let Some(entries) = sys.read_dir(proc_root) else {
        return Vec::new();
    };

    let mut candidates = Vec::new();
    for entry in entries {
        let Ok(pid) = entry.name.parse::<u32>() else {
            continue;
        };
        // Read the start time before and after the cmdline/stat reads: if they
        // differ, the PID was reused (or the process changed) mid-read and the
        // identity would be stale, so the entry is skipped.
        let start_before = read_process_start_time(sys, pid);
        // `/proc/<pid>/cmdline` is arbitrary bytes; a non-UTF-8 argument must
        // not drop an otherwise valid server from discovery.
        let Some(cmdline) = sys.read_to_string_lossy(&proc_root.join(&entry.name).join("cmdline"))
        else {
            continue;
        };
        let args = parse_cmdline(&cmdline);
        let Some(kind) = server_kind(&args) else {
            continue;
        };
        // A server whose `--port` is unparseable yields no trustworthy endpoint
        // and is skipped rather than assumed to be on its default port.
        let Some(endpoint) = kind.endpoint(&args) else {
            continue;
        };
        let start_after = read_process_start_time(sys, pid);
        if start_before != start_after {
            continue;
        }
        candidates.push(LlamaServerCandidate {
            endpoint,
            source: ServerSource::Process { pid },
            command: Some(args.join(" ")),
            start_time: start_after,
        });
    }

    sort_candidates(candidates)
}

fn sort_candidates(mut candidates: Vec<LlamaServerCandidate>) -> Vec<LlamaServerCandidate> {
    // Deterministic order independent of PID: lowest port first, then the
    // endpoint string. De-duplicate endpoints that resolve to the same URL
    // (e.g. a proxy in front of the same server).
    candidates.sort_by_key(|c| (parse_port(&c.endpoint), c.endpoint.clone()));
    candidates.dedup_by(|later, earlier| later.endpoint == earlier.endpoint);
    candidates
}

#[cfg(windows)]
fn discover_windows_processes() -> Vec<LlamaServerCandidate> {
    use crate::windows_host::{process_ids_named, process_start_time};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let before: Vec<_> = process_ids_named(|name| windows_llama_program(name).is_some())
        .into_iter()
        .filter_map(|pid| Some((Pid::from_u32(pid), process_start_time(pid)?)))
        .collect();
    if before.is_empty() {
        return Vec::new();
    }
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    let pids: Vec<_> = before.iter().map(|(pid, _)| *pid).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always),
    );
    before
        .into_iter()
        .filter_map(|(pid, started)| {
            let process = system.process(pid)?;
            let args: Vec<_> = process
                .cmd()
                .iter()
                .map(|value| value.to_string_lossy().into_owned())
                .collect();
            let launcher = windows_llama_program(&process.name().to_string_lossy())?;
            if launcher == "llama" && !args.get(1).is_some_and(|arg| arg == "serve") {
                return None;
            }
            if args.is_empty() || process_start_time(pid.as_u32()) != Some(started) {
                return None;
            }
            Some(LlamaServerCandidate {
                endpoint: endpoint_from_args(&args)?,
                source: ServerSource::Process { pid: pid.as_u32() },
                command: Some(args.join(" ")),
                start_time: Some(started),
            })
        })
        .collect()
}

#[cfg(windows)]
fn windows_llama_program(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("llama-server.exe") {
        Some("llama-server")
    } else if name.eq_ignore_ascii_case("llama.exe") {
        Some("llama")
    } else {
        None
    }
}

/// All candidate endpoints in display order: discovered servers first (when
/// auto-discovery is on), then the configured endpoint. The built-in default
/// is not a candidate; it is the fallback [`select_endpoint`] returns when
/// nothing else exists.
pub fn collect_candidates<S: Sys>(
    sys: &S,
    auto_discovery: bool,
    configured: Option<&str>,
) -> Vec<LlamaServerCandidate> {
    let mut candidates = if auto_discovery {
        discover_processes(sys)
    } else {
        Vec::new()
    };

    if let Some(endpoint) = configured {
        let endpoint = endpoint.trim();
        if !endpoint.is_empty() && !candidates.iter().any(|c| c.endpoint == endpoint) {
            candidates.push(LlamaServerCandidate {
                endpoint: endpoint.to_string(),
                source: ServerSource::Configured,
                command: None,
                start_time: None,
            });
        }
    }

    candidates
}

/// The endpoint to monitor. Deterministic:
///
/// 1. auto-discovery found a server → the best discovered one (lowest port,
///    then endpoint; never by PID);
/// 2. else a configured endpoint (when present, non-empty);
/// 3. else `default`.
///
/// A discovered server takes precedence over the configured one, matching the
/// historical behavior. The non-selected candidates are still returned by
/// [`collect_candidates`] so the user can pin one via `server=` and so
/// diagnostics (S18) can show them.
pub fn select_endpoint(candidates: &[LlamaServerCandidate], default: &str) -> String {
    if let Some(first) = candidates.first() {
        if matches!(first.source, ServerSource::Process { .. }) {
            return first.endpoint.clone();
        }
    }
    candidates
        .iter()
        .find(|c| matches!(c.source, ServerSource::Configured))
        .map(|c| c.endpoint.clone())
        .unwrap_or_else(|| default.to_string())
}

/// The stable identity (PID + process start time) of the locally discovered
/// server behind `selected_endpoint`, when one was found and its start time
/// was readable. Returns `None` for configured/remote endpoints and when the
/// identity cannot be established — callers must then not attribute a GPU.
pub fn selected_endpoint_server(
    candidates: &[LlamaServerCandidate],
    selected_endpoint: &str,
) -> Option<LocalServerIdentity> {
    candidates
        .iter()
        .find(|c| c.endpoint == selected_endpoint)
        .and_then(|c| match c.source {
            ServerSource::Process { pid } => Some(LocalServerIdentity {
                pid,
                start_time: c.start_time?,
            }),
            ServerSource::Configured => None,
        })
}

/// Read a process's start time (`/proc/<pid>/stat` field 22, clock ticks
/// since boot). `None` when the file is missing/unreadable or malformed.
pub fn read_process_start_time<S: Sys>(sys: &S, pid: u32) -> Option<u64> {
    #[cfg(windows)]
    if sys.is_windows_host() {
        return crate::windows_host::process_start_time(pid);
    }
    // `comm` inside stat is arbitrary bytes; read lossily so a valid process
    // keeps its start time (and therefore its PID-reuse-safe identity).
    let stat = sys.read_to_string_lossy(&Path::new("/proc").join(pid.to_string()).join("stat"))?;
    parse_start_time(&stat)
}

/// Extract field 22 (`starttime`) from a `/proc/<pid>/stat` line.
///
/// The `comm` field (2) is wrapped in parentheses and may itself contain
/// spaces and parentheses, so parsing always splits after the **last** `)`.
/// The remaining whitespace-separated tokens begin at field 3 (`state`);
/// `starttime` is therefore the token at offset 19.
fn parse_start_time(stat: &str) -> Option<u64> {
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

fn parse_cmdline(raw: &str) -> Vec<String> {
    raw.split('\0')
        .filter(|arg| !arg.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// The inference servers discovery recognizes from a command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerKind {
    LlamaCpp,
    Vllm,
    Sglang,
}

impl ServerKind {
    /// The port the server listens on when `--port` is absent.
    fn default_port(self) -> u16 {
        match self {
            ServerKind::LlamaCpp => 8080,
            ServerKind::Vllm => 8000,
            ServerKind::Sglang => 30000,
        }
    }

    fn endpoint(self, args: &[String]) -> Option<String> {
        let host = cli_value(args, "--host").unwrap_or_else(|| "127.0.0.1".to_string());
        // A missing `--port` uses the server's default; a present-but-unparseable
        // one is not silently replaced (that could name a different server).
        let port = match cli_value(args, "--port") {
            Some(value) => value.parse::<u16>().ok()?,
            None => self.default_port(),
        };
        let host = connect_host(&host);
        Some(format!("http://{host}:{port}"))
    }
}

fn file_name(arg: &str) -> &str {
    // Command lines may come from either platform's path conventions.
    arg.rsplit(['/', '\\']).next().unwrap_or(arg)
}

/// Recognize a server's main process from its command line.
///
/// llama.cpp: `llama-server …` or `llama serve …`. vLLM: `vllm serve …`
/// (also run as `python …/bin/vllm serve`) or `python -m
/// vllm.entrypoints.openai.api_server`. SGLang: `python -m
/// sglang.launch_server` or `sglang serve`. The worker processes these servers
/// spawn rename themselves (`VLLM::EngineCore`, `sglang::scheduler`) or run
/// `python -c …`, so only the process that owns the HTTP port matches.
fn server_kind(args: &[String]) -> Option<ServerKind> {
    let executable = file_name(args.first()?);
    if executable.contains("llama-server")
        || (executable == "llama" && args.get(1).is_some_and(|arg| arg == "serve"))
    {
        return Some(ServerKind::LlamaCpp);
    }
    // The entry point runs directly or as the script of a Python interpreter.
    let python = executable.starts_with("python");
    let script = [0, 1]
        .into_iter()
        .filter(|index| *index == 0 || python)
        .find(|index| {
            args.get(*index)
                .is_some_and(|arg| matches!(file_name(arg), "vllm" | "sglang"))
        })
        .filter(|index| args.get(index + 1).is_some_and(|arg| arg == "serve"));
    if let Some(index) = script {
        return match file_name(&args[index]) {
            "vllm" => Some(ServerKind::Vllm),
            _ => Some(ServerKind::Sglang),
        };
    }
    if !python {
        return None;
    }
    let module = args
        .get(1..)?
        .windows(2)
        .find_map(|pair| (pair[0] == "-m").then(|| pair[1].as_str()))?;
    match module {
        "vllm.entrypoints.openai.api_server" => Some(ServerKind::Vllm),
        "sglang.launch_server" => Some(ServerKind::Sglang),
        _ => None,
    }
}

/// llama.cpp endpoint of a command line (used by the Windows scan).
#[cfg_attr(not(windows), allow(dead_code))]
fn endpoint_from_args(args: &[String]) -> Option<String> {
    ServerKind::LlamaCpp.endpoint(args)
}

fn connect_host(host: &str) -> String {
    let host = host.trim();
    match host {
        "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
        "::1" | "[::1]" => "[::1]".to_string(),
        _ if host.contains(':') && !host.starts_with('[') => format!("[{host}]"),
        _ => host.to_string(),
    }
}

fn cli_value(args: &[String], flag: &str) -> Option<String> {
    for (index, arg) in args.iter().enumerate() {
        if arg == flag {
            return args.get(index + 1).cloned();
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_string());
        }
    }
    None
}

fn parse_port(endpoint: &str) -> u16 {
    endpoint
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::FixtureSys;

    /// Build a NUL-delimited `cmdline` string from args (as `/proc/*/cmdline`
    /// stores it), avoiding octal-looking `\0` escapes in literals.
    fn cmdline(parts: &[&str]) -> String {
        parts.join("\0")
    }

    #[test]
    fn recognizes_both_llama_server_cli_forms() {
        let server = vec!["/usr/bin/llama-server".to_string()];
        let serve = vec![
            "/home/user/.local/bin/llama".to_string(),
            "serve".to_string(),
        ];
        let unrelated = vec!["/usr/bin/llama".to_string(), "chat".to_string()];

        assert_eq!(server_kind(&server), Some(ServerKind::LlamaCpp));
        assert_eq!(server_kind(&serve), Some(ServerKind::LlamaCpp));
        assert_eq!(server_kind(&unrelated), None);
    }

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn recognizes_vllm_and_sglang_main_processes_only() {
        // Command lines as captured live on WSL2 (vLLM 0.34, SGLang 1.0).
        let vllm = args(&[
            "/root/t/vllm-env/bin/python",
            "/root/t/vllm-env/bin/vllm",
            "serve",
            "Qwen/Qwen2.5-0.5B-Instruct",
            "--port",
            "8000",
        ]);
        let sglang = args(&[
            "/root/t/sgl-env/bin/python",
            "-m",
            "sglang.launch_server",
            "--model-path",
            "Qwen/Qwen2.5-0.5B-Instruct",
            "--port",
            "30000",
        ]);
        assert_eq!(server_kind(&vllm), Some(ServerKind::Vllm));
        assert_eq!(server_kind(&sglang), Some(ServerKind::Sglang));
        assert_eq!(
            server_kind(&args(&["vllm", "serve", "m"])),
            Some(ServerKind::Vllm)
        );
        assert_eq!(
            server_kind(&args(&[
                "python3",
                "-m",
                "vllm.entrypoints.openai.api_server"
            ])),
            Some(ServerKind::Vllm)
        );
        // Worker processes and other subcommands are not servers.
        for other in [
            args(&["VLLM::EngineCore"]),
            args(&["sglang::scheduler"]),
            args(&[
                "/root/t/vllm-env/bin/python",
                "-c",
                "from multiprocessing.resource_tracker import main;main(40)",
            ]),
            args(&["vllm", "bench", "serve"]),
            args(&["python3", "-m", "vllm.entrypoints.cli"]),
            args(&["/usr/bin/vim", "vllm", "serve"]),
        ] {
            assert_eq!(server_kind(&other), None, "{other:?}");
        }
    }

    #[test]
    fn vllm_and_sglang_use_their_default_ports() {
        assert_eq!(
            ServerKind::Vllm.endpoint(&args(&["vllm", "serve", "m"])),
            Some("http://127.0.0.1:8000".to_string())
        );
        assert_eq!(
            ServerKind::Sglang.endpoint(&args(&["python", "-m", "sglang.launch_server"])),
            Some("http://127.0.0.1:30000".to_string())
        );
        assert_eq!(
            ServerKind::Vllm.endpoint(&args(&[
                "vllm",
                "serve",
                "m",
                "--host",
                "0.0.0.0",
                "--port=8123"
            ])),
            Some("http://127.0.0.1:8123".to_string())
        );
    }

    #[test]
    fn discovers_a_vllm_server_with_its_identity() {
        let mut sys = FixtureSys::default();
        sys.dir_entry("/proc", "703", true, false)
            .dir_entry("/proc", "777", true, false)
            .file(
                "/proc/703/cmdline",
                cmdline(&[
                    "/venv/bin/python",
                    "/venv/bin/vllm",
                    "serve",
                    "m",
                    "--port",
                    "8000",
                ]),
            )
            .file("/proc/703/stat", stat_line(703, "vllm", 5000))
            .file("/proc/777/cmdline", cmdline(&["VLLM::EngineCore"]))
            .file("/proc/777/stat", stat_line(777, "VLLM::EngineCor", 5100));
        let found = discover_processes(&sys);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].endpoint, "http://127.0.0.1:8000");
        assert_eq!(found[0].source, ServerSource::Process { pid: 703 });
        assert_eq!(found[0].start_time, Some(5000));
    }

    #[test]
    fn discovers_endpoint_from_llama_serve_args() {
        let args = vec![
            "/home/user/.local/bin/llama".to_string(),
            "serve".to_string(),
            "--host".to_string(),
            "127.0.0.1".to_string(),
            "--port".to_string(),
            "8081".to_string(),
        ];

        assert_eq!(
            endpoint_from_args(&args),
            Some("http://127.0.0.1:8081".to_string())
        );
    }

    #[test]
    fn unparseable_port_is_not_silently_treated_as_8080() {
        let args = vec![
            "/usr/bin/llama-server".to_string(),
            "--port=not-a-number".to_string(),
        ];
        assert_eq!(endpoint_from_args(&args), None);
    }

    #[test]
    fn wildcard_bind_is_reached_through_loopback() {
        let args = vec![
            "/usr/bin/llama-server".to_string(),
            "--host=0.0.0.0".to_string(),
            "--port=9090".to_string(),
        ];

        assert_eq!(
            endpoint_from_args(&args),
            Some("http://127.0.0.1:9090".to_string())
        );
    }

    /// A synthetic `/proc/<pid>/stat` line with `starttime` (field 22) set.
    /// `comm` is wrapped in the first `(` and the last `)`.
    fn stat_line(pid: u32, comm: &str, starttime: u64) -> String {
        format!(
            "{pid} ({comm}) S 1 {pid} {pid} 0 -1 4194560 100 0 0 0 5 5 5 0 20 0 1 0 \
             {starttime} 12345 678 90"
        )
    }

    /// Two local servers arranged so that "lowest PID" and "lowest port"
    /// disagree: the lower PID (4000) runs the higher port (9090) and the
    /// higher PID (5000) runs the lower port (8081). A non-llama process (6000)
    /// is also present and must be ignored.
    fn proc_fixture() -> FixtureSys {
        let mut sys = FixtureSys::default();
        sys.dir_entry("/proc", "4000", false, false)
            .dir_entry("/proc", "5000", false, false)
            .dir_entry("/proc", "6000", false, false);
        sys.file(
            "/proc/4000/cmdline",
            cmdline(&["/usr/bin/llama-server", "--port", "9090"]),
        );
        sys.file(
            "/proc/5000/cmdline",
            cmdline(&[
                "/usr/bin/llama-server",
                "--host",
                "127.0.0.1",
                "--port",
                "8081",
            ]),
        );
        sys.file(
            "/proc/6000/cmdline",
            cmdline(&["/usr/bin/other", "--port", "1234"]),
        );
        sys.file("/proc/4000/stat", stat_line(4000, "llama-server", 111_000));
        sys.file("/proc/5000/stat", stat_line(5000, "llama-server", 222_000));
        sys
    }

    #[test]
    fn discovers_all_servers_and_ignores_non_llama() {
        let sys = proc_fixture();
        let candidates = discover_processes(&sys);

        assert_eq!(candidates.len(), 2, "only the two llama servers");
        // Ordered by port (8081 before 9090), not by PID.
        assert_eq!(candidates[0].endpoint, "http://127.0.0.1:8081");
        assert!(matches!(
            candidates[0].source,
            ServerSource::Process { pid: 5000 }
        ));
        assert_eq!(candidates[1].endpoint, "http://127.0.0.1:9090");
        assert!(matches!(
            candidates[1].source,
            ServerSource::Process { pid: 4000 }
        ));
    }

    #[test]
    fn selection_is_by_port_not_pid() {
        let sys = proc_fixture();
        let candidates = discover_processes(&sys);

        // Lowest PID is 4000 (port 9090); the pick must be port 8081 (pid 5000).
        let best = select_endpoint(&candidates, "http://127.0.0.1:8080");
        assert_eq!(best, "http://127.0.0.1:8081");
    }

    #[test]
    fn dedupes_identical_endpoints() {
        let mut sys = FixtureSys::default();
        sys.dir_entry("/proc", "100", false, false)
            .dir_entry("/proc", "200", false, false);
        sys.file(
            "/proc/100/cmdline",
            cmdline(&["/usr/bin/llama-server", "--port", "8080"]),
        );
        sys.file(
            "/proc/200/cmdline",
            cmdline(&["/usr/bin/llama-server", "--port", "8080"]),
        );

        let candidates = discover_processes(&sys);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].endpoint, "http://127.0.0.1:8080");
    }

    #[test]
    fn missing_proc_yields_no_candidates() {
        let sys = FixtureSys::default();
        assert!(discover_processes(&sys).is_empty());
    }

    #[test]
    fn configured_and_default_selection() {
        let sys = FixtureSys::default(); // no processes

        // auto on, no processes, configured set -> configured.
        let c = collect_candidates(&sys, true, Some("http://10.0.0.7:9090"));
        assert_eq!(
            select_endpoint(&c, "http://127.0.0.1:8080"),
            "http://10.0.0.7:9090"
        );

        // auto on, nothing -> default.
        let c = collect_candidates(&sys, true, None);
        assert_eq!(
            select_endpoint(&c, "http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn configured_duplicate_of_discovered_is_not_pushed_twice() {
        let sys = proc_fixture(); // pid 5000 -> http://127.0.0.1:8081
        let c = collect_candidates(&sys, true, Some("http://127.0.0.1:8081"));
        assert_eq!(
            c.iter()
                .filter(|x| x.endpoint == "http://127.0.0.1:8081")
                .count(),
            1
        );
    }

    #[test]
    fn auto_discovery_off_excludes_processes() {
        let sys = proc_fixture();
        let c = collect_candidates(&sys, false, Some("http://10.0.0.5:8080"));
        // Only the configured endpoint; the two local servers are hidden.
        assert_eq!(c.len(), 1);
        assert!(matches!(c[0].source, ServerSource::Configured));
        assert_eq!(
            select_endpoint(&c, "http://127.0.0.1:8080"),
            "http://10.0.0.5:8080"
        );
    }

    #[test]
    fn discovered_beats_configured_when_auto_is_on() {
        let sys = proc_fixture();
        let c = collect_candidates(&sys, true, Some("http://10.0.0.5:8080"));
        // Discovered (8081) precedes configured; selection picks discovered.
        assert_eq!(c[0].source, ServerSource::Process { pid: 5000 });
        assert_eq!(
            select_endpoint(&c, "http://127.0.0.1:8080"),
            "http://127.0.0.1:8081"
        );
        // ...but the configured endpoint is still recorded for diagnostics.
        assert!(c.iter().any(|x| x.endpoint == "http://10.0.0.5:8080"));
    }

    #[test]
    fn start_time_parsing_handles_tricky_command_names() {
        // `comm` may contain spaces and parentheses; the parse must key off
        // the last `)` and pick field 22.
        let line = stat_line(4242, "llama server (v2)", 987_654);
        assert_eq!(parse_start_time(&line), Some(987_654));

        assert_eq!(parse_start_time("no parens at all"), None);
        assert_eq!(parse_start_time("1 (x) S 1 2 3"), None);
    }

    #[test]
    fn discovery_captures_start_time_for_process_candidates() {
        let sys = proc_fixture();
        let candidates = discover_processes(&sys);
        let identity = selected_endpoint_server(&candidates, "http://127.0.0.1:8081").unwrap();
        assert_eq!(identity.pid, 5000);
        assert_eq!(identity.start_time, 222_000);

        // A configured endpoint never yields a local identity.
        let configured = collect_candidates(&sys, false, Some("http://10.0.0.5:8080"));
        assert_eq!(
            selected_endpoint_server(&configured, "http://10.0.0.5:8080"),
            None
        );
    }

    #[test]
    fn identity_is_absent_when_start_time_is_unreadable() {
        let mut sys = FixtureSys::default();
        sys.dir_entry("/proc", "7000", false, false);
        sys.file(
            "/proc/7000/cmdline",
            cmdline(&["/usr/bin/llama-server", "--port", "8080"]),
        );
        // Deliberately no /proc/7000/stat.
        let candidates = discover_processes(&sys);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].start_time, None);
        // Without a readable start time there is no trustworthy identity, so
        // the mapping path must not attribute this process.
        assert_eq!(
            selected_endpoint_server(&candidates, "http://127.0.0.1:8080"),
            None
        );
    }
}
