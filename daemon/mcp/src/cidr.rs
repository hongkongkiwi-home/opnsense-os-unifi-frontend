//! Source-address allowlist, mirroring the proxy daemon's CIDR matching:
//! a dual-stack listener hands IPv4 peers over as ::ffff:a.b.c.d, so those
//! are compared against IPv4 CIDRs in their native form.

use std::net::IpAddr;

fn parse_ip(value: &str) -> Option<IpAddr> {
    value.parse().ok()
}

fn unmap(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

enum Network {
    V4(u32, u32),
    V6(u128, u128),
}

fn parse_network(entry: &str) -> Option<Network> {
    let (address, bits) = match entry.split_once('/') {
        Some((address, bits)) => (address, bits.parse::<u32>().ok()?),
        None => (entry, u32::MAX),
    };
    match parse_ip(address)? {
        IpAddr::V4(v4) => {
            let bits = if bits == u32::MAX { 32 } else { bits.min(32) };
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            Some(Network::V4(u32::from(v4) & mask, mask))
        }
        IpAddr::V6(v6) => {
            let bits = if bits == u32::MAX { 128 } else { bits.min(128) };
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            Some(Network::V6(u128::from_be_bytes(v6.octets()) & mask, mask))
        }
    }
}

/// True when `peer` falls inside any of `allow_cidrs`; an empty list allows
/// everything. Invalid entries are skipped, like the Python helper.
pub fn client_allowed(peer: &str, allow_cidrs: &[String]) -> bool {
    if allow_cidrs.is_empty() {
        return true;
    }
    let Some(address) = parse_ip(peer) else {
        return false;
    };
    let address = unmap(address);
    for entry in allow_cidrs {
        match parse_network(entry) {
            Some(Network::V4(net, mask)) => {
                if let IpAddr::V4(v4) = address {
                    if u32::from(v4) & mask == net {
                        return true;
                    }
                }
            }
            Some(Network::V6(net, mask)) => {
                if let IpAddr::V6(v6) = address {
                    if u128::from_be_bytes(v6.octets()) & mask == net {
                        return true;
                    }
                }
            }
            None => continue,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cidrs(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn empty_list_allows_everything() {
        assert!(client_allowed("10.1.2.3", &[]));
    }

    #[test]
    fn v4_cidr_matching() {
        let allow = cidrs(&["127.0.0.0/8", "192.168.1.0/24"]);
        assert!(client_allowed("127.0.0.1", &allow));
        assert!(client_allowed("192.168.1.77", &allow));
        assert!(!client_allowed("192.168.2.77", &allow));
        assert!(!client_allowed("not-an-ip", &allow));
    }

    #[test]
    fn ipv4_mapped_peers_match_v4_rules() {
        let allow = cidrs(&["127.0.0.0/8"]);
        assert!(client_allowed("::ffff:127.0.0.1", &allow));
        assert!(!client_allowed("::1", &allow));
    }

    #[test]
    fn v6_cidr_matching() {
        let allow = cidrs(&["fe80::/10"]);
        assert!(client_allowed("fe80::1", &allow));
        assert!(!client_allowed("2001:db8::1", &allow));
    }

    #[test]
    fn bare_host_entries_match_one_address() {
        let allow = cidrs(&["10.0.0.5"]);
        assert!(client_allowed("10.0.0.5", &allow));
        assert!(!client_allowed("10.0.0.6", &allow));
    }
}
