mod app;
mod batch;
mod config;
mod cpu;
mod cpu_sensors;
mod diagnostics;
#[allow(dead_code)] // consumed by the GPU provider layer (S5+)
mod discovery;
mod discovery_llm;
mod domain;
mod drm;
mod gpu;
mod gpu_map;
mod llama;
mod providers;
mod redact;
mod remote_gpu;
mod server_editor;
mod sglang;
mod strata;
mod system;
#[cfg(test)]
mod testutil;
mod ui;
mod vllm;
#[cfg(windows)]
mod windows_host;

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use clap::{Parser, Subcommand};
use crossterm::{
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::discovery_llm::ServerSource;
use crate::domain::{
    server_key, GpuSelector, LocalServerIdentity, ServerSpec, MAX_MONITORED_SERVERS,
};

const DEFAULT_SERVER: &str = "http://127.0.0.1:8080";
const CARGO_UPDATE_COMMAND: &str =
    "cargo install --git https://github.com/exclude-barrier/OrsikTop --locked --force";
/// Maximum wall time for the `orsiktop-update` helper. It downloads and
/// replaces binaries, so a slow network can legitimately take minutes; the
/// bound only catches a hung process.
const UPDATER_TIMEOUT_MS: u64 = 10 * 60 * 1_000;

#[derive(Subcommand, Debug)]
enum Commands {
    /// Update a standalone OrsikTop installation to the latest release.
    Update,
    /// Print a diagnostics summary for bug reports (no secrets).
    Diag {
        /// Also list every monitored server (up to the 16-server cap) and any
        /// configured endpoint that exceeds it, instead of only the primary
        /// endpoint. Read-only; overflow endpoints are never probed.
        #[arg(long)]
        servers: bool,
    },
    /// Remove the OrsikTop binaries, and optionally the saved config.
    Uninstall {
        /// Also remove the saved OrsikTop config (endpoint, GPU index, refresh settings).
        #[arg(long)]
        purge: bool,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "orsiktop",
    version,
    about = "Fast terminal monitoring for local LLM Orks"
)]
struct Args {
    #[command(subcommand)]
    command: Option<Commands>,

    /// llama.cpp server base URL. When omitted, OrsikTop auto-discovers a local llama serve / llama-server process.
    #[arg(long, env = "ORSIKTOP_SERVER")]
    server: Option<String>,

    /// Refresh interval in milliseconds. Overrides the saved setting for this run.
    #[arg(
        short = 'i',
        long = "interval-ms",
        alias = "interval",
        env = "ORSIKTOP_INTERVAL_MS"
    )]
    interval_ms: Option<u64>,

    /// GPU to monitor: a PCI bus ID (`0000:41:00.0`), a vendor UUID (`GPU-…`
    /// or a MIG `MIG-…`), or a legacy index. Resolves through the shared
    /// vendor-neutral selector; the index is the n-th NVIDIA device on a
    /// machine that has one, else the n-th device overall. Overrides the saved
    /// setting.
    #[arg(long, env = "ORSIKTOP_GPU")]
    gpu: Option<String>,

    /// Legacy NVIDIA GPU index. Prefer `--gpu`.
    ///
    /// Not `conflicts_with("gpu")`: clap treats env-provided values as present,
    /// so setting both `ORSIKTOP_GPU` and `ORSIKTOP_GPU_INDEX` would make every
    /// invocation fail. `--gpu` simply takes precedence below.
    #[arg(long, env = "ORSIKTOP_GPU_INDEX")]
    gpu_index: Option<u32>,

    /// GPU telemetry of a remote inference host, for this run: an SSH login
    /// that runs `nvidia-smi` (`ssh://user@host`, key authentication) or a
    /// Prometheus GPU exporter (`http://host:9400`, DCGM or
    /// nvidia_gpu_exporter). Repeatable; used with `gpu_sources` from the
    /// config, never saved. Matched to servers by host; `ssh://alias?host=<address>`
    /// names the server host when the SSH name differs.
    #[arg(long = "gpu-source", value_name = "SOURCE")]
    gpu_sources: Vec<String>,
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            Show
        );
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    // Load and override the runtime settings once, before dispatching, so the
    // TUI and the settings-aware subcommands (`diag`) see exactly the same
    // configuration. Previously the one-off CLI overrides were applied only to
    // the TUI, so `orsiktop --server … diag` silently ignored the override.
    let mut settings = config::load();
    if let Some(server) = args
        .server
        .as_ref()
        .filter(|value| !value.trim().is_empty())
    {
        settings.server = Some(server.clone());
        settings.auto_discovery = false;
    }
    if let Some(interval_ms) = args.interval_ms {
        settings.refresh_ms = interval_ms;
    }
    if let Some(gpu) = args.gpu.as_ref() {
        settings.gpu_selector = GpuSelector::parse(gpu);
    } else if let Some(gpu_index) = args.gpu_index {
        settings.gpu_selector = GpuSelector::Index(gpu_index);
    }
    settings = settings.sanitized();
    // Remote GPU sources for this run: the saved ones plus `--gpu-source`.
    // The CLI ones stay out of `settings`, so saving the Settings dialog
    // never persists a one-off source.
    let mut gpu_sources = settings.gpu_sources.clone();
    for source in &args.gpu_sources {
        let source = source.trim();
        if !source.is_empty() && !gpu_sources.iter().any(|known| known == source) {
            gpu_sources.push(source.to_string());
        }
    }

    if let Some(command) = args.command.as_ref() {
        return match command {
            Commands::Update => run_updater(),
            Commands::Uninstall { purge } => run_uninstall(*purge),
            Commands::Diag { servers } => diagnostics::run(&settings, *servers, &gpu_sources),
        };
    }

    // A mistyped source would otherwise silently show nothing inside the TUI.
    // Checked only here: `update`/`uninstall` must work with a broken config,
    // and `diag` reports invalid sources itself.
    for raw in &gpu_sources {
        if let Err(err) = remote_gpu::parse_source(raw) {
            return Err(format!("invalid GPU source: {err}").into());
        }
    }

    let resolved = resolve_monitor_target(&settings);
    // The full set of servers to monitor (configured + discovered), and the
    // stable key of the one selected at startup.
    let server_list = collect_server_list(&settings);
    let default_selected = server_key(&resolved.endpoint);

    enable_raw_mode()?;
    let _terminal_guard = TerminalGuard;

    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.hide_cursor()?;

    app::run(
        &mut terminal,
        &resolved.endpoint,
        resolved.identity,
        settings,
        resolved.auto,
        server_list,
        default_selected,
        &gpu_sources,
    )
}

