//! Spec for the shared connector HTTP client.
//!
//! Action requests (`http.send`) and file normalization (`file.normalize` of an
//! http(s) URL) both buffer the response body through the client built in
//! `AppState`. These tests are the bound that client must enforce:
//!
//! - Refuse a body larger than 8 MiB. Stop reading once the cap is hit; do not
//!   buffer the rest and then reject it.
//! - Fail a request whose body stalls, instead of waiting until the peer closes.
//!
//! v3, v4, v4.1, v5, and v6 action sends all call `send_request`. v4 through v6
//! file normalization all call `fetch_url`. The cases below drive those shared
//! functions through the v4 host traits.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::app_state::AppState;
use crate::component::v4::standout::app::file::Host as FileHost;
use crate::component::v4::standout::app::http::HostRequestBuilder;

/// Maximum number of response bytes an action request or file fetch may buffer.
const MAX_BUFFERED_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Payload used to prove the client stops early. Larger than the cap by enough
/// that a full read cannot hide in the kernel socket buffer (max TCP window on
/// this host is 4 MiB).
const OVERSIZED_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Bytes the kernel may accept after the client stops reading.
const SOCKET_BUFFER_SLACK: usize = 8 * 1024 * 1024;

const STALL_LIMIT: Duration = Duration::from_secs(40);

enum BodyKind {
    Small,
    ContentLength { total: usize },
    Chunked { total: usize },
    Stall,
}

struct Peer {
    port: u16,
    payload_written: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}

impl Peer {
    fn spawn(kind: BodyKind) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().expect("local addr").port();
        let payload_written = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let written = Arc::clone(&payload_written);
        let stop_flag = Arc::clone(&stop);

        let server = thread::spawn(move || {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(_) => return,
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);

            match kind {
                BodyKind::Small => {
                    let body = b"hello";
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(body);
                    written.store(body.len(), Ordering::SeqCst);
                }
                BodyKind::ContentLength { total } => {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(header.as_bytes());
                    write_raw(&mut stream, &written, &stop_flag, total);
                }
                BodyKind::Chunked { total } => {
                    let header = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(header.as_bytes());
                    write_chunked(&mut stream, &written, &stop_flag, total);
                }
                BodyKind::Stall => {
                    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n";
                    let _ = stream.write_all(header.as_bytes());
                    written.store(5, Ordering::SeqCst);
                    let mut waited_ms = 0;
                    while waited_ms < 90_000 && !stop_flag.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(100));
                        waited_ms += 100;
                    }
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
        });

        Self {
            port,
            payload_written,
            stop,
            server: Some(server),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock a server stuck in connect or write.
        if let Ok(stream) = TcpStream::connect(self.url("").trim_start_matches("http://")) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn write_raw(stream: &mut TcpStream, written: &AtomicUsize, stop: &AtomicBool, total: usize) {
    let chunk = vec![b'x'; 64 * 1024];
    let mut sent = 0;
    while sent < total && !stop.load(Ordering::SeqCst) {
        let n = (total - sent).min(chunk.len());
        match stream.write(&chunk[..n]) {
            Ok(0) => break,
            Ok(wrote) => {
                sent += wrote;
                written.store(sent, Ordering::SeqCst);
            }
            Err(_) => break,
        }
    }
}

fn write_chunked(stream: &mut TcpStream, written: &AtomicUsize, stop: &AtomicBool, total: usize) {
    let chunk = vec![b'y'; 64 * 1024];
    let mut sent = 0;
    while sent < total && !stop.load(Ordering::SeqCst) {
        let n = (total - sent).min(chunk.len());
        let header = format!("{:x}\r\n", n);
        if stream.write_all(header.as_bytes()).is_err() {
            break;
        }
        if stream.write_all(&chunk[..n]).is_err() {
            break;
        }
        if stream.write_all(b"\r\n").is_err() {
            break;
        }
        sent += n;
        written.store(sent, Ordering::SeqCst);
    }
    if sent == total {
        let _ = stream.write_all(b"0\r\n\r\n");
    }
}

fn send_action(url: String) -> Result<(), String> {
    let mut state = AppState::default();
    let builder = HostRequestBuilder::new(&mut state);
    let builder = HostRequestBuilder::url(&mut state, builder, url);
    match HostRequestBuilder::send(&mut state, builder) {
        Ok(response) => Err(format!(
            "action request succeeded with status {} and {} body bytes",
            response.status,
            response.body.len()
        )),
        Err(error) => {
            let _ = error;
            Ok(())
        }
    }
}

fn send_file(url: String) -> Result<(), String> {
    let mut state = AppState::default();
    match FileHost::normalize(&mut state, url, None, None) {
        Ok(file) => Err(format!(
            "file fetch succeeded with {} base64 chars ({})",
            file.base64.len(),
            file.content_type
        )),
        Err(error) => {
            let _ = error;
            Ok(())
        }
    }
}

fn expect_rejected_before_fully_buffered(kind: BodyKind, fetch: fn(String) -> Result<(), String>) {
    let mut peer = Peer::spawn(kind);
    let url = peer.url("/blob");
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(fetch(url));
    });

    let result = rx
        .recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| {
            Err("request still blocked after 20s while reading an oversized body".to_string())
        });
    let written = peer.payload_written.load(Ordering::SeqCst);
    peer.shutdown();

    result.expect("oversized response must fail");
    let allowed = MAX_BUFFERED_RESPONSE_BYTES + SOCKET_BUFFER_SLACK;
    assert!(
        written < allowed,
        "client read {written} payload bytes before failing; cap is {MAX_BUFFERED_RESPONSE_BYTES} and socket slack is {SOCKET_BUFFER_SLACK}"
    );
    assert!(
        written < OVERSIZED_BODY_BYTES,
        "client consumed the entire oversized body"
    );
}

