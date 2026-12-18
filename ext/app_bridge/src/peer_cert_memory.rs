//! Host memory while a connector HTTPS handshake parses a peer certificate.
//!
//! OpenSSL caches each nameRelativeToCRLIssuer distribution point by copying
//! the issuer name. A certificate that still fits the usual handshake size cap
//! can therefore expand into a large host allocation inside the process that
//! runs the connector, before any response body is read. These tests drive the
//! file-normalize and HTTP clients, including the mutual-TLS client, at a
//! local server that presents such a certificate.

use crate::app_state::AppState;
use crate::component::v4::standout::app::file::Host as FileHost;
use crate::component::v4::standout::app::http::HostRequestBuilder;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

/// Host RSS growth that a handshake of a sub-100 KiB certificate may cause
/// after the TLS stack has already been warmed up. A per-distribution-point
/// copy of a multi-kilobyte issuer exceeds this; a normal handshake does not.
const MAX_HANDSHAKE_GROWTH: u64 = 16 * 1024 * 1024;

const ISSUER_OCTETS: usize = 8192;
const RELATIVE_DISTRIBUTION_POINTS: usize = 3500;

#[test]
fn connector_https_handshake_memory_stays_bounded() {
    match std::env::var("APP_BRIDGE_PEER_CERT_CASE") {
        Ok(case) => run_case(&case),
        Err(_) => {
            for case in ["file", "http", "mtls"] {
                run_child(case);
            }
        }
    }
}

