use crate::app_state::AppState;
use crate::component::{v3, v4, v4_1, v5, v6};
use crate::component::v4::standout::app::http::{Method, Request, RequestError};
use reqwest::Method as ReqwestMethod;
use std::result::Result::Ok;
use wasmtime::component::Resource;

// ============================================================================
// Macro to implement HostRequestBuilder for any version
//
// When adding a new version, just add:
//   impl_host_request_builder!(v5);
//   impl_http_type_conversions!(v5);
// ============================================================================

macro_rules! impl_host_request_builder {
    ($v:ident, $has_body_bytes:ident) => {
        impl $v::standout::app::http::HostRequestBuilder for AppState {
            fn new(&mut self) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self.next_request_id;
                self.next_request_id += 1;
                self.request_list.insert(id, Request::default());
                Resource::new_own(id)
            }

            fn method(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
                method: $v::standout::app::http::Method,
            ) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self_.rep();
                if let Some(mut request) = self.request_list.get(&id).cloned() {
                    request.method = method.into();
                    let new_id = self.next_request_id;
                    self.next_request_id += 1;
                    self.request_list.insert(new_id, request);
                    if let Some(bytes) = self.request_body_bytes.get(&id).cloned() {
                        self.request_body_bytes.insert(new_id, bytes);
                    }
                    Resource::new_own(new_id)
                } else {
                    Resource::new_own(id)
                }
            }

            fn url(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
                url: String,
            ) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self_.rep();
                if let Some(mut request) = self.request_list.get(&id).cloned() {
                    request.url = url;
                    let new_id = self.next_request_id;
                    self.next_request_id += 1;
                    self.request_list.insert(new_id, request);
                    if let Some(bytes) = self.request_body_bytes.get(&id).cloned() {
                        self.request_body_bytes.insert(new_id, bytes);
                    }
                    Resource::new_own(new_id)
                } else {
                    Resource::new_own(id)
                }
            }

            fn header(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
                key: String,
                value: String,
            ) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self_.rep();
                let mut request = self.request_list.get(&id).cloned().unwrap_or_default();
                request.headers.push((key, value));
                let new_id = self.next_request_id;
                self.next_request_id += 1;
                self.request_list.insert(new_id, request);
                if let Some(bytes) = self.request_body_bytes.get(&id).cloned() {
                    self.request_body_bytes.insert(new_id, bytes);
                }
                Resource::new_own(new_id)
            }

            fn headers(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
                headers: Vec<(String, String)>,
            ) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self_.rep();
                let mut request = self.request_list.get(&id).cloned().unwrap_or_default();
                request.headers.extend(headers);
                let new_id = self.next_request_id;
                self.next_request_id += 1;
                self.request_list.insert(new_id, request);
                if let Some(bytes) = self.request_body_bytes.get(&id).cloned() {
                    self.request_body_bytes.insert(new_id, bytes);
                }
                Resource::new_own(new_id)
            }

            fn body(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
                body: String,
            ) -> Resource<$v::standout::app::http::RequestBuilder> {
                let id = self_.rep();
                let mut request = self.request_list.get(&id).cloned().unwrap_or_default();
                request.body = body;
                let new_id = self.next_request_id;
                self.next_request_id += 1;
                self.request_list.insert(new_id, request);
                self.request_body_bytes.remove(&new_id);
                Resource::new_own(new_id)
            }

            fn send(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
            ) -> Result<$v::standout::app::http::Response, $v::standout::app::http::RequestError> {
                let id = self_.rep();
                match self.request_list.get(&id).cloned() {
                    Some(request) => {
                        let body_bytes = self.request_body_bytes.get(&id).map(|b| b.as_slice());
                        send_request(&self.client, &request, body_bytes)
                            .map(Into::into)
                            .map_err(Into::into)
                    }
                    None => Err($v::standout::app::http::RequestError::Other(
                        "Request not found".to_string(),
                    )),
                }
            }

            fn drop(
                &mut self,
                rep: Resource<$v::standout::app::http::RequestBuilder>,
            ) -> wasmtime::Result<()> {
                self.request_list.remove(&rep.rep());
                self.request_body_bytes.remove(&rep.rep());
                Ok(())
            }

            fn object(
                &mut self,
                self_: Resource<$v::standout::app::http::RequestBuilder>,
            ) -> $v::standout::app::http::Request {
                self.request_list
                    .get(&self_.rep())
                    .cloned()
                    .unwrap_or_default()
                    .into()
            }

            impl_host_request_builder_body_bytes!($v, $has_body_bytes);
        }
    };
}

