//! Workers for remote GPU sources: one thread per configured source.
//!
//! An SSH source keeps one `ssh … nvidia-smi -lms N` process running and
//! reads its streamed CSV lines; when the connection drops it is restarted
//! with a growing back-off. An exporter source is polled over HTTP on the
//! refresh cadence. Both publish [`RemoteGpuUpdate`]s to the app loop and
//! check for shutdown regularly (SSH is killed; HTTP has a bounded timeout).

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::remote_gpu::{
    parse_exporter, ssh_args, RemoteGpuSource, RemoteGpuUpdate, SmiBatcher, SourceKind,
};

const BACKOFF_MIN: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Longest exporter response read; a GPU exporter page is a few hundred KB
/// at most even with per-process series.
const MAX_EXPORTER_BYTES: u64 = 4 * 1024 * 1024;
/// Longest error text kept from `ssh`/`nvidia-smi` output.
const MAX_ERROR_CHARS: usize = 160;
const MAX_SSH_LINE_BYTES: u64 = 8192;
const SSH_LINE_QUEUE: usize = 64;
type UpdateSender = super::SnapshotSender<(Instant, RemoteGpuUpdate)>;

fn publish(tx: &UpdateSender, update: RemoteGpuUpdate) -> bool {
    tx.send_latest((Instant::now(), update)).is_ok()
}

