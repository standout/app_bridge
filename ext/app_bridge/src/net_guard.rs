//! Keeps connector HTTP traffic away from host-internal destinations.
//!
//! Hostnames are checked by the client's DNS resolver, so the addresses that
//! are checked are the ones the connection uses. IP-literal hosts never reach
//! the resolver, so they are checked on the initial URL and on every redirect.
//!
//! A configured proxy is dialed by that same client. When `HTTP_PROXY`,
//! `HTTPS_PROXY`, or `ALL_PROXY` names a host such as `localhost`, the system
//! resolver's addresses are pinned ahead of the destination guard. The guard
//! still refuses that name when it is the request or a redirect target.

use reqwest::blocking::{Client, ClientBuilder};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Url};
use std::cell::Cell;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationPolicy {
    PublicOnly,
    #[cfg(test)]
    Unrestricted,
}

impl Default for DestinationPolicy {
    fn default() -> Self {
        Self::PublicOnly
    }
}

/// Builds the HTTP client and the proxy-host pins that client will dial.
///
/// The pins are resolved once, here, and kept with the client. Later URL
/// checks use this map, so a request does not look up proxy DNS and does not
/// wait on any other request's lookup.
pub fn build_client(policy: DestinationPolicy) -> (Client, Arc<PinnedProxyAddrs>) {
    match policy {
        DestinationPolicy::PublicOnly => build_public_client(),
        #[cfg(test)]
        DestinationPolicy::Unrestricted => {
            // Wait until a test has restored the proxy environment. Reqwest
            // reads it while the client is built; that read does not resolve DNS.
            let _env_lock = env_lock();
            (Client::new(), Arc::new(PinnedProxyAddrs::new()))
        }
    }
}

fn build_public_client() -> (Client, Arc<PinnedProxyAddrs>) {
    loop {
        let snapshot = snapshot_proxy_env();
        // DNS runs without the environment lock so another client build or URL
        // check is not stuck behind a slow proxy lookup.
        let pins = Arc::new(resolve_proxy_pins_from(&snapshot));
        let _env_lock = env_lock();
        if snapshot_proxy_env() != snapshot {
            continue;
        }
        let builder =
            install_destination_guard(Client::builder(), DestinationPolicy::PublicOnly, &pins);
        let client = builder.build().expect("failed to build HTTP client");
        return (client, pins);
    }
}

/// Applies the public-destination guard to a client that also carries extra
/// TLS material. `Unrestricted` leaves the builder unchanged. The pin map is
/// the one captured with the process client, so the proxy dial and URL checks
/// agree.
pub(crate) fn install_destination_guard(
    mut builder: ClientBuilder,
    policy: DestinationPolicy,
    pins: &Arc<PinnedProxyAddrs>,
) -> ClientBuilder {
    if policy != DestinationPolicy::PublicOnly {
        return builder;
    }
    let redirect_pins = Arc::clone(pins);
    builder = builder
        .dns_resolver(Arc::new(GuardedResolver))
        .redirect(redirect::Policy::custom(move |attempt| {
            guarded_redirect(attempt, &redirect_pins)
        }));
    for (host, addrs) in pins.iter() {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    builder
}

/// Refuses URLs whose host is an IP literal in a blocked range, or a proxy
/// hostname in `pins`.
pub fn check_url(
    policy: DestinationPolicy,
    pins: &PinnedProxyAddrs,
    url: &str,
) -> Result<(), String> {
    match policy {
        DestinationPolicy::PublicOnly => {
            let parsed = Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
            check_destination(&parsed, pins)
        }
        #[cfg(test)]
        DestinationPolicy::Unrestricted => Ok(()),
    }
}

fn check_literal_host(url: &Url) -> Result<(), String> {
    let host = url.host_str().unwrap_or_default();
    let ip = match host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        Ok(ip) => ip,
        Err(_) => return Ok(()),
    };
    if is_blocked(ip) {
        Err(blocked_message(ip))
    } else {
        Ok(())
    }
}

fn check_destination(url: &Url, pins: &PinnedProxyAddrs) -> Result<(), String> {
    check_literal_host(url)?;
    let host = url.host_str().unwrap_or("");
    if let Some(addrs) = pins.get(host) {
        if let Some(blocked) = addrs.iter().find(|addr| is_blocked(addr.ip())) {
            return Err(blocked_message(blocked.ip()));
        }
    }
    Ok(())
}

