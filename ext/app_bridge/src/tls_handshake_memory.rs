//! Host memory while a connector HTTPS handshake parses a hostile peer certificate.
//!
//! The certificate carries thousands of nameRelativeToCRLIssuer CRL distribution
//! points next to a multi-kilobyte issuer name. A TLS stack that expands every
//! relative point into a copy of the issuer name turns it into a large heap
//! allocation inside the worker before any response body is read. The file,
//! HTTP and mutual-TLS clients must reject it with bounded memory.

use crate::app_state::AppState;
use crate::component::v4::standout::app::file::Host as FileHost;
use crate::component::v4::standout::app::http::HostRequestBuilder;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_HANDSHAKE_GROWTH: u64 = 16 * 1024 * 1024;
const ISSUER_OCTETS: usize = 8192;
/// Fits in a single 64 KiB TLS handshake message, so the client parses it.
const PARSED_POINTS: usize = 2500;
/// Exceeds a single 64 KiB TLS handshake message.
const OVERSIZED_POINTS: usize = 3500;

#[test]
fn connector_https_handshake_memory_stays_bounded() {
    match std::env::var("APP_BRIDGE_TLS_MEMORY_CASE") {
        Ok(case) => run_case(&case),
        Err(_) => {
            for case in ["file", "http", "mtls"] {
                run_child(case);
            }
        }
    }
}

/// Each case runs in its own process so peak RSS reflects a single client.
fn run_child(case: &str) {
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .arg("tls_handshake_memory::connector_https_handshake_memory_stays_bounded")
        .arg("--exact")
        .arg("--test-threads=1")
        .env("APP_BRIDGE_TLS_MEMORY_CASE", case)
        .output()
        .expect("re-run handshake measurement");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "connector {case} handshake check failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

fn run_case(case: &str) {
    let dir = temp_dir();
    let benign_key = dir.join("benign.key");
    let benign_cert = dir.join("benign.crt");
    write_benign_identity(&benign_key, &benign_cert);

    let mut state = AppState::default();
    if case == "mtls" {
        let ca_pem = fs::read_to_string(&benign_cert).unwrap();
        let serialized = serde_json::json!({ "tls": { "ca_cert": ca_pem } }).to_string();
        state
            .apply_connection_tls(&serialized)
            .expect("mutual TLS client");
    }

    // Warm the client so certificate-store setup is not part of the measurement.
    let mut benign = serve(&benign_cert, &benign_key);
    dispatch(
        case,
        &mut state,
        &format!("https://127.0.0.1:{}/", benign.port),
    );
    benign.stop();

    let parsed_key = dir.join("parsed.key");
    let parsed_cert = dir.join("parsed.crt");
    let parsed_len = write_attack_identity(&parsed_key, &parsed_cert, PARSED_POINTS);
    assert!(
        parsed_len < 60 * 1024,
        "parsed certificate is {parsed_len} bytes"
    );
    let mut parsed = serve(&parsed_cert, &parsed_key);
    let (outcome, growth) = measure(case, &mut state, parsed.port);
    parsed.stop();
    let log = server_log(&parsed_key);
    assert!(
        log.contains("alert"),
        "{case} client did not reject the {parsed_len}-byte certificate during verification ({outcome}):\n{log}"
    );
    assert!(
        growth <= MAX_HANDSHAKE_GROWTH,
        "{case} handshake grew host RSS by {growth} bytes for a {parsed_len}-byte certificate ({outcome})"
    );

    let oversized_key = dir.join("oversized.key");
    let oversized_cert = dir.join("oversized.crt");
    let oversized_len = write_attack_identity(&oversized_key, &oversized_cert, OVERSIZED_POINTS);
    let mut oversized = serve(&oversized_cert, &oversized_key);
    let (outcome, growth) = measure(case, &mut state, oversized.port);
    oversized.stop();
    assert_ne!(outcome, "ok", "{case} accepted the oversized certificate");
    assert!(
        growth <= MAX_HANDSHAKE_GROWTH,
        "{case} handshake grew host RSS by {growth} bytes for a {oversized_len}-byte certificate ({outcome})"
    );

    let _ = fs::remove_dir_all(&dir);
}

fn measure(case: &str, state: &mut AppState, port: u16) -> (String, u64) {
    let before = vm_hwm_bytes();
    let outcome = dispatch(case, state, &format!("https://127.0.0.1:{port}/file.bin"));
    // s_server writes the alert after the client has gone.
    thread::sleep(Duration::from_millis(200));
    (outcome, vm_hwm_bytes().saturating_sub(before))
}

fn dispatch(case: &str, state: &mut AppState, url: &str) -> String {
    match case {
        "file" => match FileHost::normalize(state, url.to_string(), None, None) {
            Ok(_) => "ok".to_string(),
            Err(error) => format!("{error:?}"),
        },
        "http" | "mtls" => {
            let builder = HostRequestBuilder::new(state);
            let builder = HostRequestBuilder::url(state, builder, url.to_string());
            match HostRequestBuilder::send(state, builder) {
                Ok(_) => "ok".to_string(),
                Err(error) => format!("{error:?}"),
            }
        }
        other => panic!("unknown case {other}"),
    }
}

struct Server {
    child: std::process::Child,
    port: u16,
}

impl Server {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(cert: &Path, key: &Path) -> Server {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let log_path = key.with_extension("server-log");
    let child = Command::new("openssl")
        .args(["s_server", "-accept", &format!("127.0.0.1:{port}"), "-www"])
        .arg("-cert")
        .arg(cert)
        .arg("-key")
        .arg(key)
        .stdout(Stdio::from(fs::File::create(&log_path).unwrap()))
        .stderr(Stdio::from(
            fs::File::create(key.with_extension("server-err")).unwrap(),
        ))
        .spawn()
        .expect("openssl s_server");
    let mut server = Server { child, port };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server_log(key).contains("ACCEPT") {
        if server.child.try_wait().ok().flatten().is_some() || Instant::now() > deadline {
            server.stop();
            panic!("openssl s_server did not start:\n{}", server_log(key));
        }
        thread::sleep(Duration::from_millis(20));
    }
    server
}

fn server_log(key: &Path) -> String {
    let mut log = fs::read_to_string(key.with_extension("server-log")).unwrap_or_default();
    log.push_str(&fs::read_to_string(key.with_extension("server-err")).unwrap_or_default());
    log
}

fn vm_hwm_bytes() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .expect("VmHWM in /proc/self/status");
    let kb: u64 = line.split_whitespace().next().unwrap().parse().unwrap();
    kb * 1024
}

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "app-bridge-tls-memory-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn openssl(args: &[&str]) -> Vec<u8> {
    let output = Command::new("openssl")
        .args(args)
        .stderr(Stdio::null())
        .output()
        .expect("openssl");
    assert!(output.status.success(), "openssl {args:?} failed");
    output.stdout
}

