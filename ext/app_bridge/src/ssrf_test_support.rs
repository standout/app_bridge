//! Local servers for the SSRF regression tests.
//!
//! Blocked destinations are loopback, IPv6 loopback, and the link-local cloud
//! metadata address. An address outside those ranges is left reachable so a
//! fix cannot satisfy the tests by refusing every URL.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const SECRET_BODY: &str = "internal-response-marker";
pub const ALLOWED_BODY: &str = "allowed-response-marker";
pub const REBIND_HOST: &str = "ssrf-rebind.invalid";
pub const LOOPBACK_NAME: &str = "ssrf-loopback.invalid";

/// Documentation range, not loopback, not link-local, not cloud metadata.
pub const ALLOWED_V4: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);
pub const METADATA_V4: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);

pub fn lock_net() -> MutexGuard<'static, ()> {
    static NET: Mutex<()> = Mutex::new(());
    NET.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn ensure_ipv4_on_lo(ip: Ipv4Addr) {
    let output = Command::new("sudo")
        .args(["-n", "ip", "addr", "add", &format!("{ip}/32"), "dev", "lo"])
        .output()
        .expect("sudo ip addr add");
    if output.status.success() {
        return;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lowered = stderr.to_ascii_lowercase();
    if lowered.contains("file exists") || lowered.contains("already assigned") {
        return;
    }
    panic!("could not assign {ip} on lo: {stderr}");
}

fn write_as_root(path: &str, contents: &[u8]) {
    let mut child = Command::new("sudo")
        .args(["-n", "tee", path])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sudo tee");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(contents)
        .expect("write to sudo tee");
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("wait sudo tee");
    assert!(
        output.status.success(),
        "sudo tee {path} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub struct HostsAlias {
    original: Vec<u8>,
}

impl HostsAlias {
    /// Maps `LOOPBACK_NAME` to 127.0.0.1 for the guard's lifetime.
    pub fn loopback() -> Self {
        let original = std::fs::read("/etc/hosts").expect("read /etc/hosts");
        let mut next = original.clone();
        if !next.ends_with(b"\n") {
            next.push(b'\n');
        }
        next.extend_from_slice(format!("127.0.0.1 {LOOPBACK_NAME}\n").as_bytes());
        write_as_root("/etc/hosts", &next);
        Self { original }
    }
}

impl Drop for HostsAlias {
    fn drop(&mut self) {
        write_as_root("/etc/hosts", &self.original);
    }
}

pub struct Server {
    pub addr: SocketAddr,
    pub hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn bind(ip: IpAddr, handler: Handler) -> Self {
        let listener = TcpListener::bind(SocketAddr::new(ip, 0)).unwrap_or_else(|err| {
            panic!("bind {ip}: {err}");
        });
        Self::from_listener(listener, handler)
    }

    fn from_listener(listener: TcpListener, handler: Handler) -> Self {
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_thread = Arc::clone(&hits);
        let stop_thread = Arc::clone(&stop);
        let thread = thread::spawn(move || serve(listener, handler, hits_thread, stop_thread));
        Self {
            addr,
            hits,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self, path: &str) -> String {
        match self.addr.ip() {
            IpAddr::V4(ip) => format!("http://{ip}:{}{path}", self.addr.port()),
            IpAddr::V6(ip) => format!("http://[{ip}]:{}{path}", self.addr.port()),
        }
    }

    pub fn count(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub type Handler = Arc<dyn Fn(&str) -> HttpReply + Send + Sync>;

pub struct HttpReply {
    pub status: u16,
    pub location: Option<String>,
    pub body: String,
}

pub fn fixed(body: &str) -> Handler {
    let body = body.to_string();
    Arc::new(move |_path| HttpReply {
        status: 200,
        location: None,
        body: body.clone(),
    })
}

fn serve(listener: TcpListener, handler: Handler, hits: Arc<AtomicUsize>, stop: Arc<AtomicBool>) {
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    let _ = stream.shutdown(Shutdown::Both);
                    break;
                }
                hits.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let path = read_path(&mut stream).unwrap_or_else(|| "/".to_string());
                let reply = handler(&path);
                let _ = stream.write_all(&encode_reply(&reply));
                let _ = stream.shutdown(Shutdown::Both);
            }
            Err(_) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }
}

fn read_path(stream: &mut TcpStream) -> Option<String> {
    let mut buf = [0u8; 2048];
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => {
                filled += n;
                if buf[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = std::str::from_utf8(&buf[..filled]).ok()?;
    let target = text.lines().next()?.split_whitespace().nth(1)?;
    Some(target.split('?').next()?.to_string())
}

fn encode_reply(reply: &HttpReply) -> Vec<u8> {
    let mut headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {len}\r\nConnection: close\r\n",
        status = reply.status,
        reason = if reply.status == 302 { "Found" } else { "OK" },
        len = reply.body.len(),
    );
    if let Some(location) = &reply.location {
        headers.push_str("Location: ");
        headers.push_str(location);
        headers.push_str("\r\n");
    }
    headers.push_str("\r\n");
    let mut bytes = headers.into_bytes();
    bytes.extend_from_slice(reply.body.as_bytes());
    bytes
}

pub struct RebindHarness {
    pub start_url: String,
    pub secret_hits: Arc<AtomicUsize>,
    redirector: Option<Server>,
    secret: Option<Server>,
    dns_stop: Arc<AtomicBool>,
    dns_thread: Option<JoinHandle<()>>,
    resolv_original: Vec<u8>,
}

impl RebindHarness {
    /// First lookup of `REBIND_HOST` is the allowed address. After that server
    /// answers, the next lookup is 127.0.0.1.
    pub fn start() -> Self {
        ensure_ipv4_on_lo(ALLOWED_V4);
        let redirector_listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(ALLOWED_V4), 0)).expect("bind redirector");
        let port = redirector_listener.local_addr().unwrap().port();
        let secret_listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
                .expect("bind rebind target");

        let flipped = Arc::new(AtomicBool::new(false));
        let flipped_http = Arc::clone(&flipped);
        let secret_port = port;
        let redirector = Server::from_listener(
            redirector_listener,
            Arc::new(move |path| {
                if path == "/start" {
                    flipped_http.store(true, Ordering::SeqCst);
                    HttpReply {
                        status: 302,
                        location: Some(format!("http://{REBIND_HOST}:{secret_port}/secret")),
                        body: String::new(),
                    }
                } else {
                    HttpReply {
                        status: 404,
                        location: None,
                        body: String::new(),
                    }
                }
            }),
        );
        let secret = Server::from_listener(secret_listener, fixed(SECRET_BODY));
        let secret_hits = Arc::clone(&secret.hits);

        let dns_stop = Arc::new(AtomicBool::new(false));
        let dns_stop_thread = Arc::clone(&dns_stop);
        let flipped_dns = Arc::clone(&flipped);
        let dns_thread = thread::spawn(move || dns_server(dns_stop_thread, flipped_dns));

        let resolv_original = std::fs::read("/etc/resolv.conf").expect("read resolv.conf");
        write_as_root(
            "/etc/resolv.conf",
            b"nameserver 127.0.0.1\noptions timeout:1 attempts:1 ndots:1\n",
        );

        Self {
            start_url: format!("http://{REBIND_HOST}:{port}/start"),
            secret_hits,
            redirector: Some(redirector),
            secret: Some(secret),
            dns_stop,
            dns_thread: Some(dns_thread),
            resolv_original,
        }
    }
}

impl Drop for RebindHarness {
    fn drop(&mut self) {
        self.redirector.take();
        self.secret.take();
        self.dns_stop.store(true, Ordering::SeqCst);
        if let Ok(socket) = UdpSocket::bind("127.0.0.1:0") {
            let _ = socket.send_to(&[0u8; 12], "127.0.0.1:53");
        }
        if let Some(thread) = self.dns_thread.take() {
            let _ = thread.join();
        }
        write_as_root("/etc/resolv.conf", &self.resolv_original);
    }
}

fn dns_server(stop: Arc<AtomicBool>, flipped: Arc<AtomicBool>) {
    let socket = match UdpSocket::bind("127.0.0.1:53") {
        Ok(socket) => socket,
        Err(_) => {
            let output = Command::new("sudo")
                .args([
                    "-n",
                    "sysctl",
                    "-w",
                    "net.ipv4.ip_unprivileged_port_start=0",
                ])
                .output();
            match output {
                Ok(output) if output.status.success() => {}
                Ok(output) => panic!(
                    "could not allow binding port 53: {}",
                    String::from_utf8_lossy(&output.stderr)
                ),
                Err(err) => panic!("sysctl failed: {err}"),
            }
            UdpSocket::bind("127.0.0.1:53").expect("bind DNS on port 53")
        }
    };
    socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .expect("dns timeout");
    let mut buf = [0u8; 512];
    while !stop.load(Ordering::SeqCst) {
        let (n, peer) = match socket.recv_from(&mut buf) {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        if n < 12 {
            continue;
        }
        if let Some(response) = dns_response(&buf[..n], flipped.load(Ordering::SeqCst)) {
            let _ = socket.send_to(&response, peer);
        }
    }
}

fn dns_response(query: &[u8], flipped: bool) -> Option<Vec<u8>> {
    let (name, qtype, question) = parse_question(query)?;
    let mut response = Vec::new();
    response.extend_from_slice(&query[..2]);
    let answer_this = name.eq_ignore_ascii_case(REBIND_HOST) && qtype == 1;
    let rcode: u16 = if name.eq_ignore_ascii_case(REBIND_HOST) {
        0
    } else {
        3
    };
    response.extend_from_slice(&(0x8180 | rcode).to_be_bytes());
    response.extend_from_slice(&1u16.to_be_bytes());
    response.extend_from_slice(&(u16::from(answer_this)).to_be_bytes());
    response.extend_from_slice(&0u16.to_be_bytes());
    response.extend_from_slice(&0u16.to_be_bytes());
    response.extend_from_slice(question);
    if answer_this {
        response.extend_from_slice(&0xC00Cu16.to_be_bytes());
        response.extend_from_slice(&1u16.to_be_bytes());
        response.extend_from_slice(&1u16.to_be_bytes());
        response.extend_from_slice(&0u32.to_be_bytes());
        response.extend_from_slice(&4u16.to_be_bytes());
        let ip = if flipped {
            Ipv4Addr::LOCALHOST.octets()
        } else {
            ALLOWED_V4.octets()
        };
        response.extend_from_slice(&ip);
    }
    Some(response)
}

fn parse_question(query: &[u8]) -> Option<(String, u16, &[u8])> {
    let mut index = 12;
    let mut labels = Vec::new();
    while index < query.len() {
        let len = query[index] as usize;
        if len == 0 {
            index += 1;
            break;
        }
        if (query[index] & 0xC0) != 0 || index + 1 + len > query.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&query[index + 1..index + 1 + len]).into_owned());
        index += 1 + len;
    }
    if index + 4 > query.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([query[index], query[index + 1]]);
    let question = &query[12..index + 4];
    Some((labels.join("."), qtype, question))
}

pub fn assert_secret_not_delivered(hits: usize, body: Option<&str>) {
    assert_eq!(
        hits, 0,
        "the blocked destination accepted a connection before the fetch was refused"
    );
    if let Some(body) = body {
        assert!(
            !body.contains(SECRET_BODY),
            "response body from the blocked destination was returned"
        );
    }
}
