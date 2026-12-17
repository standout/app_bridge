//! Hostile PKCS#12 connection material must be rejected without killing the host.
//!
//! `client_p12` is copied from connection serialized-data into
//! `Identity::from_pkcs12_der` on the host before a connector runs. These cases
//! are the shapes that parser accepts far enough to leave a fixed stack buffer
//! or to dereference a missing encrypted payload. A fixed library returns an
//! error and leaves the process running. The process aborting fails the test.

use std::process::Command;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde_json::{json, Value};

use crate::app_state::AppState;

const CASE_ENV: &str = "APP_BRIDGE_HOSTILE_P12";

const PKCS7_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
const PKCS7_ENCRYPTED: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x06];
const PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0c];
const PBMAC1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0e];
const HMAC_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len < 0x100 {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, (len & 0xff) as u8]
    }
}

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + body.len());
    out.push(tag);
    out.extend(der_len(body.len()));
    out.extend_from_slice(body);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = parts.iter().flat_map(|part| part.clone()).collect();
    tlv(0x30, &body)
}

fn oid(body: &[u8]) -> Vec<u8> {
    tlv(0x06, body)
}

fn octet(body: &[u8]) -> Vec<u8> {
    tlv(0x04, body)
}

fn der_null() -> Vec<u8> {
    vec![0x05, 0x00]
}

fn integer(value: u64) -> Vec<u8> {
    let raw = if value == 0 {
        vec![0]
    } else {
        let mut bytes = value.to_be_bytes().to_vec();
        while bytes.len() > 1 && bytes[0] == 0 {
            bytes.remove(0);
        }
        if bytes[0] & 0x80 != 0 {
            bytes.insert(0, 0);
        }
        bytes
    };
    tlv(0x02, &raw)
}

fn explicit_context(inner: &[u8]) -> Vec<u8> {
    tlv(0xa0, inner)
}

fn alg_id(algorithm: &[u8], parameter: Option<Vec<u8>>) -> Vec<u8> {
    let mut parts = vec![oid(algorithm)];
    if let Some(parameter) = parameter {
        parts.push(parameter);
    }
    seq(&parts)
}

fn data_content_info(inner: &[u8]) -> Vec<u8> {
    seq(&[oid(PKCS7_DATA), explicit_context(&octet(inner))])
}

fn mac_data(salt: Vec<u8>, key_length: u64) -> Vec<u8> {
    let pbkdf2 = alg_id(PBKDF2, Some(seq(&[salt, integer(1), integer(key_length)])));
    let scheme = alg_id(HMAC_SHA256, Some(der_null()));
    let pbmac1 = alg_id(PBMAC1, Some(seq(&[pbkdf2, scheme])));
    let digest_info = seq(&[pbmac1, octet(&[0x11; 32])]);
    seq(&[digest_info, octet(&[0x22; 8]), integer(1)])
}

/// PBMAC1 MAC whose derived key length does not fit the verifier's stack buffer.
fn pkcs12_with_oversized_pbmac1_key() -> Vec<u8> {
    seq(&[
        integer(3),
        data_content_info(&seq(&[])),
        mac_data(octet(&[0x33; 8]), 256),
    ])
}

/// PBMAC1 MAC whose PBKDF2 salt is NULL rather than an octet string.
fn pkcs12_with_null_pbmac1_salt() -> Vec<u8> {
    seq(&[
        integer(3),
        data_content_info(&seq(&[])),
        mac_data(der_null(), 32),
    ])
}

/// Encrypted auth safe whose ciphertext octet string is absent.
fn pkcs12_with_missing_encrypted_payload() -> Vec<u8> {
    let enc_content = seq(&[oid(PKCS7_DATA), alg_id(PKCS7_DATA, None)]);
    let encrypted = seq(&[integer(0), enc_content]);
    let safe = seq(&[oid(PKCS7_ENCRYPTED), explicit_context(&encrypted)]);
    seq(&[integer(3), data_content_info(&seq(&[safe]))])
}

fn connection_json(der: &[u8], file_object: bool) -> String {
    let material = if file_object {
        json!({
            "base64": BASE64.encode(der),
            "filename": "client.p12",
        })
    } else {
        Value::String(BASE64.encode(der))
    };
    json!({
        "tls": {
            "client_p12": material,
            "client_p12_password": "placeholder",
        }
    })
    .to_string()
}

fn assert_rejected(case: &str, der: &[u8], file_object: bool) {
    let serialized = connection_json(der, file_object);
    let mut state = AppState::default();
    let result = state.apply_connection_tls(&serialized);
    assert!(
        result.is_err(),
        "{case}: hostile client_p12 must not become a connection identity"
    );
    let active = state.http_client();
    assert!(
        Arc::ptr_eq(&active, &state.client),
        "{case}: hostile client_p12 must not replace the host HTTP client"
    );
}

#[test]
fn hostile_client_p12_is_rejected_without_aborting() {
    let case = match std::env::var(CASE_ENV) {
        Ok(case) => case,
        Err(_) => {
            // Garbage that never reaches the PKCS#12 parser still has to be an error.
            let mut state = AppState::default();
            let garbage = connection_json(b"not-a-pkcs12", false);
            assert!(state.apply_connection_tls(&garbage).is_err());

            for case in [
                "oversized-pbmac1-key",
                "null-pbmac1-salt",
                "missing-ciphertext",
            ] {
                let exe = std::env::current_exe().expect("test executable");
                let output = Command::new(&exe)
                    .env(CASE_ENV, case)
                    .arg("tls_client::hostile_pkcs12_tests::hostile_client_p12_is_rejected_without_aborting")
                    .arg("--exact")
                    .arg("--test-threads=1")
                    .output()
                    .expect("spawn hostile PKCS#12 case");
                assert!(
                    output.status.success(),
                    "{case} aborted the host while loading client_p12 (status {:?})\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        }
    };

    match case.as_str() {
        "oversized-pbmac1-key" => {
            assert_rejected(&case, &pkcs12_with_oversized_pbmac1_key(), false);
        }
        "null-pbmac1-salt" => {
            assert_rejected(&case, &pkcs12_with_null_pbmac1_salt(), false);
        }
        "missing-ciphertext" => {
            assert_rejected(&case, &pkcs12_with_missing_encrypted_payload(), true);
        }
        other => panic!("unknown hostile PKCS#12 case {other}"),
    }
}