fn write_benign_identity(key: &Path, cert: &Path) {
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        key.to_str().unwrap(),
        "-out",
        cert.to_str().unwrap(),
        "-days",
        "1",
        "-subj",
        "/CN=localhost",
        "-addext",
        "subjectAltName=IP:127.0.0.1",
    ]);
}

/// Writes a self-signed certificate whose CRL distribution points extension
/// holds `points` nameRelativeToCRLIssuer entries, and returns its DER length.
fn write_attack_identity(key: &Path, cert: &Path, points: usize) -> u64 {
    let key_path = key.to_str().unwrap();
    openssl(&[
        "genpkey",
        "-algorithm",
        "RSA",
        "-pkeyopt",
        "rsa_keygen_bits:2048",
        "-out",
        key_path,
    ]);
    let spki = openssl(&["pkey", "-in", key_path, "-pubout", "-outform", "DER"]);

    let name = sequence(&[tlv(
        0x31,
        &sequence(&[oid("550403"), tlv(0x0c, &vec![b'A'; ISSUER_OCTETS])]),
    )]);
    let validity = sequence(&[tlv(0x17, b"260101000000Z"), tlv(0x17, b"370101000000Z")]);
    let tbs = sequence(&[
        tlv(0xa0, &tlv(0x02, &[0x02])),
        tlv(0x02, &[0x01]),
        sha256_with_rsa(),
        name.clone(),
        validity,
        name,
        spki,
        tlv(0xa3, &sequence(&[crl_distribution_points(points)])),
    ]);

    let tbs_path = key.with_extension("tbs");
    fs::write(&tbs_path, &tbs).unwrap();
    let signature = openssl(&[
        "dgst",
        "-sha256",
        "-sign",
        key_path,
        tbs_path.to_str().unwrap(),
    ]);
    let mut bit_string = vec![0x00];
    bit_string.extend_from_slice(&signature);
    let der = sequence(&[tbs, sha256_with_rsa(), tlv(0x03, &bit_string)]);

    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in BASE64.encode(&der).as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    fs::write(cert, pem).unwrap();
    der.len() as u64
}

fn crl_distribution_points(points: usize) -> Vec<u8> {
    let relative_name = sequence(&[oid("550403"), tlv(0x0c, b"a")]);
    let point = sequence(&[tlv(0xa0, &tlv(0xa1, &relative_name))]);
    let all = point.repeat(points);
    sequence(&[oid("551d1f"), tlv(0x04, &sequence(&[all]))])
}

fn sha256_with_rsa() -> Vec<u8> {
    sequence(&[oid("2a864886f70d01010b"), vec![0x05, 0x00]])
}

fn oid(hex: &str) -> Vec<u8> {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    tlv(0x06, &bytes)
}

fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let start = bytes.iter().position(|byte| *byte != 0).unwrap();
        out.push(0x80 | (bytes.len() - start) as u8);
        out.extend_from_slice(&bytes[start..]);
    }
    out.extend_from_slice(content);
    out
}
