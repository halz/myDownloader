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

/// An address of this machine with the name of the interface that has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfAddr {
    pub name: String,
    pub ip: IpAddr,
}

impl IfAddr {
    pub fn new(name: &str, ip: IpAddr) -> IfAddr {
        IfAddr {
            name: name.to_string(),
            ip,
        }
    }
}

/// How the tailnet interface is recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    MacOs,
    Other,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else {
            Os::Other
        }
    }
}

/// Is this interface Tailscale's? Linux and Windows: its name says so
/// (`tailscale0`, `Tailscale`); a Linux host therefore needs Tailscale's
/// default interface name (a custom `--tun` name is not recognised). macOS names it `utunN`, like other tunnels;
/// there any `utun` that carries an address of the tailnet ranges qualifies.
pub fn is_tailnet_interface(name: &str, os: Os) -> bool {
    match os {
        Os::MacOs => name.to_ascii_lowercase().starts_with("utun"),
        _ => name.to_ascii_lowercase().contains("tailscale"),
    }
}

/// The addresses to listen on, from every address the machine has: tailnet
/// addresses on a tailnet interface. An address in the range on another
/// interface (a LAN that happens to use 100.64/10, a container network) is
/// not ours to bind or advertise. With the test switch also loopback.
pub fn select_bind_addresses(all: &[IfAddr], tuning: &Tuning, os: Os) -> Vec<IpAddr> {
    let mut v: Vec<IpAddr> = all
        .iter()
        .filter(|a| {
            (is_tailnet_ip(&a.ip) && is_tailnet_interface(&a.name, os))
                || (tuning.allow_loopback && loopback_only(&a.ip))
        })
        .map(|a| a.ip)
        .collect();
    v.sort_by_key(|a| (a.is_ipv6(), *a));
    v.dedup();
    v
}

/// Where the machine's interface addresses come from.
pub trait AddressSource: Send + Sync {
    fn addresses(&self) -> Vec<IfAddr>;
}

/// The real interfaces (no CLI, no network access).
pub struct SystemAddresses;

impl AddressSource for SystemAddresses {
    fn addresses(&self) -> Vec<IfAddr> {
        if_addrs::get_if_addrs()
            .map(|v| {
                v.into_iter()
                    .map(|i| IfAddr {
                        ip: i.ip(),
                        name: i.name,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A fixed list of addresses (tests): loopback on `lo`, anything else on a
/// Tailscale-named interface.
pub struct FixedAddresses(pub std::sync::Mutex<Vec<IpAddr>>);

impl AddressSource for FixedAddresses {
    fn addresses(&self) -> Vec<IfAddr> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|ip| IfAddr {
                name: if loopback_only(ip) {
                    "lo"
                } else {
                    "tailscale0"
                }
                .to_string(),
                ip: *ip,
            })
            .collect()
    }
}

/// A fixed list of interfaces (tests).
pub struct FixedInterfaces(pub std::sync::Mutex<Vec<IfAddr>>);

impl AddressSource for FixedInterfaces {
    fn addresses(&self) -> Vec<IfAddr> {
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

    fn ifa(n: &str, a: &str) -> IfAddr {
        IfAddr::new(n, ip(a))
    }

    #[test]
    fn bind_selection_never_returns_other_addresses() {
        let all = vec![
            ifa("eth0", "0.0.0.0"),
            ifa("eth0", "::"),
            ifa("lo", "127.0.0.1"),
            ifa("lo", "::1"),
            ifa("eth0", "192.168.0.4"),
            ifa("tailscale0", "100.90.1.2"),
            ifa("tailscale0", "fe80::1"),
            ifa("tailscale0", "fd7a:115c:a1e0::5"),
            ifa("eth0", "203.0.113.9"),
        ];
        let strict = select_bind_addresses(&all, &Tuning::default(), Os::Linux);
        assert_eq!(strict, vec![ip("100.90.1.2"), ip("fd7a:115c:a1e0::5")]);
        let t = Tuning {
            allow_loopback: true,
            ..Tuning::default()
        };
        let test = select_bind_addresses(&all, &t, Os::Linux);
        assert!(test.contains(&ip("127.0.0.1")));
        assert!(!test.contains(&ip("0.0.0.0")) && !test.contains(&ip("192.168.0.4")));
    }

    #[test]
    fn an_address_in_the_range_on_another_interface_is_ignored() {
        let t = Tuning::default();
        // Linux: a LAN, a container bridge and a VPN using 100.64/10 or the ULA range.
        let linux = vec![
            ifa("eth0", "100.100.5.5"),
            ifa("docker0", "100.64.0.1"),
            ifa("wg0", "fd7a:115c:a1e0::9"),
            ifa("tailscale0", "100.101.102.103"),
        ];
        assert_eq!(
            select_bind_addresses(&linux, &t, Os::Linux),
            vec![ip("100.101.102.103")]
        );
        assert!(select_bind_addresses(&linux[..3], &t, Os::Linux).is_empty());
        // Windows: the adapter is called "Tailscale".
        let win = vec![
            ifa("Ethernet", "100.100.5.5"),
            ifa("Tailscale", "100.70.0.2"),
            ifa("Tailscale", "fd7a:115c:a1e0::2"),
        ];
        assert_eq!(
            select_bind_addresses(&win, &t, Os::Windows),
            vec![ip("100.70.0.2"), ip("fd7a:115c:a1e0::2")]
        );
        // macOS: utun* with an address in the range; en0 and lo0 never.
        let mac = vec![
            ifa("en0", "100.100.5.5"),
            ifa("utun4", "100.88.1.1"),
            ifa("utun4", "fe80::1"),
            ifa("utun2", "10.8.0.2"),
            ifa("lo0", "100.64.0.9"),
        ];
        assert_eq!(
            select_bind_addresses(&mac, &t, Os::MacOs),
            vec![ip("100.88.1.1")]
        );
        // An interface named like one of Tailscale's on the wrong OS does not count.
        assert!(select_bind_addresses(&[ifa("utun4", "100.88.1.1")], &t, Os::Linux).is_empty());
        assert!(
            select_bind_addresses(&[ifa("tailscale0", "100.88.1.1")], &t, Os::MacOs).is_empty()
        );
        // The name is matched without regard to case.
        assert!(is_tailnet_interface("TAILSCALE0", Os::Linux));
    }
}
