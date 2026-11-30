//! Tailnet addresses: which interface addresses the host may listen on and
//! which addresses a pairing offer may name.

use crate::Tuning;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 100.64.0.0/10 or fd7a:115c:a1e0::/48.
pub fn is_tailnet_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            o[0] == 100 && (o[1] & 0xC0) == 64
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Whether the host may bind `ip`: a tailnet address; with the test switch
/// (never reachable from settings or commands) also loopback.
pub fn bindable(ip: &IpAddr, tuning: &Tuning) -> bool {
    is_tailnet_ip(ip) || (tuning.allow_loopback && loopback_only(ip))
}

fn loopback_only(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => *v == Ipv4Addr::LOCALHOST,
        IpAddr::V6(v) => *v == Ipv6Addr::LOCALHOST,
    }
}

/// The addresses to listen on, from every address the machine has.
pub fn select_bind_addresses(all: &[IpAddr], tuning: &Tuning) -> Vec<IpAddr> {
    let mut v: Vec<IpAddr> = all
        .iter()
        .copied()
        .filter(|a| bindable(a, tuning))
        .collect();
    v.sort_by_key(|a| (a.is_ipv6(), *a));
    v.dedup();
    v
}

/// Where the machine's interface addresses come from.
pub trait AddressSource: Send + Sync {
    fn addresses(&self) -> Vec<IpAddr>;
}

/// The real interfaces (no CLI, no network access).
pub struct SystemAddresses;

impl AddressSource for SystemAddresses {
    fn addresses(&self) -> Vec<IpAddr> {
        if_addrs::get_if_addrs()
            .map(|v| v.into_iter().map(|i| i.ip()).collect())
            .unwrap_or_default()
    }
}

/// A fixed list (tests).
pub struct FixedAddresses(pub std::sync::Mutex<Vec<IpAddr>>);

impl AddressSource for FixedAddresses {
    fn addresses(&self) -> Vec<IpAddr> {
        self.0.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_tailnet_ranges_pass() {
        for ok in [
            "100.64.0.1",
            "100.101.102.103",
            "100.127.255.254",
            "fd7a:115c:a1e0::1",
            "fd7a:115c:a1e0:ab12:4843:cd96:6200:1",
        ] {
            assert!(is_tailnet_ip(&ip(ok)), "{ok}");
        }
        for bad in [
            "100.63.255.255",
            "100.128.0.1",
            "10.0.0.1",
            "192.168.1.5",
            "127.0.0.1",
            "0.0.0.0",
            "8.8.8.8",
            "::",
            "::1",
            "fe80::1",
            "fd7a:115c:a1e1::1",
            "fd7b:115c:a1e0::1",
            "2001:db8::1",
            "::ffff:100.64.0.1",
        ] {
            assert!(!is_tailnet_ip(&ip(bad)), "{bad}");
        }
    }

    #[test]
    fn bind_selection_never_returns_other_addresses() {
        let all: Vec<IpAddr> = [
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "::1",
            "192.168.0.4",
            "100.90.1.2",
            "fe80::1",
            "fd7a:115c:a1e0::5",
            "203.0.113.9",
        ]
        .iter()
        .map(|s| ip(s))
        .collect();
        let strict = select_bind_addresses(&all, &Tuning::default());
        assert_eq!(strict, vec![ip("100.90.1.2"), ip("fd7a:115c:a1e0::5")]);
        let t = Tuning {
            allow_loopback: true,
            ..Tuning::default()
        };
        let test = select_bind_addresses(&all, &t);
        assert!(test.contains(&ip("127.0.0.1")));
        assert!(!test.contains(&ip("0.0.0.0")) && !test.contains(&ip("192.168.0.4")));
    }
}
