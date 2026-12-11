//! DNS-rebinding-safe outbound delivery for app-configured event webhooks.
//!
//! `check_hook_url` validates the webhook URL string at config time, but a domain
//! that passes the string check can still resolve to a loopback/private/link-local
//! address at delivery time (DNS rebinding, or DNS simply changing later). Delivery
//! therefore resolves the host itself, rejects private targets, and pins the HTTP
//! client to the validated address so the connection cannot silently re-resolve.
//! SNI and the Host header keep the original domain.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use anyhow::{anyhow, bail};

/// True when an address must never receive a webhook delivery: loopback, private,
/// link-local, CGNAT, broadcast, documentation, multicast, v4-mapped-v6 wrapping a
/// blocked v4, and other non-public space.
pub fn ip_blocked(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_blocked(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4_blocked(&v4);
            }
            let s = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (s[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || (s[0] & 0xff00) == 0xff00 // multicast ff00::/8
        }
    }
}

fn v4_blocked(v4: &Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_documentation()
        || o[0] == 0 // "this" network
        || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT 100.64/10
        || o[0] >= 224 // multicast + reserved
}

/// Parse `url`, and when its host is a domain, resolve it and return a client pinned
/// to a validated public address. IP-literal hosts pass through unpinned: they were
/// gated at config time (owners may legitimately point at internal services).
pub async fn pinned_client(url: &str) -> anyhow::Result<(reqwest::Client, url::Url)> {
    let parsed = url::Url::parse(url).map_err(|e| anyhow!("webhook url 解析失败: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("webhook url 缺少主机名"))?
        .to_string();
    if parsed.host().map_or(true, |h| !matches!(h, url::Host::Domain(_))) {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        return Ok((client, parsed));
    }
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| anyhow!("webhook url 缺少端口"))?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| anyhow!("webhook 域名解析失败: {e}"))?
        .collect();
    let good: Vec<SocketAddr> = addrs.into_iter().filter(|a| !ip_blocked(&a.ip())).collect();
    if good.is_empty() {
        bail!("webhook 域名解析结果全部是内网/保留地址，拒绝投递");
    }
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    for a in good {
        b = b.resolve(&host, a);
    }
    Ok((b.build()?, parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn blocks_private_and_special() {
        for s in [
            "127.0.0.1", "10.0.0.5", "172.16.3.4", "192.168.1.1", "169.254.169.254",
            "100.64.0.1", "0.0.0.0", "255.255.255.255", "224.0.0.1", "192.0.2.1",
            "::1", "::", "fc00::1", "fe80::1", "ff02::1", "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
        ] {
            assert!(ip_blocked(&IpAddr::from_str(s).unwrap()), "{s} must be blocked");
        }
    }

    #[test]
    fn allows_public() {
        for s in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8"] {
            assert!(!ip_blocked(&IpAddr::from_str(s).unwrap()), "{s} must be allowed");
        }
    }

    #[tokio::test]
    async fn localhost_never_delivers() {
        let r = pinned_client("http://localhost:9999/hook").await;
        assert!(r.is_err(), "localhost must be rejected at delivery time");
    }
}
