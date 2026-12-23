//! Guard for requests to addresses chosen by other people (sound links in file names, an
//! imported FxTwitter endpoint): only public internet addresses, on every hop.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

/// Which addresses a guarded client may talk to ([`is_public_ip`], except in tests).
pub type AllowIp = fn(IpAddr) -> bool;

/// A globally routable unicast address: not loopback, private, link-local, carrier-grade NAT
/// (which is also Tailscale's range), multicast or reserved.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = v6.segments();
            // NAT64 carries an IPv4 address in its last 32 bits.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let [.., a, b, c, d] = v6.octets();
                return is_public_v4(Ipv4Addr::new(a, b, c, d));
            }
            // Only 2000::/3 is global unicast; 6to4, Teredo and documentation are inside it.
            (s[0] & 0xe000) == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0x0db8))
        }
    }
}

fn is_public_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

/// `http(s)` whose host, when written as an address, is allowed. Names are checked when they
/// are resolved, by the client from [`client_builder`].
pub fn url_allowed(url: &Url, allow: AllowIp) -> bool {
    matches!(url.scheme(), "http" | "https")
        && match url.host() {
            Some(Host::Domain(name)) => !name.is_empty(),
            Some(Host::Ipv4(ip)) => allow(ip.into()),
            Some(Host::Ipv6(ip)) => allow(ip.into()),
            None => false,
        }
}

struct Guarded(AllowIp);

impl Resolve for Guarded {
    fn resolve(&self, name: Name) -> Resolving {
        let allow = self.0;
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            // One private answer condemns the name: the client may try any of them.
            if addrs.is_empty() || !addrs.iter().all(|a| allow(a.ip())) {
                return Err(format!("{} is not a public address", name.as_str()).into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// A client that only connects to allowed addresses, including after redirects. It ignores
/// proxies, which would resolve names out of its sight. Check the first URL with
/// [`url_allowed`].
pub fn client_builder(allow: AllowIp) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(Guarded(allow)))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if url_allowed(attempt.url(), allow) {
                attempt.follow()
            } else {
                attempt.error("redirect to an address that is not public")
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_global_addresses_are_public() {
        for ip in [
            "1.1.1.1",
            "93.184.216.34",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fd7a:115c:a1e0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "2001:db8::1",
            "::10.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn literal_hosts_are_checked_in_any_spelling() {
        let ok = |u: &str| url_allowed(&Url::parse(u).unwrap(), is_public_ip);
        assert!(ok("https://files.catbox.moe/a.mp3"));
        assert!(!ok("http://127.1/a"));
        assert!(!ok("http://2130706433/a"));
        assert!(!ok("http://[::1]:8451/a"));
        assert!(!ok("ftp://1.1.1.1/a"));
    }

    #[tokio::test]
    async fn names_that_resolve_to_private_addresses_are_refused() {
        let client = client_builder(is_public_ip).build().unwrap();
        let err = client.get("http://localhost:9/").send().await.unwrap_err();
        assert!(
            format!("{err:?}").contains("not a public address"),
            "{err:?}"
        );
    }
}