fn sibling_updater(exe: &Path) -> Option<PathBuf> {
    exe.parent()
        .map(|dir| dir.join("orsiktop-update"))
        .filter(|path| path.is_file())
}

fn run_updater() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(windows) {
        let exe = env::current_exe()?;
        let script = exe.with_file_name("orsiktop-update.ps1");
        if !script.is_file() {
            return Err(
                "Keep orsiktop-update.ps1 next to orsiktop.exe from the Windows release ZIP."
                    .into(),
            );
        }
        let powershell =
            PathBuf::from(env::var_os("SystemRoot").ok_or("Windows SystemRoot is unavailable")?)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = Command::new(powershell);
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(script)
            .arg("-Executable")
            .arg(exe)
            .args(["-CurrentVersion", env!("CARGO_PKG_VERSION")]);
        return match run_updater_command(command) {
            Ok(()) => Ok(()),
            Err(UpdaterError::NotFound) => Err("Windows PowerShell was not found.".into()),
            Err(UpdaterError::TimedOut) => Err("Windows OrsikTop updater timed out.".into()),
            Err(UpdaterError::Failed(message)) => Err(message.into()),
        };
    }
    // Never fall back to PATH: a same-named binary earlier on PATH would be
    // executed with the user's privileges.
    let Some(path) = env::current_exe()
        .ok()
        .and_then(|exe| sibling_updater(&exe))
    else {
        return Err(format!(
            "orsiktop-update was not found next to the running binary. Self-update is available for standalone installations created by the OrsikTop installer. If you installed OrsikTop with Cargo, update it with:\n{CARGO_UPDATE_COMMAND}"
        )
        .into());
    };

    match run_updater_command(Command::new(path)) {
        Ok(()) => Ok(()),
        Err(UpdaterError::NotFound) => Err(format!(
            "orsiktop-update was not found next to the running binary. Self-update is available for standalone installations created by the OrsikTop installer. If you installed OrsikTop with Cargo, update it with:\n{CARGO_UPDATE_COMMAND}"
        )
        .into()),
        Err(UpdaterError::TimedOut) => Err(format!(
            "orsiktop-update did not finish within {} s and was terminated.",
            UPDATER_TIMEOUT_MS / 1_000
        )
        .into()),
        Err(UpdaterError::Failed(message)) => Err(message.into()),
    }
}

