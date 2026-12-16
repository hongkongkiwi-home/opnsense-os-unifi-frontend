//! Source-address allowlist: a tiny CIDR matcher, mirroring the Python
//! proxy's `client_allowed` (invalid entries are skipped, not fatal).

use std::net::IpAddr;

#[derive(Debug, Clone)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    /// Parse `a.b.c.d/len` (the `/len` may be absent, meaning a single host).
    pub fn parse(entry: &str) -> Option<IpNet> {
        let (addr_part, prefix) = match entry.split_once('/') {
            Some((addr, len)) => {
                let len: u8 = len.trim().parse().ok()?;
                (addr, Some(len))
            }
            None => (entry, None),
        };
        let addr: IpAddr = addr_part.trim().parse().ok()?;
        let max = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        // A bare host entry means exactly that host. Prefix 0 would match
        // every address and silently disable the allowlist.
        let prefix = prefix.unwrap_or(max);
        if prefix > max {
            return None;
        }
        Some(IpNet { addr, prefix })
    }

    /// A network only matches addresses of its own family.
    pub fn contains(&self, peer: IpAddr) -> bool {
        match (self.addr, peer) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let net = u32::from(net);
                let ip = u32::from(ip);
                masked(net, self.prefix, 32) == masked(ip, self.prefix, 32)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let net = u128::from(net);
                let ip = u128::from(ip);
                masked128(net, self.prefix, 128) == masked128(ip, self.prefix, 128)
            }
            _ => false,
        }
    }
}

fn masked(value: u32, prefix: u8, bits: u8) -> u32 {
    if prefix == 0 {
        return 0;
    }
    let shift = bits - prefix;
    value >> shift << shift
}

fn masked128(value: u128, prefix: u8, bits: u8) -> u128 {
    if prefix == 0 {
        return 0;
    }
    let shift = bits - prefix;
    value >> shift << shift
}

/// True when `allow_cidrs` is empty (no restriction) or the peer is inside
/// one of the networks. Unparseable peers never match a non-empty list.
pub fn client_allowed(peer: &str, allow_cidrs: &[IpNet]) -> bool {
    if allow_cidrs.is_empty() {
        return true;
    }
    let address: IpAddr = match peer.parse() {
        Ok(addr) => addr,
        Err(_) => return false,
    };
    // A dual-stack listener hands IPv4 peers over as ::ffff:a.b.c.d;
    // compare them against IPv4 CIDRs in their native form (parity with
    // the MCP server's allowlist).
    let address = match address {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    };
    allow_cidrs.iter().any(|net| net.contains(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets(entries: &[&str]) -> Vec<IpNet> {
        entries.iter().map(|e| IpNet::parse(e).unwrap()).collect()
    }

    #[test]
    fn empty_list_allows_everything() {
        assert!(client_allowed("192.0.2.5", &[]));
    }

    #[test]
    fn a_bare_host_matches_only_that_host() {
        let list = nets(&["10.0.0.5"]);
        assert!(client_allowed("10.0.0.5", &list));
        assert!(!client_allowed("10.0.0.6", &list),
                "a bare host must not become /0");
        let v6 = nets(&["2001:db8::1"]);
        assert!(client_allowed("2001:db8::1", &v6));
        assert!(!client_allowed("2001:db8::2", &v6));
    }

    #[test]
    fn cidr_match_and_miss() {
        let list = nets(&["10.0.0.0/8"]);
        assert!(client_allowed("10.1.2.3", &list));
        assert!(!client_allowed("192.0.2.5", &list));
    }

    #[test]
    fn exact_host_and_prefix_zero() {
        let list = nets(&["192.0.2.5/32", "0.0.0.0/0"]);
        assert!(client_allowed("192.0.2.5", &list));
        assert!(client_allowed("203.0.113.9", &list));
    }

    #[test]
    fn ipv6_and_family_mismatch() {
        let list = nets(&["2001:db8::/32"]);
        assert!(client_allowed("2001:db8::1", &list));
        assert!(!client_allowed("10.0.0.1", &list));
    }

    #[test]
    fn v4_mapped_peers_match_v4_cidrs() {
        let list = nets(&["10.0.0.0/8"]);
        assert!(client_allowed("::ffff:10.1.2.3", &list));
        assert!(!client_allowed("::ffff:192.0.2.5", &list));
    }

    #[test]
    fn unparseable_peer_never_matches() {
        let list = nets(&["10.0.0.0/8"]);
        assert!(!client_allowed("not-an-ip", &list));
    }

    #[test]
    fn invalid_entries_are_skipped() {
        assert!(IpNet::parse("10.0.0.0/40").is_none());
        assert!(IpNet::parse("nope").is_none());
    }
}
