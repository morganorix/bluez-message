//! Name resolution that keeps public addresses only, so no request reaches the local network.

use std::net::{IpAddr, Ipv4Addr};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

/// System resolver keeping public addresses only; literal IP hosts refused.
#[derive(Debug, Default)]
pub(super) struct SafeResolver(DefaultResolver);

impl Resolver for SafeResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().unwrap_or_default();
        if host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().is_ok() {
            return Err(ureq::Error::HostNotFound);
        }
        let mut out = self.empty();
        for address in self.0.resolve(uri, config, timeout)?.iter().filter(|address| public(address.ip())) {
            out.push(*address);
        }
        if out.is_empty() { Err(ureq::Error::HostNotFound) } else { Ok(out) }
    }
}

/// Globally routable address (neither local network, nor reserved, nor documentation, nor multicast).
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            let segments = v6.segments();
            // 2000::/3 only, without documentation, 6to4 and Teredo.
            segments[0] & 0xe000 == 0x2000 && !(segments[0] == 0x2001 && (segments[1] == 0x0db8 || segments[1] == 0)) && segments[0] != 0x2002
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [first, second, third, _] = ip.octets();
    let reserved = first == 0 || first >= 240 || (first == 100 && second & 0xc0 == 64) || (first == 192 && second == 0 && third == 0) || (first == 198 && second & 0xfe == 18);
    !(reserved || ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_broadcast() || ip.is_documentation() || ip.is_multicast())
}

#[cfg(test)]
mod tests {
    use ureq::http::Uri;
    use ureq::unversioned::resolver::Resolver;
    use ureq::unversioned::transport::NextTimeout;

    use crate::view::widget::preview::fetch::agent;

    use super::*;

    #[test]
    fn local_addresses_refused() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "192.0.0.8",
            "198.18.0.1", "240.0.0.1", "255.255.255.255", "224.0.0.1", "192.0.2.1", "::1", "::", "fe80::1", "fc00::1", "fd12::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "2001:db8::1", "2002:a00:1::", "2001::1", "ff02::1", "64:ff9b::a00:1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["93.184.215.14", "1.1.1.1", "2606:4700::1111", "::ffff:93.184.215.14"] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn literal_ip_hosts_refused() {
        let agent = agent();
        let resolver = SafeResolver::default();
        let never = NextTimeout { after: ureq::unversioned::transport::time::Duration::NotHappening, reason: ureq::Timeout::Global };
        for url in ["https://127.0.0.1/", "https://[::1]:8443/", "https://93.184.215.14/"] {
            let uri: Uri = url.parse().unwrap();
            assert!(matches!(resolver.resolve(&uri, agent.config(), never), Err(ureq::Error::HostNotFound)), "{url}");
        }
    }
}