fn run_updater_command(mut command: Command) -> Result<(), UpdaterError> {
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            UpdaterError::NotFound
        } else {
            UpdaterError::Failed(error.to_string())
        }
    })?;
    wait_for_child(
        &mut child,
        Duration::from_millis(UPDATER_TIMEOUT_MS),
        Duration::from_millis(100),
    )
}

enum UpdaterError {
    NotFound,
    TimedOut,
    Failed(String),
}

/// Waits for `child` to exit, polling with `try_wait` against a `timeout`
/// deadline and sleeping `poll` between polls. On deadline expiry the child
/// is killed (and reaped) and `TimedOut` is returned, so a hung updater can
/// never hang the caller. `poll` is a parameter (not a constant) so tests can
/// drive the deadline with a short timeout and a short poll interval.
fn wait_for_child(
    child: &mut Child,
    timeout: Duration,
    poll: Duration,
) -> Result<(), UpdaterError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(UpdaterError::Failed(format!(
                        "OrsikTop updater exited with status {status}"
                    )))
                };
            }
            Ok(None) => {}
            Err(error) => return Err(UpdaterError::Failed(error.to_string())),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(UpdaterError::TimedOut);
        }
        thread::sleep(poll);
    }
}

fn run_uninstall(purge: bool) -> Result<(), Box<dyn std::error::Error>> {
    let exe = env::current_exe()
        .map_err(|error| format!("could not determine the running binary: {error}"))?;
    let dir = exe
        .parent()
        .ok_or("could not determine the installation directory")?;

    let cargo_install = is_cargo_install_dir(dir);
    let mut lines = Vec::new();

    if cfg!(windows) {
        lines.push(
            "Close OrsikTop and delete orsiktop.exe to remove the portable installation."
                .to_string(),
        );
    } else if cargo_install {
        lines.push(
            "OrsikTop was installed with Cargo, so the binaries were left in place. Remove it with:"
                .to_string(),
        );
        lines.push("cargo uninstall orsiktop".to_string());
    } else {
        for entry in uninstall_entries(dir) {
            match entry {
                InstallEntry::Regular(path) => {
                    fs::remove_file(&path)
                        .map_err(|error| format!("failed to remove {}: {error}", path.display()))?;
                    lines.push(format!("removed {}", path.display()));
                }
                InstallEntry::Symlink(path) => {
                    lines.push(format!("skipped {} (symlink; not removed)", path.display()));
                }
            }
        }
    }

    if let Some(config_dir) = config::config_dir() {
        if purge {
            match fs::remove_dir_all(&config_dir) {
                Ok(()) => lines.push(format!("removed {}", config_dir.display())),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(
                        format!("failed to remove {}: {error}", config_dir.display()).into(),
                    )
                }
            }
        } else if config_dir.is_dir() {
            lines.push(format!(
                "kept config at {} (remove it with: orsiktop uninstall --purge)",
                config_dir.display()
            ));
        }
    }

    if lines.is_empty() {
        lines.push("no OrsikTop binaries found; nothing to remove".to_string());
    }
    println!("{}", lines.join("\n"));
    Ok(())
}

