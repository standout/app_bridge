use reqwest::blocking::{Client, Response};
use reqwest::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, TRANSFER_ENCODING};
use reqwest::redirect::Policy;
use reqwest::{Method, StatusCode, Url};

const MAX_REDIRECTS: usize = 10;

/// Headers that carry no credentials and may follow a redirect to another origin.
const CROSS_ORIGIN_SAFE_HEADERS: [&str; 3] = ["user-agent", "accept", "accept-language"];

const BODY_HEADERS: [reqwest::header::HeaderName; 4] =
    [CONTENT_TYPE, CONTENT_LENGTH, CONTENT_ENCODING, TRANSFER_ENCODING];

/// Builds the shared client. Redirects must be followed through `send`, never
/// by reqwest itself: reqwest re-sends every caller header to the redirect
/// target and only strips Authorization and Cookie on a host change.
pub fn new_client() -> Client {
    Client::builder()
        .redirect(Policy::none())
        .build()
        .expect("failed to build HTTP client")
}

/// Sends a request and follows redirects. Caller headers are only sent to the
/// origin (scheme, host and port) of `url`; once a redirect leaves that
/// origin, every later hop gets only `CROSS_ORIGIN_SAFE_HEADERS`. A 307/308
/// redirect to another origin is not followed when the request has a body, so
/// the redirect response is returned instead.
pub fn send(
    client: &Client,
    method: Method,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
) -> Result<Response, String> {
    let original_origin = Url::parse(url).ok().map(|u| u.origin());
    let mut method = method;
    let mut body = body;
    let mut next_url: Option<Url> = None;
    let mut same_origin = true;
    let mut drop_body_headers = false;

    for _ in 0..=MAX_REDIRECTS {
        let mut builder = match &next_url {
            Some(next) => client.request(method.clone(), next.clone()),
            None => client.request(method.clone(), url),
        };
        for (key, value) in headers {
            if !same_origin && !is_cross_origin_safe(key) {
                continue;
            }
            if drop_body_headers && is_body_header(key) {
                continue;
            }
            builder = builder.header(key, value);
        }
        if let Some(bytes) = &body {
            builder = builder.body(bytes.clone());
        }

        let response = builder.send().map_err(|e| e.to_string())?;

        let Some(target) = redirect_target(&response) else {
            return Ok(response);
        };
        let target_same_origin =
            same_origin && original_origin.as_ref() == Some(&target.origin());

        match response.status() {
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER => {
                body = None;
                drop_body_headers = true;
                if method != Method::GET && method != Method::HEAD {
                    method = Method::GET;
                }
            }
            StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT => {
                if !target_same_origin && body.as_ref().is_some_and(|b| !b.is_empty()) {
                    return Ok(response);
                }
            }
            _ => return Ok(response),
        }

        same_origin = target_same_origin;
        next_url = Some(target);
    }

    Err(format!("too many redirects (more than {})", MAX_REDIRECTS))
}

fn redirect_target(response: &Response) -> Option<Url> {
    if !response.status().is_redirection() {
        return None;
    }
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    let target = response.url().join(location).ok()?;
    matches!(target.scheme(), "http" | "https").then_some(target)
}

fn is_cross_origin_safe(key: &str) -> bool {
    CROSS_ORIGIN_SAFE_HEADERS
        .iter()
        .any(|safe| key.eq_ignore_ascii_case(safe))
}

fn is_body_header(key: &str) -> bool {
    BODY_HEADERS
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name.as_str()))
}