/// Never allocate an unbounded line from an external SSH process. An
/// oversized line terminates the reader and triggers a stream reconnect.
fn read_ssh_line(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let len = reader
        .take(MAX_SSH_LINE_BYTES + 1)
        .read_until(b'\n', &mut bytes)?;
    if len == 0 {
        return Ok(None);
    }
    if len as u64 > MAX_SSH_LINE_BYTES {
        return Err(std::io::Error::other("SSH line exceeds limit"));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn read_probe_output(reader: impl Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_EXPORTER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_EXPORTER_BYTES {
        return Err(std::io::Error::other("SSH output exceeds limit"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Start one worker per source.
pub(super) fn spawn_remote_gpu_workers(
    sources: &[RemoteGpuSource],
    refresh_ms: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    tx: UpdateSender,
) -> Vec<thread::JoinHandle<()>> {
    sources
        .iter()
        .cloned()
        .filter_map(|source| {
            let refresh_ms = Arc::clone(&refresh_ms);
            let stop = Arc::clone(&stop);
            let worker_tx = tx.clone();
            let key = source.key.clone();
            let spawned = thread::Builder::new()
                .name("remote-gpu".to_string())
                .spawn(move || match source.kind.clone() {
                    SourceKind::Ssh { destination, port } => run_ssh(
                        &source.key,
                        &destination,
                        port,
                        &refresh_ms,
                        &stop,
                        &worker_tx,
                    ),
                    SourceKind::Exporter { url } => {
                        run_exporter(&source.key, &url, &refresh_ms, &stop, &worker_tx)
                    }
                });
            report_worker_spawn(spawned, key, &tx)
        })
        .collect()
}

/// A failed thread start cannot be retried by that worker. Publish its
/// failure instead of leaving the corresponding host stuck at "connecting".
fn report_worker_spawn(
    spawned: std::io::Result<thread::JoinHandle<()>>,
    key: String,
    tx: &UpdateSender,
) -> Option<thread::JoinHandle<()>> {
    match spawned {
        Ok(worker) => Some(worker),
        Err(err) => {
            let _ = publish(
                tx,
                RemoteGpuUpdate {
                    key,
                    gpus: Vec::new(),
                    error: truncate(&format!("cannot start remote GPU worker: {err}")),
                },
            );
            None
        }
    }
}

/// Sleep up to `duration`, waking early on `stop`. Returns true when stopped.
fn sleep_unless_stopped(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        thread::sleep(
            Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    stop.load(Ordering::Relaxed)
}

fn interval(refresh_ms: &AtomicU64) -> Duration {
    Duration::from_millis(refresh_ms.load(Ordering::Relaxed).clamp(250, 10_000))
}

fn truncate(text: &str) -> String {
    crate::redact::sanitize_display_text(
        &crate::redact::redact_urls(text.trim()),
        MAX_ERROR_CHARS - 1,
    )
}

fn run_exporter(
    key: &str,
    url: &str,
    refresh_ms: &AtomicU64,
    stop: &AtomicBool,
    tx: &UpdateSender,
) {
    let client = match reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_millis(1_500))
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            let _ = publish(
                tx,
                RemoteGpuUpdate {
                    key: key.to_string(),
                    gpus: Vec::new(),
                    error: truncate(&format!("HTTP client: {err}")),
                },
            );
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        let update = match fetch_exporter(&client, url) {
            Ok(gpus) => RemoteGpuUpdate {
                key: key.to_string(),
                gpus,
                error: String::new(),
            },
            Err(error) => RemoteGpuUpdate {
                key: key.to_string(),
                gpus: Vec::new(),
                error,
            },
        };
        if !publish(tx, update) {
            return;
        }
        let wait = interval(refresh_ms).saturating_sub(started.elapsed());
        if sleep_unless_stopped(stop, wait) {
            return;
        }
    }
}

fn fetch_exporter(
    client: &reqwest::blocking::Client,
    url: &str,
) -> Result<Vec<crate::domain::GpuStats>, String> {
    let response = client
        .get(url)
        .send()
        .map_err(|err| truncate(&crate::redact::describe_reqwest_error(err)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("exporter answered HTTP {}", status.as_u16()));
    }
    let mut body = Vec::new();
    response
        .take(MAX_EXPORTER_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|err| truncate(&err.to_string()))?;
    if body.len() as u64 > MAX_EXPORTER_BYTES {
        return Err(format!(
            "exporter response exceeded {MAX_EXPORTER_BYTES} bytes"
        ));
    }
    let gpus = parse_exporter(&String::from_utf8_lossy(&body));
    if gpus.is_empty() {
        return Err("no GPU metrics (DCGM_FI_DEV_* or nvidia_smi_*) in response".to_string());
    }
    Ok(gpus)
}

/// `ssh` without a console window on Windows, so it can never touch the
/// TUI's console mode.
fn ssh_command(args: &[String]) -> Command {
    let mut command = Command::new("ssh");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn run_ssh(
    key: &str,
    destination: &str,
    port: Option<u16>,
    refresh_ms: &AtomicU64,
    stop: &AtomicBool,
    tx: &UpdateSender,
) {
    run_ssh_with(key, destination, port, refresh_ms, stop, tx, |args| {
        ssh_command(args).spawn()
    });
}

// Keep process creation injectable so tests can exercise the real stream
// lifecycle without changing global PATH or connecting to an SSH host.
fn run_ssh_with(
    key: &str,
    destination: &str,
    port: Option<u16>,
    refresh_ms: &AtomicU64,
    stop: &AtomicBool,
    tx: &UpdateSender,
    mut spawn_child: impl FnMut(&[String]) -> std::io::Result<Child>,
) {
    let send_error = |error: String| {
        publish(
            tx,
            RemoteGpuUpdate {
                key: key.to_string(),
                gpus: Vec::new(),
                error,
            },
        )
    };
    let mut backoff = BACKOFF_MIN;
    while !stop.load(Ordering::Relaxed) {
        // `nvidia-smi -lms` gets its interval once; a refresh change restarts
        // the stream so samples keep arriving at the cadence the stale limit
        // in the app loop expects.
        let stream_interval = interval(refresh_ms);
        let args = ssh_args(destination, port, Some(stream_interval.as_millis() as u64));
        let mut child = match spawn_child(&args) {
            Ok(child) => child,
            Err(err) => {
                if !send_error(truncate(&format!("cannot start ssh: {err}"))) {
                    return;
                }
                if sleep_unless_stopped(stop, backoff) {
                    return;
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
                continue;
            }
        };

        // Last non-empty stderr line (e.g. `Permission denied (publickey)`).
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_reader = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            thread::spawn(move || {
                let mut reader = BufReader::new(stderr);
                while let Ok(Some(line)) = read_ssh_line(&mut reader) {
                    if !line.trim().is_empty() {
                        *tail.lock().unwrap_or_else(|e| e.into_inner()) = truncate(&line);
                    }
                }
            })
        });
        let (line_tx, line_rx) = mpsc::sync_channel::<String>(SSH_LINE_QUEUE);
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(line)) = read_ssh_line(&mut reader) {
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }

        let mut batcher = SmiBatcher::default();
        // Last stdout line that was not GPU data (`NVIDIA-SMI has failed…`).
        let mut stdout_noise = String::new();
        let mut restart = false;
        let mut last_sample = Instant::now();
        let stale_after = (stream_interval * 5).max(Duration::from_secs(15));
        loop {
            if stop.load(Ordering::Relaxed) {
                stop_child(&mut child);
                return;
            }
            if interval(refresh_ms) != stream_interval {
                restart = true;
                break;
            }
            if last_sample.elapsed() >= stale_after {
                stdout_noise = "no complete GPU sample before timeout".to_string();
                break;
            }
            match line_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => match batcher.push_line(&line) {
                    Some(gpus) => {
                        backoff = BACKOFF_MIN;
                        last_sample = Instant::now();
                        let update = RemoteGpuUpdate {
                            key: key.to_string(),
                            gpus,
                            error: String::new(),
                        };
                        if !publish(tx, update) {
                            stop_child(&mut child);
                            return;
                        }
                    }
                    None => {
                        if crate::remote_gpu::parse_nvidia_smi_line(&line).is_none()
                            && !line.trim().is_empty()
                        {
                            stdout_noise = truncate(&line);
                        }
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        // stdout EOF does not prove that ssh exited. Never block waiting
        // for an active child or a pipe inherited by a proxy subprocess.
        let status = child.try_wait();
        stop_child(&mut child);
        drop(line_rx);
        if let Some(reader) = stderr_reader.filter(|reader| reader.is_finished()) {
            let _ = reader.join();
        }
        if restart {
            continue;
        }

        let tail = stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let error = if !tail.is_empty() {
            tail
        } else if !stdout_noise.is_empty() {
            stdout_noise
        } else {
            match status {
                Ok(Some(status)) => format!("ssh exited ({status})"),
                Ok(None) => "ssh stream closed".to_string(),
                Err(err) => truncate(&format!("ssh failed: {err}")),
            }
        };
        if !send_error(error) {
            return;
        }
        if sleep_unless_stopped(stop, backoff) {
            return;
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// One bounded, read-only sample of `source` for `orsiktop diag`.
pub(crate) fn probe_source(
    source: &RemoteGpuSource,
) -> Result<Vec<crate::domain::GpuStats>, String> {
    match &source.kind {
        SourceKind::Exporter { url } => {
            let client = reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_millis(1_500))
                .timeout(Duration::from_secs(3))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| truncate(&format!("HTTP client: {err}")))?;
            fetch_exporter(&client, url)
        }
        SourceKind::Ssh { destination, port } => {
            let mut child = ssh_command(&ssh_args(destination, *port, None))
                .spawn()
                .map_err(|err| truncate(&format!("cannot start ssh: {err}")))?;
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let out_reader = thread::spawn(move || match stdout {
                Some(stdout) => read_probe_output(stdout),
                None => Ok(String::new()),
            });
            let err_reader = thread::spawn(move || match stderr {
                Some(stderr) => read_probe_output(stderr),
                None => Ok(String::new()),
            });
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) if out_reader.is_finished() && err_reader.is_finished() => break,
                    Ok(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                    _ => {
                        stop_child(&mut child);
                        return Err("ssh did not answer within 15 s".to_string());
                    }
                }
            }
            let stdout = out_reader
                .join()
                .map_err(|_| "SSH stdout reader failed".to_string())?
                .map_err(|err| truncate(&err.to_string()))?;
            let stderr = err_reader
                .join()
                .map_err(|_| "SSH stderr reader failed".to_string())?
                .map_err(|err| truncate(&err.to_string()))?;
            let mut batcher = SmiBatcher::default();
            let mut gpus = Vec::new();
            for line in stdout.lines() {
                if let Some(batch) = batcher.push_line(line) {
                    gpus = batch;
                }
            }
            if !gpus.is_empty() {
                return Ok(gpus);
            }
            let last_line = |text: &str| {
                text.lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .map(truncate)
            };
            let reason = last_line(&stderr)
                .or_else(|| last_line(&stdout))
                .unwrap_or_else(|| "no output from nvidia-smi".to_string());
            Err(reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::TcpListener;

    /// Serve `body` once on a loopback port.
    fn serve_once(body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    fn client() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap()
    }

    #[test]
    fn failed_remote_worker_spawn_publishes_an_error() {
        let (tx, rx) = crate::app::snapshot_channel(2);
        let result = report_worker_spawn(
            Err(std::io::Error::other("thread unavailable")),
            "source-key".to_string(),
            &tx,
        );
        assert!(result.is_none());
        let (_, update) = rx.try_recv().unwrap();
        assert_eq!(update.key, "source-key");
        assert!(update.gpus.is_empty());
        assert!(update.error.contains("thread unavailable"));
    }

    #[test]
    fn exporter_fetch_parses_gpu_rows() {
        let port = serve_once(
            "DCGM_FI_DEV_FB_USED{gpu=\"0\",UUID=\"GPU-a\",modelName=\"RTX\"} 1000\n\
             DCGM_FI_DEV_FB_FREE{gpu=\"0\",UUID=\"GPU-a\",modelName=\"RTX\"} 3000\n",
        );
        let gpus = fetch_exporter(&client(), &format!("http://127.0.0.1:{port}/metrics")).unwrap();
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].memory_total_mib, Some(4000.0));
    }

    #[test]
    fn exporter_fetch_reports_non_gpu_pages() {
        let port = serve_once("node_load1 1\n");
        let err =
            fetch_exporter(&client(), &format!("http://127.0.0.1:{port}/metrics")).unwrap_err();
        assert!(err.contains("no GPU metrics"));
    }

    /// Exercise the actual polling worker and app-side state through an
    /// outage, a malformed response, a fresh sample and bounded shutdown.
    #[test]
    fn exporter_worker_recovers_after_errors_and_expires_silent_data() {
        let mock = crate::testutil::spawn_backend(|path, n| {
            assert_eq!(path, "/metrics");
            let body = |used| {
                format!(
                    "DCGM_FI_DEV_FB_USED{{gpu=\"0\",UUID=\"GPU-a\"}} {used}\n\
                     DCGM_FI_DEV_FB_FREE{{gpu=\"0\",UUID=\"GPU-a\"}} 3000\n"
                )
            };
            match n {
                0 => (200, "text/plain", body(1000)),
                1 => (503, "text/plain", "unavailable".into()),
                2 => (200, "text/plain", "node_load1 1\n".into()),
                _ => (200, "text/plain", body(2000)),
            }
        });
        let source = crate::remote_gpu::parse_source(mock.base()).unwrap();
        let mut host = crate::remote_gpu::RemoteGpuHost::new(&source);
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = crate::app::snapshot_channel(16);
        let workers = spawn_remote_gpu_workers(
            std::slice::from_ref(&source),
            Arc::new(AtomicU64::new(250)),
            Arc::clone(&stop),
            tx,
        );

        // Always stop/join the worker before asserting on received updates.
        let updates: Vec<_> = (0..4)
            .map(|_| rx.recv_timeout(Duration::from_secs(3)))
            .collect();
        stop.store(true, Ordering::Relaxed);
        assert_eq!(workers.len(), 1);
        for worker in workers {
            super::super::join_bounded(worker, "exporter test", Duration::from_secs(4)).unwrap();
        }

        let mut updates = updates.into_iter().map(Result::unwrap);
        let (first_at, first) = updates.next().unwrap();
        assert_eq!(first.key, source.key);
        host.apply(first, first_at);
        assert!(host.is_live());
        assert_eq!(host.gpus[0].memory_used_mib, Some(1000.0));

        let (error_at, error) = updates.next().unwrap();
        assert_eq!(error.key, source.key);
        host.apply(error, error_at);
        assert!(!host.is_live());
        assert!(host.gpus.is_empty());
        assert!(host.error.contains("HTTP 503"));
        assert_eq!(host.updated, Some(first_at));

        let (malformed_at, malformed) = updates.next().unwrap();
        host.apply(malformed, malformed_at);
        assert!(!host.is_live());
        assert!(host.error.contains("no GPU metrics"));
        assert_eq!(host.updated, Some(first_at));

        let (fresh_at, fresh) = updates.next().unwrap();
        assert_eq!(fresh.key, source.key);
        assert!(fresh_at > first_at);
        host.apply(fresh, fresh_at);
        assert!(host.is_live());
        assert_eq!(host.gpus[0].memory_used_mib, Some(2000.0));
        assert_eq!(host.updated, Some(fresh_at));
        host.expire(fresh_at + Duration::from_secs(2), 1000);
        assert!(!host.is_live());
        assert!(host.gpus.is_empty());
        assert!(host.error.contains("no data"));
    }

    #[test]
    fn errors_are_truncated_and_redacted() {
        let long = "x".repeat(400);
        assert_eq!(truncate(&long).chars().count(), MAX_ERROR_CHARS);
        let redacted = truncate("failed http://u:secret@host:1/?token=abc");
        assert!(!redacted.contains("secret"));
        assert!(!redacted.contains("abc"));
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;

    #[test]
    fn ssh_line_reader_rejects_oversized_lines() {
        let data = vec![b'x'; MAX_SSH_LINE_BYTES as usize + 1];
        let mut reader = std::io::Cursor::new(data);
        assert!(read_ssh_line(&mut reader).is_err());
        let mut reader = std::io::Cursor::new(b"first\nsecond");
        assert_eq!(
            read_ssh_line(&mut reader).unwrap().as_deref(),
            Some("first\n")
        );
        assert_eq!(
            read_ssh_line(&mut reader).unwrap().as_deref(),
            Some("second")
        );
        assert!(read_ssh_line(&mut reader).unwrap().is_none());
    }

    #[test]
    fn ssh_probe_output_is_bounded() {
        let bytes = std::io::repeat(b'x').take(MAX_EXPORTER_BYTES + 1);
        assert!(read_probe_output(bytes).is_err());
    }

    #[test]
    fn remote_publish_keeps_latest_sample_in_bounded_queue() {
        let (tx, rx) = super::super::snapshot_channel(1);
        for n in 0..100 {
            assert!(publish(
                &tx,
                RemoteGpuUpdate {
                    key: n.to_string(),
                    ..Default::default()
                },
            ));
        }
        assert_eq!(rx.try_recv().unwrap().1.key, "99");
        assert!(rx.try_recv().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn closed_stdout_does_not_require_waiting_for_a_live_child() {
        let mut child = Command::new("sh")
            .args(["-c", "exec 1>&-; exec sleep 30"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        assert!(read_ssh_line(&mut reader).unwrap().is_none());
        assert!(child.try_wait().unwrap().is_none());
        stop_child(&mut child);
        assert!(child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn ssh_worker_retries_spawn_failure_eof_and_silence() {
        let source = crate::remote_gpu::parse_source("ssh://fixture-host").unwrap();
        let key = source.key.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (tx, rx) = crate::app::snapshot_channel(16);
        let worker = thread::spawn(move || {
            let mut attempts = 0;
            run_ssh_with(
                &key,
                "fixture-host",
                None,
                &AtomicU64::new(250),
                &worker_stop,
                &tx,
                |_| {
                    attempts += 1;
                    if attempts == 1 {
                        return Err(std::io::Error::other("fixture spawn unavailable"));
                    }
                    // First stream emits a complete sample then closes. The
                    // second goes silent; the third stays alive until stopped.
                    let (used, tail) = match attempts {
                        2 => (1000, "exit 0"),
                        3 => (2000, "exec sleep 30"),
                        _ => (3000, "exec sleep 30"),
                    };
                    let line = format!("1, 0, GPU-a, RTX, 10, 0, {used}, 24000, 50, 100, 450, P2, 1, 1, 30");
                    Command::new("sh")
                        .args(["-c", &format!("printf '%s\\n' '{line}'; {tail}")])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                },
            );
        });

        let mut updates = Vec::new();
        for timeout_secs in [4, 8, 4, 8, 20, 8] {
            let result = rx.recv_timeout(Duration::from_secs(timeout_secs));
            if result.is_err() {
                break;
            }
            updates.push(result.unwrap());
        }
        stop.store(true, Ordering::Relaxed);
        super::super::join_bounded(worker, "ssh fixture", Duration::from_secs(4)).unwrap();

        assert_eq!(updates.len(), 6, "missing SSH lifecycle observations");
        let mut host = crate::remote_gpu::RemoteGpuHost::new(&source);
        let mut updates = updates.into_iter();
        let (spawn_at, error) = updates.next().unwrap();
        host.apply(error, spawn_at);
        assert!(host.error.contains("cannot start ssh"));
        assert!(!host.is_live());

        let (first_at, first) = updates.next().unwrap();
        host.apply(first, first_at);
        assert!(host.is_live());
        assert_eq!(host.gpus[0].memory_used_mib, Some(1000.0));

        let (eof_at, eof) = updates.next().unwrap();
        host.apply(eof, eof_at);
        assert!(host.gpus.is_empty());
        assert!(host.error.contains("ssh"));
        assert_eq!(host.updated, Some(first_at));

        let (second_at, second) = updates.next().unwrap();
        host.apply(second, second_at);
        assert!(host.is_live());
        assert_eq!(host.gpus[0].memory_used_mib, Some(2000.0));
        assert!(second_at.duration_since(eof_at) >= BACKOFF_MIN);

        // The app must independently expire a silent source before the
        // worker's longer SSH timeout has fired.
        host.expire(second_at + Duration::from_secs(2), 1000);
        assert!(!host.is_live());
        assert!(host.gpus.is_empty());

        let (silent_at, silent) = updates.next().unwrap();
        assert!(silent_at.duration_since(second_at) >= Duration::from_secs(14));
        host.apply(silent, silent_at);
        assert!(host.error.contains("no complete GPU sample before timeout"));
        assert_eq!(host.updated, Some(second_at));

        let (fresh_at, fresh) = updates.next().unwrap();
        host.apply(fresh, fresh_at);
        assert!(host.is_live());
        assert_eq!(host.gpus[0].memory_used_mib, Some(3000.0));
        assert_eq!(host.updated, Some(fresh_at));
        assert!(fresh_at.duration_since(silent_at) >= BACKOFF_MIN);
    }

    #[test]
    #[ignore = "requires an explicitly configured real remote GPU host"]
    fn live_remote_gpu_source() {
        let raw = std::env::var("ORSIKTOP_LIVE_GPU_SOURCE").expect("set remote GPU source");
        let source = crate::remote_gpu::parse_source(&raw).expect("invalid source");
        let gpus = probe_source(&source).expect("remote GPU probe failed");
        assert!(!gpus.is_empty());
        assert!(gpus.iter().any(|gpu| gpu.memory_total_mib.is_some()));
        println!("{}: {} GPUs", source.via(), gpus.len());
    }
}