fn guarded_redirect(attempt: redirect::Attempt, pins: &PinnedProxyAddrs) -> redirect::Action {
    if attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.error("too many redirects");
    }
    match check_destination(attempt.url(), pins) {
        Ok(()) => attempt.follow(),
        Err(message) => attempt.error(message),
    }
}

/// Resolves destination names and refuses blocked addresses.
///
/// A proxy hostname that would be blocked is pinned in `build_client` from
/// the system resolver. Reqwest serves that pin before calling this resolver,
/// so the proxy dial is not treated as a destination lookup.
struct GuardedResolver;

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if let Some(blocked) = addrs.iter().find(|addr| is_blocked(addr.ip())) {
                return Err(blocked_message(blocked.ip()).into());
            }
            let addrs: Addrs = Box::new(addrs.into_iter());
            Ok(addrs)
        })
    }
}

fn blocked_message(ip: IpAddr) -> String {
    format!("destination address {ip} is not allowed")
}

fn is_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => is_blocked_v6(v6),
    }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_loopback()
        || ip.is_link_local()
        || octets[0] == 0
        || ip.is_broadcast()
        // Alibaba Cloud metadata service.
        || ip == Ipv4Addr::new(100, 100, 100, 200)
}

fn is_blocked_v6(ip: Ipv6Addr) -> bool {
    if let IpAddr::V4(v4) = ip.to_canonical() {
        return is_blocked_v4(v4);
    }
    let segments = ip.segments();
    // NAT64 well-known prefix embeds an IPv4 address in the low 32 bits.
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [.., a, b, c, d] = ip.octets();
        return is_blocked_v4(Ipv4Addr::new(a, b, c, d));
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || (segments[0] & 0xffc0) == 0xfe80
        // AWS IPv6 instance metadata service.
        || ip == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
}

pub type PinnedProxyAddrs = HashMap<String, Vec<SocketAddr>>;

const PROXY_ENV_KEYS: &[&str] = &[
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "REQUEST_METHOD",
];

static PROXY_ENV: Mutex<()> = Mutex::new(());

thread_local! {
    static PROXY_ENV_HELD: Cell<bool> = const { Cell::new(false) };
}

struct EnvLock {
    _guard: MutexGuard<'static, ()>,
}

impl Drop for EnvLock {
    fn drop(&mut self) {
        PROXY_ENV_HELD.with(|held| held.set(false));
    }
}

/// Serializes a snapshot of the proxy environment. Re-entrant on the thread
/// that already holds it, so a test can publish those variables and then build
/// a client. The lock is not held across DNS.
fn env_lock() -> Option<EnvLock> {
    if PROXY_ENV_HELD.with(|held| held.get()) {
        return None;
    }
    let guard = PROXY_ENV.lock().unwrap_or_else(|err| err.into_inner());
    PROXY_ENV_HELD.with(|held| held.set(true));
    Some(EnvLock { _guard: guard })
}

fn snapshot_proxy_env() -> HashMap<String, String> {
    let _env_lock = env_lock();
    PROXY_ENV_KEYS
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_string(), value))
        })
        .collect()
}

/// Hostnames of `HTTP_PROXY`, `HTTPS_PROXY`, and `ALL_PROXY` that the system
/// resolver maps to a blocked address, with those addresses (blocked first).
///
/// Each call reads the environment and resolves again. A failed lookup is not
/// remembered, so the next client build tries the proxy hostname once more.
/// IP literals are omitted: reqwest never asks the resolver for them. Reqwest
/// also ignores `HTTP_PROXY` when `REQUEST_METHOD` is set, and this follows that.
fn resolve_proxy_pins() -> PinnedProxyAddrs {
    resolve_proxy_pins_from(&snapshot_proxy_env())
}

fn resolve_proxy_pins_from(env: &HashMap<String, String>) -> PinnedProxyAddrs {
    let mut pins = HashMap::new();
    for url in env_proxy_urls(env) {
        let Some(host) = url.host_str() else {
            continue;
        };
        if host.parse::<IpAddr>().is_ok() {
            continue;
        }
        let host = host.to_ascii_lowercase();
        if pins.contains_key(&host) {
            continue;
        }
        let port = url.port_or_known_default().unwrap_or(0);
        let Ok(found) = (host.as_str(), port).to_socket_addrs() else {
            continue;
        };
        let mut addrs: Vec<SocketAddr> = found.map(|addr| SocketAddr::new(addr.ip(), 0)).collect();
        if !addrs.iter().any(|addr| is_blocked(addr.ip())) {
            continue;
        }
        addrs.sort_by_key(|addr| (!is_blocked(addr.ip()), addr.ip()));
        addrs.dedup();
        pins.insert(host, addrs);
    }
    pins
}