fn is_cargo_install_dir(dir: &Path) -> bool {
    let cargo_home = std::env::var_os("CARGO_HOME").filter(|value| !value.is_empty());
    is_cargo_bin_dir(dir, cargo_home.as_deref().map(Path::new))
}

/// `dir` is Cargo's install directory: `$CARGO_HOME/bin` when `CARGO_HOME` is
/// set, otherwise (and as a fallback) the default `~/.cargo/bin`.
fn is_cargo_bin_dir(dir: &Path, cargo_home: Option<&Path>) -> bool {
    if dir.file_name().is_none_or(|name| name != "bin") {
        return false;
    }
    let Some(parent) = dir.parent() else {
        return false;
    };
    parent.file_name().is_some_and(|name| name == ".cargo")
        || cargo_home.is_some_and(|home| same_dir(parent, home))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InstallEntry {
    Regular(PathBuf),
    Symlink(PathBuf),
}

/// Install-directory entries that `run_uninstall` may act on, classified by
/// `symlink_metadata` instead of `is_file()`: `is_file()` follows symlinks, so
/// a manipulated install directory would report a link to some file elsewhere
/// as a plain install binary. Deletion is decided on the entry itself — a
/// symlink is reported and skipped, never followed.
fn uninstall_entries(dir: &Path) -> Vec<InstallEntry> {
    ["orsiktop", "orsiktop-update"]
        .into_iter()
        .filter_map(|name| {
            let path = dir.join(name);
            let metadata = fs::symlink_metadata(&path).ok()?;
            if metadata.file_type().is_symlink() {
                Some(InstallEntry::Symlink(path))
            } else if metadata.file_type().is_file() {
                Some(InstallEntry::Regular(path))
            } else {
                None
            }
        })
        .collect()
}

/// The resolved monitor target: the endpoint to poll, the local process PID
/// behind it (when it was produced by a discovered llama server) and whether
/// auto-discovery produced it.
///
/// The three fields change independently — a stable endpoint can still get a
/// new PID (server restart on the same port), and the origin can flip while
/// the endpoint stays the same (auto ↔ manual). Callers must therefore
/// compare them separately instead of keying everything off the URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedServer {
    pub endpoint: String,
    /// Stable identity (PID + process start time) of the local server behind
    /// `endpoint`; `None` for configured/remote endpoints and when the
    /// identity cannot be read. Never a bare PID, so a reused PID cannot be
    /// mistaken for the earlier server.
    pub identity: Option<domain::LocalServerIdentity>,
    pub auto: bool,
}

/// Resolve the endpoint to monitor, its local process PID and whether
/// auto-discovery produced it, with a single `/proc` scan.
pub(crate) fn resolve_monitor_target(settings: &config::AppConfig) -> ResolvedServer {
    resolve_monitor_target_with(&system::RealSys, settings)
}

/// Fixture-testable [`resolve_monitor_target`]: every filesystem read goes
/// through `sys`.
///
/// Selection follows the documented order: a discovered local server wins
/// (lowest port, never by PID), else the configured endpoint, else the
/// default. [`ResolvedServer::auto`] is true only when auto-discovery is on
/// *and* a local server process is currently running; the PID is `None` for
/// configured/remote endpoints, so a manual URL never gains a local GPU
/// attribution by guessing.
pub(crate) fn resolve_monitor_target_with<S: system::Sys>(
    sys: &S,
    settings: &config::AppConfig,
) -> ResolvedServer {
    let candidates =
        discovery_llm::collect_candidates(sys, settings.auto_discovery, settings.server.as_deref());
    let endpoint = discovery_llm::select_endpoint(&candidates, DEFAULT_SERVER);
    let identity = discovery_llm::selected_endpoint_server(&candidates, &endpoint);
    let auto = settings.auto_discovery
        && candidates.iter().any(|candidate| {
            matches!(
                candidate.source,
                discovery_llm::ServerSource::Process { .. }
            )
        });
    ResolvedServer {
        endpoint,
        identity,
        auto,
    }
}