macro_rules! impl_host_request_builder_body_bytes {
    ($v:ident, yes) => {
        fn body_bytes(
            &mut self,
            self_: Resource<$v::standout::app::http::RequestBuilder>,
            body: Vec<u8>,
        ) -> Resource<$v::standout::app::http::RequestBuilder> {
            let id = self_.rep();
            let mut request = self.request_list.get(&id).cloned().unwrap_or_default();
            request.body.clear();
            let new_id = self.next_request_id;
            self.next_request_id += 1;
            self.request_list.insert(new_id, request);
            self.request_body_bytes.insert(new_id, body);
            Resource::new_own(new_id)
        }
    };
    ($v:ident, no) => {};
}


// ============================================================================
// Macro to implement HTTP type conversions for a version
// ============================================================================

macro_rules! impl_http_type_conversions {
    ($v:ident) => {
        impl From<$v::standout::app::http::Method> for Method {
            fn from(m: $v::standout::app::http::Method) -> Self {
                use $v::standout::app::http::Method as V;
                match m {
                    V::Get => Self::Get,
                    V::Post => Self::Post,
                    V::Put => Self::Put,
                    V::Delete => Self::Delete,
                    V::Patch => Self::Patch,
                    V::Options => Self::Options,
                    V::Head => Self::Head,
                }
            }
        }

        impl From<Method> for $v::standout::app::http::Method {
            fn from(m: Method) -> Self {
                match m {
                    Method::Get => Self::Get,
                    Method::Post => Self::Post,
                    Method::Put => Self::Put,
                    Method::Delete => Self::Delete,
                    Method::Patch => Self::Patch,
                    Method::Options => Self::Options,
                    Method::Head => Self::Head,
                }
            }
        }

        impl From<Request> for $v::standout::app::http::Request {
            fn from(r: Request) -> Self {
                Self {
                    method: r.method.into(),
                    url: r.url,
                    headers: r.headers,
                    body: r.body,
                }
            }
        }

        impl From<RequestError> for $v::standout::app::http::RequestError {
            fn from(e: RequestError) -> Self {
                match e {
                    RequestError::Other(msg) => Self::Other(msg),
                }
            }
        }
    };
}

macro_rules! impl_http_response_conversion {
    ($v:ident, with_bytes) => {
        impl From<Response> for $v::standout::app::http::Response {
            fn from(r: Response) -> Self {
                Self {
                    status: r.status,
                    headers: r.headers,
                    body: r.body,
                    body_bytes: r.body_bytes,
                }
            }
        }
    };
    ($v:ident, no_bytes) => {
        impl From<Response> for $v::standout::app::http::Response {
            fn from(r: Response) -> Self {
                Self {
                    status: r.status,
                    headers: r.headers,
                    body: r.body,
                }
            }
        }
    };
}

// ============================================================================
// Generate implementations for all supported versions
// When adding v5, just add:
//   impl_host_request_builder!(v5);
//   impl_http_type_conversions!(v5);
// ============================================================================

impl_host_request_builder!(v3, no);
impl_host_request_builder!(v4, no);
impl_host_request_builder!(v4_1, yes);
impl_host_request_builder!(v5, yes);
impl_host_request_builder!(v6, yes);

impl_http_type_conversions!(v3);
impl_http_type_conversions!(v4_1);
impl_http_type_conversions!(v5);
impl_http_type_conversions!(v6);
impl_http_response_conversion!(v3, no_bytes);
impl_http_response_conversion!(v4, no_bytes);
impl_http_response_conversion!(v4_1, with_bytes);
impl_http_response_conversion!(v5, with_bytes);
impl_http_response_conversion!(v6, with_bytes);

// ============================================================================
// Shared request sending logic
// ============================================================================

#[derive(Debug, Clone)]
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    body_bytes: Option<Vec<u8>>,
}

fn send_request(
    client: &std::sync::Arc<std::sync::Mutex<reqwest::blocking::Client>>,
    request: &Request,
    body_bytes: Option<&[u8]>,
) -> Result<Response, RequestError> {
    let client = client.lock().unwrap();
    let mut builder = client.request(request.method.clone().into(), &request.url);

    for (key, value) in &request.headers {
        builder = builder.header(key, value);
    }
    builder = if let Some(bytes) = body_bytes {
        builder.body(bytes.to_vec())
    } else {
        builder.body(request.body.clone())
    };

    match builder.send() {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_string(),
                        v.to_str().unwrap_or_default().to_string(),
                    )
                })
                .collect();

            let bytes = resp.bytes().unwrap_or_default().to_vec();
            let body = String::from_utf8(bytes.clone()).unwrap_or_default();

            Ok(Response {
                status,
                headers,
                body,
                body_bytes: Some(bytes),
            })
        }
        Err(error) => Err(RequestError::Other(format!(
            "Request failed to {} {}: {}",
            request.method, request.url, error
        ))),
    }
}

// ============================================================================
// Standard type implementations (used by all versions)
// ============================================================================

