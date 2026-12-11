use reqwest::blocking::{Client, Response};
use std::io::Read;
use std::time::{Duration, Instant};

/// Largest response body an action request or file fetch may buffer.
pub const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// reqwest's blocking client applies this to sending the request and to each
/// individual body read, not to the request as a whole.
pub const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Overall budget for one request, checked between body reads so a peer that
/// trickles bytes cannot keep the request alive indefinitely. Native calls
/// cannot be interrupted by the Ruby-side action timeout.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

pub fn build_client() -> Client {
    Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(READ_TIMEOUT)
        .build()
        .expect("failed to build HTTP client")
}

/// Reads the response body, failing once it exceeds `MAX_RESPONSE_BODY_BYTES`
/// or the request has run longer than `TOTAL_TIMEOUT` since `started`.
pub fn read_body(mut response: Response, started: Instant) -> Result<Vec<u8>, String> {
    if let Some(length) = response.content_length() {
        if length > MAX_RESPONSE_BODY_BYTES as u64 {
            return Err(too_large());
        }
    }

    let mut body = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if started.elapsed() > TOTAL_TIMEOUT {
            return Err(format!(
                "response body not received within {} seconds",
                TOTAL_TIMEOUT.as_secs()
            ));
        }
        let read = response
            .read(&mut chunk)
            .map_err(|e| format!("failed to read response body: {e}"))?;
        if read == 0 {
            return Ok(body);
        }
        if body.len() + read > MAX_RESPONSE_BODY_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk[..read]);
    }
}

fn too_large() -> String {
    format!("response body exceeds {MAX_RESPONSE_BODY_BYTES} bytes")
}
