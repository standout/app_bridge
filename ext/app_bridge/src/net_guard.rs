//! Keeps connector HTTP traffic away from host-internal destinations.
//!
//! Hostnames are checked by the client's DNS resolver, so the addresses that
//! are checked are the ones the connection uses. IP-literal hosts never reach
//! the resolver, so they are checked on the initial URL and on every redirect.

use reqwest::blocking::Client;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Url};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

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

pub fn build_client(policy: DestinationPolicy) -> Client {
    match policy {
        DestinationPolicy::PublicOnly => Client::builder()
            .dns_resolver(Arc::new(GuardedResolver))
            .redirect(redirect::Policy::custom(guarded_redirect))
            .build()
            .expect("failed to build HTTP client"),
        #[cfg(test)]
        DestinationPolicy::Unrestricted => Client::new(),
    }
}

/// Refuses URLs whose host is an IP literal in a blocked range.
pub fn check_url(policy: DestinationPolicy, url: &str) -> Result<(), String> {
    match policy {
        DestinationPolicy::PublicOnly => {
            let parsed = Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
            check_literal_host(&parsed)
        }
        #[cfg(test)]
        DestinationPolicy::Unrestricted => Ok(()),
    }
}

fn check_literal_host(url: &Url) -> Result<(), String> {
    let host = url.host_str().unwrap_or_default();
    let ip = match host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(ip) => ip,
        Err(_) => return Ok(()),
    };
    if is_blocked(ip) {
        Err(blocked_message(ip))
    } else {
        Ok(())
    }
}

fn guarded_redirect(attempt: redirect::Attempt) -> redirect::Action {
    if attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.error("too many redirects");
    }
    match check_literal_host(attempt.url()) {
        Ok(()) => attempt.follow(),
        Err(message) => attempt.error(message),
    }
}

struct GuardedResolver;

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .collect();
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
                check_url(DestinationPolicy::PublicOnly, url).is_err(),
                "{url} should be refused"
            );
        }
        assert!(check_url(DestinationPolicy::PublicOnly, "https://example.com/").is_ok());
    }
}