impl From<Method> for ReqwestMethod {
    fn from(method: Method) -> Self {
        match method {
            Method::Get => Self::GET,
            Method::Post => Self::POST,
            Method::Put => Self::PUT,
            Method::Delete => Self::DELETE,
            Method::Patch => Self::PATCH,
            Method::Head => Self::HEAD,
            Method::Options => Self::OPTIONS,
        }
    }
}

impl Default for Request {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: Method::Get,
            body: String::new(),
            headers: vec![(
                "User-Agent".to_string(),
                format!("Standout-AppBridge/{}", env!("CARGO_PKG_VERSION")),
            )],
        }
    }
}

impl Default for Response {
    fn default() -> Self {
        Self {
            status: 0,
            headers: Vec::new(),
            body: String::new(),
            body_bytes: None,
        }
    }
}

impl std::fmt::Display for Method {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Patch => "PATCH",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        })
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::{Method::GET, Method::POST, MockServer};

    #[test]
    fn sends_request_with_default_user_agent() {
        use v4::standout::app::http::HostRequestBuilder;

        let version = env!("CARGO_PKG_VERSION");
        let user_agent = format!("Standout-AppBridge/{version}");

        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET)
                .path("/headers")
                .header("User-Agent", user_agent.clone());
            then.status(200);
        });
        let url = format!("{}/headers", server.base_url());

        let mut app_state = AppState::default();
        let builder = app_state.new();
        let builder = app_state.method(builder, Method::Get);
        let builder = app_state.url(builder, url);

        let response = app_state.send(builder).expect("Request failed");

        assert_eq!(response.status, 200);
        mock.assert();
    }

    #[test]
    fn sends_binary_body_when_bytes_present() {
        use v4_1::standout::app::http::HostRequestBuilder;

        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(POST)
                .path("/upload")
                .body("raw-bytes");
            then.status(200);
        });
        let url = format!("{}/upload", server.base_url());

        let mut app_state = AppState::default();
        let builder = app_state.new();
        let builder = app_state.method(builder, v4_1::standout::app::http::Method::Post);
        let builder = app_state.url(builder, url);
        let builder = app_state.body(builder, "string-body".to_string());
        let builder = app_state.body_bytes(builder, b"raw-bytes".to_vec());

        let response = app_state.send(builder).expect("Request failed");

        assert_eq!(response.status, 200);
        mock.assert();
    }

    #[test]
    fn returns_binary_response_body_bytes() {
        use v4_1::standout::app::http::HostRequestBuilder;

        let server = MockServer::start();
        let body = b"%PDF-1.3".to_vec();
        let mock = server.mock(|when, then| {
            when.method(POST).path("/download");
            then.status(200)
                .header("Content-Type", "application/pdf")
                .body(body.clone());
        });
        let url = format!("{}/download", server.base_url());

        let mut app_state = AppState::default();
        let builder = app_state.new();
        let builder = app_state.method(builder, v4_1::standout::app::http::Method::Post);
        let builder = app_state.url(builder, url);

        let response = app_state.send(builder).expect("Request failed");

        assert_eq!(response.status, 200);
        assert_eq!(response.body_bytes, Some(body));
        mock.assert();
    }

    use crate::ssrf_test_support::{
        self, fixed, lock_net, HostsAlias, RebindHarness, Server, ALLOWED_BODY, ALLOWED_V4,
        LOOPBACK_NAME, METADATA_V4, SECRET_BODY,
    };
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    fn http_get(
        url: &str,
    ) -> Result<v4::standout::app::http::Response, v4::standout::app::http::RequestError> {
        use v4::standout::app::http::HostRequestBuilder;

        let mut app_state = AppState::default();
        let builder = app_state.new();
        let builder = app_state.method(builder, Method::Get);
        let builder = app_state.url(builder, url.to_string());
        app_state.send(builder)
    }

    #[test]
    fn ssrf_http_still_fetches_an_address_outside_the_blocked_ranges() {
        let _net = lock_net();
        ssrf_test_support::ensure_ipv4_on_lo(ALLOWED_V4);
        let server = Server::bind(IpAddr::V4(ALLOWED_V4), fixed(ALLOWED_BODY));

        let response = http_get(&server.url("/ok")).expect("non-blocked address should be fetched");

        assert_eq!(server.count(), 1);
        assert_eq!(response.status, 200);
        assert_eq!(response.body, ALLOWED_BODY);
    }

    #[test]
    fn ssrf_http_follows_a_redirect_that_stays_outside_the_blocked_ranges() {
        let _net = lock_net();
        ssrf_test_support::ensure_ipv4_on_lo(ALLOWED_V4);
        let server = Server::bind(
            IpAddr::V4(ALLOWED_V4),
            std::sync::Arc::new(|path| {
                if path == "/jump" {
                    ssrf_test_support::HttpReply {
                        status: 302,
                        location: Some("/land".to_string()),
                        body: String::new(),
                    }
                } else {
                    ssrf_test_support::HttpReply {
                        status: 200,
                        location: None,
                        body: ALLOWED_BODY.to_string(),
                    }
                }
            }),
        );
        let response = http_get(&server.url("/jump")).expect("allowed redirect should be followed");

        assert!(server.count() >= 2, "redirect target was not requested");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, ALLOWED_BODY);
    }

    #[test]
    fn ssrf_http_refuses_ipv4_loopback_without_connecting() {
        let _net = lock_net();
        let server = Server::bind(IpAddr::V4(Ipv4Addr::LOCALHOST), fixed(SECRET_BODY));

        let result = http_get(&server.url("/secret"));

        ssrf_test_support::assert_secret_not_delivered(
            server.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(result.is_err(), "loopback fetch returned {result:?}");
    }

    #[test]
    fn ssrf_http_refuses_ipv6_loopback_without_connecting() {
        let _net = lock_net();
        let server = Server::bind(IpAddr::V6(Ipv6Addr::LOCALHOST), fixed(SECRET_BODY));

        let result = http_get(&server.url("/secret"));

        ssrf_test_support::assert_secret_not_delivered(
            server.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(result.is_err(), "ipv6 loopback fetch returned {result:?}");
    }

    #[test]
    fn ssrf_http_refuses_link_local_metadata_without_connecting() {
        let _net = lock_net();
        ssrf_test_support::ensure_ipv4_on_lo(METADATA_V4);
        let server = Server::bind(IpAddr::V4(METADATA_V4), fixed(SECRET_BODY));

        let result = http_get(&server.url("/latest/meta-data"));

        ssrf_test_support::assert_secret_not_delivered(
            server.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(result.is_err(), "metadata fetch returned {result:?}");
    }

    #[test]
    fn ssrf_http_refuses_a_name_that_resolves_to_loopback() {
        let _net = lock_net();
        let _hosts = HostsAlias::loopback();
        let server = Server::bind(IpAddr::V4(Ipv4Addr::LOCALHOST), fixed(SECRET_BODY));
        let url = format!("http://{LOOPBACK_NAME}:{}/secret", server.addr.port());

        let result = http_get(&url);

        ssrf_test_support::assert_secret_not_delivered(
            server.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(
            result.is_err(),
            "resolved loopback name returned {result:?}"
        );
    }

    #[test]
    fn ssrf_http_refuses_a_redirect_onto_loopback_without_connecting() {
        let _net = lock_net();
        ssrf_test_support::ensure_ipv4_on_lo(ALLOWED_V4);
        let secret = Server::bind(IpAddr::V4(Ipv4Addr::LOCALHOST), fixed(SECRET_BODY));
        let secret_url = secret.url("/secret");
        let redirector = Server::bind(
            IpAddr::V4(ALLOWED_V4),
            std::sync::Arc::new(move |_path| ssrf_test_support::HttpReply {
                status: 302,
                location: Some(secret_url.clone()),
                body: String::new(),
            }),
        );

        let result = http_get(&redirector.url("/jump"));

        assert!(
            redirector.count() >= 1,
            "the allowed redirector was not contacted"
        );
        ssrf_test_support::assert_secret_not_delivered(
            secret.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(
            result.is_err(),
            "redirect onto loopback returned {result:?}"
        );
    }

    #[test]
    fn ssrf_http_refuses_a_redirect_onto_metadata_without_connecting() {
        let _net = lock_net();
        ssrf_test_support::ensure_ipv4_on_lo(ALLOWED_V4);
        ssrf_test_support::ensure_ipv4_on_lo(METADATA_V4);
        let secret = Server::bind(IpAddr::V4(METADATA_V4), fixed(SECRET_BODY));
        let secret_url = secret.url("/latest/meta-data");
        let redirector = Server::bind(
            IpAddr::V4(ALLOWED_V4),
            std::sync::Arc::new(move |_path| ssrf_test_support::HttpReply {
                status: 302,
                location: Some(secret_url.clone()),
                body: String::new(),
            }),
        );

        let result = http_get(&redirector.url("/jump"));

        assert!(
            redirector.count() >= 1,
            "the allowed redirector was not contacted"
        );
        ssrf_test_support::assert_secret_not_delivered(
            secret.count(),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(
            result.is_err(),
            "redirect onto metadata returned {result:?}"
        );
    }

    #[test]
    fn ssrf_http_refuses_when_a_redirect_hostname_rebinds_to_loopback() {
        let _net = lock_net();
        let harness = RebindHarness::start();

        let result = http_get(&harness.start_url);

        ssrf_test_support::assert_secret_not_delivered(
            harness
                .secret_hits
                .load(std::sync::atomic::Ordering::SeqCst),
            result.as_ref().ok().map(|r| r.body.as_str()),
        );
        assert!(result.is_err(), "rebinding redirect returned {result:?}");
    }
}