fn run_child(case: &str) {
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .arg("peer_cert_memory::connector_https_handshake_memory_stays_bounded")
        .arg("--exact")
        .arg("--test-threads=1")
        .env("APP_BRIDGE_PEER_CERT_CASE", case)
        .output()
        .expect("re-run handshake measurement");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() && stdout.contains("1 passed") {
        return;
    }
    panic!(
        "connector {case} handshake allocated too much host memory\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

fn run_case(case: &str) {
    let dir = tempfile_dir();
    let attack_key = dir.join("attack.key");
    let attack_cert = dir.join("attack.crt");
    let benign_key = dir.join("benign.key");
    let benign_cert = dir.join("benign.crt");
    let cert_len = write_attack_identity(&attack_key, &attack_cert);
    write_benign_identity(&benign_key, &benign_cert);
    // The default OpenSSL client certificate cap is 100 KiB of DER. Stay
    // inside it so the handshake parses the certificate instead of rejecting
    // the message.
    assert!(
        cert_len < 90 * 1024,
        "crafted certificate is {cert_len} bytes, above the handshake cap"
    );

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
    let (_warm_outcome, _warm_growth) = dispatch_until_alert(
        case,
        &mut state,
        &format!("https://127.0.0.1:{}/", benign.port),
        &benign_key,
    );
    let _ = benign.child.kill();
    let _ = benign.child.wait();

    let mut attack = serve(&attack_cert, &attack_key);
    let (outcome, growth) = dispatch_until_alert(
        case,
        &mut state,
        &format!("https://127.0.0.1:{}/file.bin", attack.port),
        &attack_key,
    );
    let _ = attack.child.kill();
    let _ = attack.child.wait();
    assert_peer_alert(&attack_key, case, growth, &outcome);
    assert!(
        growth <= MAX_HANDSHAKE_GROWTH,
        "{case} handshake grew host RSS by {growth} bytes while parsing a {cert_len}-byte peer certificate ({outcome})"
    );
    let _ = fs::remove_dir_all(&dir);
}

fn assert_peer_alert(key: &Path, case: &str, growth: u64, outcome: &str) {
    let log = server_log(key);
    assert!(
        log.contains("alert"),
        "{case} handshake did not reach peer certificate verification (growth={growth} outcome={outcome}):\n{log}"
    );
}

fn server_log(key: &Path) -> String {
    let mut log = fs::read_to_string(key.with_extension("server-log")).unwrap_or_default();
    log.push_str(&fs::read_to_string(key.with_extension("server-err")).unwrap_or_default());
    log
}

fn dispatch_until_alert(case: &str, state: &mut AppState, url: &str, key: &Path) -> (String, u64) {
    let mut outcome = String::new();
    let mut growth = 0;
    for _ in 0..20 {
        let before_log = server_log(key);
        let before = vm_hwm_bytes();
        outcome = dispatch(case, state, url);
        growth = vm_hwm_bytes().saturating_sub(before);
        let after_log = server_log(key);
        let saw_alert = after_log.contains("alert") && !before_log.contains("alert");
        if saw_alert || growth > MAX_HANDSHAKE_GROWTH {
            return (outcome, growth);
        }
        thread::sleep(Duration::from_millis(50));
    }
    (outcome, growth)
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

fn serve(cert: &Path, key: &Path) -> Server {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let log_path = key.with_extension("server-log");
    let err_path = key.with_extension("server-err");
    let child = Command::new("openssl")
        .args([
            "s_server",
            "-accept",
            &format!("127.0.0.1:{port}"),
            "-cert",
            cert.to_str().unwrap(),
            "-key",
            key.to_str().unwrap(),
            "-www",
            "-naccept",
            "4",
        ])
        .stdout(Stdio::from(fs::File::create(&log_path).unwrap()))
        .stderr(Stdio::from(fs::File::create(&err_path).unwrap()))
        .spawn()
        .expect("openssl s_server");
    let mut server = Server { child, port };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if server.child.try_wait().ok().flatten().is_some() {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            panic!("openssl s_server exited before listening\n{log}");
        }
        let log = fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("Using default temp DH parameters") {
            break;
        }
        if std::time::Instant::now() > deadline {
            panic!("openssl s_server did not start on {port}\n{log}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    server
}

fn vm_hwm_bytes() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb: u64 = rest.split_whitespace().next().unwrap().parse().unwrap();
            return kb * 1024;
        }
    }
    panic!("VmHWM missing from /proc/self/status");
}

fn tempfile_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "app-bridge-peer-cert-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_benign_identity(key: &Path, cert: &Path) {
    let status = Command::new("openssl")
        .args([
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
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("openssl req");
    assert!(status.success(), "failed to create benign certificate");
}

fn write_attack_identity(key: &Path, cert: &Path) -> u64 {
    let status = Command::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            key.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("openssl genpkey");
    assert!(status.success(), "failed to create signing key");

    let spki = Command::new("openssl")
        .args([
            "pkey",
            "-in",
            key.to_str().unwrap(),
            "-pubout",
            "-outform",
            "DER",
        ])
        .output()
        .expect("openssl pkey")
        .stdout;
    let tbs = tbs_certificate(&spki);
    let tbs_path = key.with_extension("tbs");
    fs::write(&tbs_path, &tbs).unwrap();
    let sig_path = key.with_extension("sig");
    let status = Command::new("openssl")
        .args([
            "dgst",
            "-sha256",
            "-sign",
            key.to_str().unwrap(),
            "-out",
            sig_path.to_str().unwrap(),
        ])
        .arg(&tbs_path)
        .status()
        .expect("openssl dgst");
    assert!(status.success(), "failed to sign certificate");
    let signature = fs::read(&sig_path).unwrap();
    let der = certificate(&tbs, &signature);
    let cert_len = der.len() as u64;
    let mut pem = Vec::new();
    pem.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
    let encoded = base64_encode(&der);
    for chunk in encoded.as_bytes().chunks(64) {
        pem.extend_from_slice(chunk);
        pem.push(b'\n');
    }
    pem.extend_from_slice(b"-----END CERTIFICATE-----\n");
    let mut file = fs::File::create(cert).unwrap();
    file.write_all(&pem).unwrap();
    cert_len
}

fn tbs_certificate(spki: &[u8]) -> Vec<u8> {
    let sha256_rsa = sha256_with_rsa();
    let name = issuer_name();
    let validity = sequence(&[utc_time(b"260101000000Z"), utc_time(b"370101000000Z")]);
    sequence(&[
        explicit(0, &tlv(0x02, &[0x02])),
        tlv(0x02, &[0x01]),
        sha256_rsa,
        name.clone(),
        validity,
        name,
        spki.to_vec(),
        explicit(3, &sequence(&[crl_extension()])),
    ])
}

fn certificate(tbs: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut bit_string = vec![0x00];
    bit_string.extend_from_slice(signature);
    sequence(&[tbs.to_vec(), sha256_with_rsa(), tlv(0x03, &bit_string)])
}

fn sha256_with_rsa() -> Vec<u8> {
    sequence(&[
        bytes_from_hex("06092a864886f70d01010b"),
        bytes_from_hex("0500"),
    ])
}

fn issuer_name() -> Vec<u8> {
    let cn = bytes_from_hex("0603550403");
    let value = tlv(0x0c, &vec![b'A'; ISSUER_OCTETS]);
    let attribute = sequence(&[cn, value]);
    sequence(&[tlv(0x31, &attribute)])
}

fn crl_extension() -> Vec<u8> {
    let oid = bytes_from_hex("0603551d1f");
    let cn = bytes_from_hex("0603550403");
    let entry = sequence(&[cn, tlv(0x0c, b"a")]);
    let point = sequence(&[explicit(0, &context(1, &entry))]);
    let mut points = Vec::new();
    for _ in 0..RELATIVE_DISTRIBUTION_POINTS {
        points.extend_from_slice(&point);
    }
    let distribution_points = sequence(&[points]);
    sequence(&[oid, tlv(0x04, &distribution_points)])
}

fn utc_time(value: &[u8]) -> Vec<u8> {
    tlv(0x17, value)
}

fn explicit(tag: u8, content: &[u8]) -> Vec<u8> {
    tlv(0xA0 | tag, content)
}

fn context(tag: u8, content: &[u8]) -> Vec<u8> {
    tlv(0xA0 | tag, content)
}

fn sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(part);
    }
    tlv(0x30, &body)
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 4);
    out.push(tag);
    let len = content.len();
    if len < 128 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let start = bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(bytes.len() - 1);
        out.push(0x80 | (bytes.len() - start) as u8);
        out.extend_from_slice(&bytes[start..]);
    }
    out.extend_from_slice(content);
    out
}

fn bytes_from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= data.len() {
        let n =
            ((data[index] as u32) << 16) | ((data[index + 1] as u32) << 8) | data[index + 2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        index += 3;
    }
    if index < data.len() {
        let remaining = data.len() - index;
        let mut n = (data[index] as u32) << 16;
        if remaining == 2 {
            n |= (data[index + 1] as u32) << 8;
        }
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if remaining == 2 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push('=');
        } else {
            out.push('=');
            out.push('=');
        }
    }
    out
}