/// The endpoints to monitor, plus any that exceed the monitoring cap and are
/// therefore NOT polled. `overflow` is surfaced in the UI/selector so a
/// configured endpoint past [`MAX_MONITORED_SERVERS`] is never silently
/// dropped.
pub(crate) struct ServerList {
    pub monitored: Vec<ServerSpec>,
    pub overflow: Vec<ServerSpec>,
}

/// The full set of endpoints to monitor, as `(stable key, endpoint)`.
///
/// Order is deterministic: the configured primary (`server=`), then configured
/// extras (`servers=`), then locally discovered processes (only when
/// auto-discovery is on). Entries are de-duplicated by stable identity and the
/// whole set is capped at [`MAX_MONITORED_SERVERS`]. No network scanning is
/// performed: discovery only reads local `/proc` process arguments.
pub(crate) fn collect_server_list(settings: &config::AppConfig) -> ServerList {
    collect_server_list_with(&system::RealSys, settings)
}

/// Fixture-testable [`collect_server_list`].
pub(crate) fn collect_server_list_with<S: system::Sys>(
    sys: &S,
    settings: &config::AppConfig,
) -> ServerList {
    let mut out: Vec<ServerSpec> = Vec::new();
    if let Some(server) = settings.server.as_deref() {
        push_server(&mut out, server, None);
    }
    for server in &settings.servers {
        push_server(&mut out, server, None);
    }
    if settings.auto_discovery {
        for candidate in discovery_llm::collect_candidates(sys, true, settings.server.as_deref()) {
            let identity = match candidate.source {
                ServerSource::Process { pid } => candidate
                    .start_time
                    .map(|start_time| LocalServerIdentity { pid, start_time }),
                ServerSource::Configured => None,
            };
            push_server(&mut out, &candidate.endpoint, identity);
        }
    }
    if out.is_empty() {
        push_server(&mut out, DEFAULT_SERVER, None);
    }
    // Configured endpoints come first (primary, then extras), so the cap only
    // truncates the tail — discovered servers first, then configured extras
    // beyond the cap. Everything past the cap is returned as `overflow` and
    // surfaced, never silently dropped.
    let overflow = if out.len() > MAX_MONITORED_SERVERS {
        out.split_off(MAX_MONITORED_SERVERS)
    } else {
        Vec::new()
    };
    ServerList {
        monitored: out,
        overflow,
    }
}