fn env_proxy_urls(env: &HashMap<String, String>) -> Vec<Url> {
    let all = match proxy_var_status(env, "ALL_PROXY") {
        VarStatus::Valid(url) => Some(url),
        VarStatus::Missing | VarStatus::Invalid => match proxy_var_status(env, "all_proxy") {
            VarStatus::Valid(url) => Some(url),
            VarStatus::Missing | VarStatus::Invalid => None,
        },
    };
    let mut http = all.clone();
    let mut https = all;
    if !cgi_request(env) {
        apply_proxy_override(env, &mut http, "HTTP_PROXY", "http_proxy");
    }
    apply_proxy_override(env, &mut https, "HTTPS_PROXY", "https_proxy");

    let mut urls = Vec::new();
    if let Some(url) = http {
        urls.push(url);
    }
    if let Some(url) = https {
        urls.push(url);
    }
    urls
}

fn apply_proxy_override(
    env: &HashMap<String, String>,
    slot: &mut Option<Url>,
    primary: &str,
    fallback: &str,
) {
    match proxy_var_status(env, primary) {
        VarStatus::Valid(url) => *slot = Some(url),
        VarStatus::Invalid | VarStatus::Missing => {
            if let VarStatus::Valid(url) = proxy_var_status(env, fallback) {
                *slot = Some(url);
            }
        }
    }
}

enum VarStatus {
    Missing,
    Invalid,
    Valid(Url),
}

fn proxy_var_status(env: &HashMap<String, String>, key: &str) -> VarStatus {
    match env.get(key) {
        None => VarStatus::Missing,
        Some(value) if value.trim().is_empty() => VarStatus::Invalid,
        Some(value) => match parse_proxy_value(value) {
            Some(url) => VarStatus::Valid(url),
            None => VarStatus::Invalid,
        },
    }
}

fn parse_proxy_value(raw: &str) -> Option<Url> {
    let url = Url::parse(raw)
        .ok()
        .or_else(|| Url::parse(&format!("http://{raw}")).ok())?;
    match url.scheme() {
        "http" | "https" => Some(url),
        _ => None,
    }
}