fn expect_stall_fails(fetch: fn(String) -> Result<(), String>) {
    let mut peer = Peer::spawn(BodyKind::Stall);
    let url = peer.url("/slow");
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(fetch(url));
    });

    let result = rx.recv_timeout(STALL_LIMIT);
    peer.shutdown();

    match result {
        Ok(Ok(())) => {}
        Ok(Err(message)) => panic!("stalled body was treated as success: {message}"),
        Err(_) => panic!(
            "request still blocked after {}s; a stalled body must fail the request",
            STALL_LIMIT.as_secs()
        ),
    }
}

#[test]
fn action_request_rejects_content_length_over_cap_without_buffering_the_rest() {
    expect_rejected_before_fully_buffered(
        BodyKind::ContentLength {
            total: OVERSIZED_BODY_BYTES,
        },
        send_action,
    );
}

#[test]
fn action_request_rejects_chunked_body_over_cap_without_buffering_the_rest() {
    expect_rejected_before_fully_buffered(
        BodyKind::Chunked {
            total: OVERSIZED_BODY_BYTES,
        },
        send_action,
    );
}

#[test]
fn file_fetch_rejects_content_length_over_cap_without_buffering_the_rest() {
    expect_rejected_before_fully_buffered(
        BodyKind::ContentLength {
            total: OVERSIZED_BODY_BYTES,
        },
        send_file,
    );
}

#[test]
fn file_fetch_rejects_chunked_body_over_cap_without_buffering_the_rest() {
    expect_rejected_before_fully_buffered(
        BodyKind::Chunked {
            total: OVERSIZED_BODY_BYTES,
        },
        send_file,
    );
}

#[test]
fn action_request_fails_when_the_body_stalls() {
    expect_stall_fails(send_action);
}

#[test]
fn file_fetch_fails_when_the_body_stalls() {
    expect_stall_fails(send_file);
}

#[test]
fn action_request_returns_a_small_body() {
    let peer = Peer::spawn(BodyKind::Small);
    let mut state = AppState::default();
    let builder = HostRequestBuilder::new(&mut state);
    let builder = HostRequestBuilder::url(&mut state, builder, peer.url("/small"));
    let response = HostRequestBuilder::send(&mut state, builder).expect("small action request");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "hello");
}

#[test]
fn file_fetch_returns_a_small_body() {
    let peer = Peer::spawn(BodyKind::Small);
    let mut state = AppState::default();
    let file = FileHost::normalize(&mut state, peer.url("/file.txt"), None, None)
        .expect("small file fetch");
    assert_eq!(file.content_type, "text/plain");
    assert_eq!(file.base64, "aGVsbG8=");
}