/// Add an endpoint under its stable key, or merge into an existing entry.
///
/// The first occurrence wins for the endpoint (configured priority), but a
/// later duplicate that carries a verified local process identity adopts it
/// when the existing entry has none — so a pinned `server=` that is also
/// auto-discovered still gets its GPU association.
fn push_server(out: &mut Vec<ServerSpec>, endpoint: &str, identity: Option<LocalServerIdentity>) {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = server_key(trimmed);
    if let Some(existing) = out.iter_mut().find(|spec| spec.key == key) {
        if existing.identity.is_none() && identity.is_some() {
            existing.identity = identity;
        }
        return;
    }
    out.push(ServerSpec {
        key,
        endpoint: trimmed.to_string(),
        identity,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::FixtureSys;

    fn cmdline(parts: &[&str]) -> String {
        parts.join("\0")
    }

    /// A fixture with one `llama-server` per `(pid, port)` pair. Each process
    /// gets a distinct start time so the identity is fully populated.
    fn llama_fixture(servers: &[(u32, u16)]) -> FixtureSys {
        let mut sys = FixtureSys::default();
        for (pid, port) in servers {
            sys.dir_entry("/proc", &pid.to_string(), false, false);
            sys.file(
                &format!("/proc/{pid}/cmdline"),
                cmdline(&["/usr/bin/llama-server", "--port", &port.to_string()]),
            );
            let start_time = u64::from(*pid) * 1_000;
            sys.file(
                &format!("/proc/{pid}/stat"),
                format!(
                    "{pid} (llama-server) S 1 {pid} {pid} 0 -1 4194560 100 0 0 0 5 5 5 0 20 0 \
                     1 0 {start_time} 12345 678 90"
                ),
            );
        }
        sys
    }

    fn identity(pid: u32, start_time: u64) -> domain::LocalServerIdentity {
        domain::LocalServerIdentity { pid, start_time }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("orsiktop-main-test-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn manual_server_is_used_when_auto_discovery_is_disabled() {
        let settings = config::AppConfig {
            server: Some("http://10.0.0.5:8080".to_string()),
            auto_discovery: false,
            ..config::AppConfig::default()
        };
        // Even with a local server running on the same URL, a manual endpoint
        // gets no local PID (no GPU attribution by guessing).
        let sys = llama_fixture(&[(5000, 8080)]);
        let resolved = resolve_monitor_target_with(&sys, &settings);
        assert_eq!(resolved.endpoint, "http://10.0.0.5:8080");
        assert_eq!(resolved.identity, None);
        assert!(!resolved.auto);
    }

    #[test]
    fn auto_discovery_reports_endpoint_pid_and_origin_independently() {
        let settings = config::AppConfig {
            auto_discovery: true,
            ..config::AppConfig::default()
        };

        // A restart on the same port keeps the endpoint but changes the
        // identity (new PID here; a reused PID would carry a new start time).
        let first = resolve_monitor_target_with(&llama_fixture(&[(5000, 8081)]), &settings);
        assert_eq!(first.endpoint, "http://127.0.0.1:8081");
        assert_eq!(first.identity, Some(identity(5000, 5_000_000)));
        assert!(first.auto);

        let restarted = resolve_monitor_target_with(&llama_fixture(&[(6000, 8081)]), &settings);
        assert_eq!(restarted.endpoint, first.endpoint);
        assert_eq!(restarted.identity, Some(identity(6000, 6_000_000)));
        assert!(restarted.auto);

        // The server disappearing clears the identity and the auto origin,
        // falling back to the configured server (or the default).
        let gone = resolve_monitor_target_with(&llama_fixture(&[]), &settings);
        assert_eq!(gone.endpoint, DEFAULT_SERVER);
        assert_eq!(gone.identity, None);
        assert!(!gone.auto);

        // Enabling auto with the same URL the manual config used picks up the
        // running process: same endpoint, PID appears, origin flips.
        let manual = config::AppConfig {
            server: Some("http://127.0.0.1:8081".to_string()),
            auto_discovery: false,
            ..config::AppConfig::default()
        };
        let manual_target = resolve_monitor_target_with(&llama_fixture(&[(5000, 8081)]), &manual);
        assert_eq!(manual_target.endpoint, "http://127.0.0.1:8081");
        assert_eq!(manual_target.identity, None);
        assert!(!manual_target.auto);

        let auto_target = resolve_monitor_target_with(&llama_fixture(&[(5000, 8081)]), &settings);
        assert_eq!(auto_target.endpoint, manual_target.endpoint);
        assert_eq!(auto_target.identity, Some(identity(5000, 5_000_000)));
        assert!(auto_target.auto);
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_entries_only_lists_regular_binaries_and_classifies_symlinks() {
        let dir = unique_temp_dir("uninstall-entries");
        let outside = unique_temp_dir("uninstall-target");
        let main_bin = dir.join("orsiktop");
        let updater = dir.join("orsiktop-update");
        let unrelated = dir.join("llama-server");
        fs::write(&main_bin, b"binary").unwrap();
        fs::write(&unrelated, b"binary").unwrap();

        assert_eq!(
            uninstall_entries(&dir),
            vec![InstallEntry::Regular(main_bin.clone())]
        );

        fs::write(&updater, b"binary").unwrap();
        assert_eq!(
            uninstall_entries(&dir),
            vec![
                InstallEntry::Regular(main_bin.clone()),
                InstallEntry::Regular(updater.clone())
            ]
        );

        // The link is classified as the entry itself, not as what it points at:
        // a manipulated install directory reports a symlink so `run_uninstall`
        // skips it, and the target outside the install directory stays intact.
        fs::remove_file(&updater).unwrap();
        fs::write(outside.join("victim"), b"unrelated").unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), &updater).unwrap();
        assert_eq!(
            uninstall_entries(&dir),
            vec![
                InstallEntry::Regular(main_bin.clone()),
                InstallEntry::Symlink(updater.clone())
            ]
        );
        assert!(outside.join("victim").is_file());

        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn cargo_install_dir_is_recognized() {
        let cargo_dir = Path::new("/home/user/.cargo/bin");
        let other_dir = Path::new("/home/user/.local/bin");
        assert!(is_cargo_bin_dir(cargo_dir, None));
        assert!(!is_cargo_bin_dir(other_dir, None));
    }

    #[test]
    fn custom_cargo_home_is_recognized() {
        let home = Path::new("/opt/rust/cargo");
        assert!(is_cargo_bin_dir(
            Path::new("/opt/rust/cargo/bin"),
            Some(home)
        ));
        assert!(is_cargo_bin_dir(
            Path::new("/home/user/.cargo/bin"),
            Some(home)
        ));
        assert!(!is_cargo_bin_dir(Path::new("/opt/rust/cargo"), Some(home)));
        assert!(!is_cargo_bin_dir(Path::new("/usr/local/bin"), Some(home)));
    }

    #[cfg(unix)]
    #[test]
    fn updater_wait_times_out_a_hung_process() {
        // A process that outlives the deadline must be killed and reported
        // as TimedOut, not hang the caller. 30 ms is far longer than the
        // 10 ms poll, so the loop has time to observe the deadline.
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let result = wait_for_child(
            &mut child,
            Duration::from_millis(30),
            Duration::from_millis(10),
        );
        assert!(matches!(result, Err(UpdaterError::TimedOut)));
        // The child must be reaped (wait() returns Some after kill), proving
        // it was actually killed and not just abandoned.
        assert!(child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn updater_wait_returns_failure_for_nonzero_exit() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("exit 3")
            .spawn()
            .expect("spawn sh");
        let result = wait_for_child(
            &mut child,
            Duration::from_millis(5_000),
            Duration::from_millis(10),
        );
        assert!(matches!(result, Err(UpdaterError::Failed(message)) if message.contains("3")));
    }

    #[test]
    fn sibling_updater_is_resolved_only_next_to_the_binary() {
        let dir = unique_temp_dir("sibling-updater");
        let exe = dir.join("orsiktop");
        fs::write(&exe, b"binary").unwrap();
        assert_eq!(sibling_updater(&exe), None);

        let updater = dir.join("orsiktop-update");
        fs::write(&updater, b"updater").unwrap();
        assert_eq!(sibling_updater(&exe), Some(updater));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn updater_wait_missing_binary_is_not_found() {
        let result = run_updater_command(Command::new("definitely-not-a-real-updater-binary"));
        assert!(matches!(result, Err(UpdaterError::NotFound)));
    }

    #[test]
    fn collect_server_list_orders_and_dedups_configured_endpoints() {
        let settings = config::AppConfig {
            server: Some("http://a:1".to_string()),
            servers: vec!["http://a:1/".to_string(), "http://b:2".to_string()],
            auto_discovery: false,
            ..config::AppConfig::default()
        };
        let list = collect_server_list_with(&FixtureSys::default(), &settings);
        let endpoints: Vec<&str> = list
            .monitored
            .iter()
            .map(|spec| spec.endpoint.as_str())
            .collect();
        // The primary comes first; the trailing-slash duplicate collapses; the
        // extra endpoint is kept.
        assert_eq!(endpoints, vec!["http://a:1", "http://b:2"]);
    }

    #[test]
    fn collect_server_list_adds_discovered_servers_when_auto() {
        let sys = llama_fixture(&[(5000, 8081), (6000, 8082)]);
        let settings = config::AppConfig {
            auto_discovery: true,
            ..config::AppConfig::default()
        };
        let list = collect_server_list_with(&sys, &settings);
        assert!(
            list.monitored
                .iter()
                .any(|spec| spec.endpoint == "http://127.0.0.1:8081"),
            "{:?}",
            list.monitored
        );
        assert!(
            list.monitored
                .iter()
                .any(|spec| spec.endpoint == "http://127.0.0.1:8082"),
            "{:?}",
            list.monitored
        );
        let keys: std::collections::HashSet<&String> =
            list.monitored.iter().map(|spec| &spec.key).collect();
        assert_eq!(keys.len(), list.monitored.len(), "keys must be unique");
        // Discovered servers carry their process identity so a same-port restart
        // can be detected.
        assert!(
            list.monitored.iter().all(|spec| spec.identity.is_some()),
            "{:?}",
            list.monitored
        );
    }

    #[test]
    fn configured_endpoint_adopts_a_discovered_identity() {
        // `server=` pins a local endpoint that is also auto-discovered with a
        // process identity: the merged entry keeps the configured endpoint but
        // adopts the discovered identity so GPU attribution still works.
        let settings = config::AppConfig {
            server: Some("http://127.0.0.1:8081".to_string()),
            auto_discovery: true,
            ..config::AppConfig::default()
        };
        let sys = llama_fixture(&[(5000, 8081)]);
        let list = collect_server_list_with(&sys, &settings);
        assert_eq!(list.monitored.len(), 1, "duplicate endpoint is merged");
        assert_eq!(list.monitored[0].endpoint, "http://127.0.0.1:8081");
        assert!(
            list.monitored[0].identity.is_some(),
            "the discovered identity must be adopted: {:?}",
            list.monitored[0]
        );
    }

    #[test]
    fn collect_server_list_reports_overflow_beyond_the_cap() {
        // 17 unique configured endpoints -> 16 monitored, 1 reported as
        // overflow (never silently dropped). Configured order is preserved.
        let servers: Vec<String> = (0..17u16).map(|i| format!("http://host{i}:1")).collect();
        let settings = config::AppConfig {
            servers,
            auto_discovery: false,
            ..config::AppConfig::default()
        };
        let list = collect_server_list_with(&FixtureSys::default(), &settings);
        assert_eq!(list.monitored.len(), crate::domain::MAX_MONITORED_SERVERS);
        assert_eq!(list.overflow.len(), 1);
        assert_eq!(list.overflow[0].endpoint, "http://host16:1");
        assert!(!list
            .monitored
            .iter()
            .any(|spec| spec.key == list.overflow[0].key));
    }

    #[test]
    fn configured_endpoints_outrank_discovery_at_the_cap() {
        // 16 configured endpoints fill the cap, so a discovered server is
        // reported as overflow rather than evicting a configured one.
        let servers: Vec<String> = (0..16u16).map(|i| format!("http://host{i}:1")).collect();
        let settings = config::AppConfig {
            servers,
            auto_discovery: true,
            ..config::AppConfig::default()
        };
        let sys = llama_fixture(&[(5000, 8081)]);
        let list = collect_server_list_with(&sys, &settings);
        assert_eq!(list.monitored.len(), 16);
        assert!(list
            .monitored
            .iter()
            .all(|spec| spec.endpoint.starts_with("http://host")));
        assert!(list
            .overflow
            .iter()
            .any(|spec| spec.endpoint == "http://127.0.0.1:8081"));
    }

    #[test]
    fn collect_server_list_falls_back_to_default() {
        let settings = config::AppConfig {
            auto_discovery: false,
            ..config::AppConfig::default()
        };
        let list = collect_server_list_with(&FixtureSys::default(), &settings);
        assert_eq!(list.monitored.len(), 1);
        assert_eq!(list.monitored[0].endpoint, DEFAULT_SERVER);
    }
}