fn cgi_request(env: &HashMap<String, String>) -> bool {
    env.contains_key("REQUEST_METHOD")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_internal_addresses() {
        for ip in [
            "127.0.0.1",
            "127.1.2.3",
            "0.0.0.0",
            "169.254.169.254",
            "100.100.100.200",
            "::1",
            "::",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "fd00:ec2::254",
        ] {
            assert!(is_blocked(ip.parse().unwrap()), "{ip} should be blocked");
        }
    }

    #[test]
    fn allows_other_addresses() {
        for ip in ["192.0.2.10", "93.184.216.34", "2606:2800:220:1::1"] {
            assert!(!is_blocked(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[test]
    fn checks_literal_hosts_in_any_spelling() {
        for url in [
            "http://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://[::1]/",
            "http://[::ffff:7f00:1]/",
            "http://169.254.169.254/latest/meta-data",
        ] {
            assert!(
                check_url(DestinationPolicy::PublicOnly, &PinnedProxyAddrs::new(), url).is_err(),
                "{url} should be refused"
            );
        }
        assert!(check_url(
            DestinationPolicy::PublicOnly,
            &PinnedProxyAddrs::new(),
            "https://example.com/"
        )
        .is_ok());
    }

    #[test]
    fn pins_a_localhost_proxy_and_skips_ip_literals() {
        let _lock = env_lock();
        {
            let _env = ProxyEnv::isolate(&[("HTTP_PROXY", "http://user:secret@localhost:9")]);
            let pins = resolve_proxy_pins();
            let addrs = pins.get("localhost").expect("localhost should be pinned");
            assert!(addrs
                .iter()
                .any(|addr| addr.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)));
            assert!(addrs.iter().all(|addr| is_blocked(addr.ip())));
            assert!(check_url(
                DestinationPolicy::PublicOnly,
                &pins,
                "http://localhost/secret"
            )
            .is_err());
            assert!(
                check_url(DestinationPolicy::PublicOnly, &pins, "https://example.com/").is_ok()
            );
        }
        {
            let _env = ProxyEnv::isolate(&[("HTTP_PROXY", "http://127.0.0.1:9")]);
            let pins = resolve_proxy_pins();
            assert!(pins.is_empty());
            assert!(check_url(
                DestinationPolicy::PublicOnly,
                &pins,
                "http://localhost/secret"
            )
            .is_ok());
        }
    }

    #[test]
    fn follows_reqwest_proxy_env_rules() {
        let _lock = env_lock();
        {
            let _env = ProxyEnv::isolate(&[
                ("REQUEST_METHOD", "GET"),
                ("HTTP_PROXY", "http://localhost:9"),
                ("http_proxy", "http://localhost:8"),
            ]);
            assert!(
                resolve_proxy_pins().is_empty(),
                "CGI ignores HTTP_PROXY and http_proxy"
            );
        }
        {
            let _env = ProxyEnv::isolate(&[
                ("REQUEST_METHOD", "GET"),
                ("HTTPS_PROXY", "http://localhost:9"),
            ]);
            assert!(resolve_proxy_pins().contains_key("localhost"));
        }
        {
            let _env = ProxyEnv::isolate(&[
                ("ALL_PROXY", "http://127.0.0.1:9"),
                ("http_proxy", "http://localhost:9"),
            ]);
            assert!(resolve_proxy_pins().contains_key("localhost"));
        }
        {
            let _env = ProxyEnv::isolate(&[("ALL_PROXY", "http://localhost:9")]);
            assert!(resolve_proxy_pins().contains_key("localhost"));
        }
        {
            let _env = ProxyEnv::isolate(&[("ALL_PROXY", "socks5://localhost:1080")]);
            assert!(
                resolve_proxy_pins().is_empty(),
                "socks proxies are not used without the socks feature"
            );
        }
    }

    #[test]
    fn connects_through_a_proxy_named_localhost() {
        assert_fetches_via_local_proxy("HTTP_PROXY", "localhost");
        assert_fetches_via_local_proxy("ALL_PROXY", "localhost");
        assert_fetches_via_local_proxy("HTTP_PROXY", "127.0.0.1");
    }

    #[test]
    fn refuses_a_redirect_to_the_pinned_proxy_host() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://localhost/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });

        let _lock = env_lock();
        let _env = ProxyEnv::isolate(&[("HTTP_PROXY", &format!("http://localhost:{port}"))]);
        let (client, _pins) = build_client(DestinationPolicy::PublicOnly);
        let err = client
            .get("http://example.com/from-proxy")
            .send()
            .expect_err("redirect to the proxy hostname should be refused");
        let mut message = err.to_string();
        let mut source = std::error::Error::source(&err);
        while let Some(inner) = source {
            message.push_str(inner.to_string().as_str());
            source = inner.source();
        }
        assert!(
            message.contains("not allowed"),
            "redirect error should name the blocked address, got {message}"
        );
        server.join().unwrap();
    }

    fn assert_fetches_via_local_proxy(env_key: &str, proxy_host: &str) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\npinned",
                )
                .unwrap();
        });

        let _lock = env_lock();
        let proxy_url = format!("http://{proxy_host}:{port}");
        let _env = ProxyEnv::isolate(&[(env_key, proxy_url.as_str())]);
        let (client, pins) = build_client(DestinationPolicy::PublicOnly);
        if proxy_host == "localhost" {
            let refused = check_url(
                DestinationPolicy::PublicOnly,
                &pins,
                "http://localhost/secret",
            );
            assert!(
                refused.is_err(),
                "{env_key} must not make localhost a destination"
            );
        }
        let response = client
            .get("http://example.com/from-proxy")
            .send()
            .unwrap_or_else(|err| panic!("{env_key}={proxy_host} should dial the proxy: {err}"));
        assert_eq!(response.status(), 200, "{env_key}={proxy_host}");
        assert_eq!(response.text().unwrap(), "pinned");
        server.join().unwrap();
    }

    /// Saves and restores the process proxy environment. `set_var` / `remove_var`
    /// are unsafe because they race other threads; tests hold `env_lock` first.
    struct ProxyEnv {
        previous: Vec<(&'static str, Option<String>)>,
    }

    impl ProxyEnv {
        fn isolate(assignments: &[(&str, &str)]) -> Self {
            let previous = PROXY_ENV_KEYS
                .iter()
                .copied()
                .map(|key| (key, std::env::var(key).ok()))
                .collect();
            for key in PROXY_ENV_KEYS {
                unsafe { std::env::remove_var(key) };
            }
            for (key, value) in assignments {
                unsafe { std::env::set_var(key, value) };
            }
            Self { previous }
        }
    }

    impl Drop for ProxyEnv {
        fn drop(&mut self) {
            for (key, value) in &self.previous {
                match value {
                    Some(value) => unsafe { std::env::set_var(key, value) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }
}
