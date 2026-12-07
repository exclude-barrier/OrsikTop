//! Test-only HTTP primitives shared by the mock backends.
//!
//! Every mock backend in the gate needs the same three things: read the
//! request line, choose the status reason, write a response. They live here so
//! the harnesses differ only in what they assert (modes, counters, port
//! lifecycle), not in how they speak HTTP. The read timeout bounds failure and
//! is never the success condition; a client that connects and sends nothing
//! cannot hold a mock open.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// The request path from the request line (`GET /metrics HTTP/1.1`), read up to
/// the end of the headers. `None` when the peer sends nothing or closes early.
pub(crate) fn read_request_path(stream: &mut TcpStream) -> Option<String> {
    // Winsock can inherit nonblocking mode from the listener. The mock reads
    // a complete request with a timeout, even when accept beats the first write.
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .next()?
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
}

/// The reason text for a status line.
pub(crate) fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        501 => "Not Implemented",
        _ => "Error",
    }
}

/// One complete HTTP response.
pub(crate) fn write_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        reason = status_reason(status)
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// A deterministic mock `/props`/`/metrics`/`/slots` backend.
///
/// `respond(path, n)` returns `(status, content_type, body)` for the `n`-th
/// request to that exact path. Counting per path (never globally) keeps a
/// sequenced endpoint deterministic even though `sample()` fetches the
/// three endpoints concurrently. The server thread stops when the handle is
/// dropped.
pub(crate) struct MockBackend {
    base: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl MockBackend {
    pub(crate) fn base(&self) -> &str {
        &self.base
    }
}

impl Drop for MockBackend {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) fn spawn_backend<F>(respond: F) -> MockBackend
where
    F: Fn(&str, usize) -> (u16, &'static str, String) + Send + 'static,
{
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Instant;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock backend");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    thread::spawn(move || {
        let mut calls = HashMap::<String, usize>::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !stop_flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let path = read_request_path(&mut stream).unwrap_or_default();
                    let index = {
                        let entry = calls.entry(path.clone()).or_insert(0);
                        let index = *entry;
                        *entry += 1;
                        index
                    };
                    let (status, content_type, body) = respond(&path, index);
                    write_response(&mut stream, status, content_type, &body);
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });
    MockBackend {
        base: format!("http://{addr}"),
        stop,
    }
}
