//! Tailscale address ranges, and on macOS the Mac's own tailnet addresses.
//!
//! Tailscale gives each node one IPv4 address in the CGNAT range
//! 100.64.0.0/10 and one IPv6 address in fd7a:115c:a1e0::/48. The Mac binds
//! only those, and the client talks only to them, so sync never leaves the
//! tailnet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub fn is_tailnet_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

pub fn is_tailnet_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
}

pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_tailnet_v4(ip),
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map_or_else(|| is_tailnet_v6(ip), is_tailnet_v4),
    }
}

/// A MagicDNS name: a plain DNS name under Tailscale's `ts.net` zone.
pub fn is_magicdns_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && host.ends_with(".ts.net")
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The tailnet addresses among `(interface, address)` pairs. Other VPN and
/// mesh software also hands out 100.64.0.0/10 addresses, so an IPv4 address
/// counts only on an interface that also holds Tailscale's own IPv6 range.
pub fn tailscale_addresses(entries: &[(String, IpAddr)]) -> Vec<IpAddr> {
    let tailscale: std::collections::BTreeSet<&str> = entries
        .iter()
        .filter(|(_, ip)| matches!(ip, IpAddr::V6(v6) if is_tailnet_v6(*v6)))
        .map(|(name, _)| name.as_str())
        .collect();
    let found: std::collections::BTreeSet<IpAddr> = entries
        .iter()
        .filter(|(name, ip)| tailscale.contains(name.as_str()) && is_tailnet(*ip))
        .map(|(_, ip)| *ip)
        .collect();
    found.into_iter().collect()
}

/// This Mac's tailnet addresses, read from the interface list. Empty when
/// Tailscale is off or the list cannot be read.
#[cfg(target_os = "macos")]
pub fn local_addresses() -> Vec<IpAddr> {
    let mut found = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid out pointer; on success the list it receives
    // is released below with `freeifaddrs` and not used after.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Vec::new();
    }
    let mut current = head;
    while !current.is_null() {
        // SAFETY: `current` is a node of the list `getifaddrs` returned,
        // which stays alive until `freeifaddrs` below.
        let entry = unsafe { &*current };
        let address = entry.ifa_addr;
        let name = if entry.ifa_name.is_null() {
            String::new()
        } else {
            // SAFETY: a non-null `ifa_name` is a NUL-terminated C string
            // owned by the list.
            unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }
                .to_string_lossy()
                .into_owned()
        };
        if !address.is_null() {
            // SAFETY: a non-null `ifa_addr` points at a sockaddr whose
            // family field says which larger sockaddr it is.
            let family = i32::from(unsafe { (*address).sa_family });
            if family == libc::AF_INET {
                // SAFETY: AF_INET addresses are `sockaddr_in`.
                let v4 = unsafe { &*address.cast::<libc::sockaddr_in>() };
                let ip = Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr));
                found.push((name, IpAddr::V4(ip)));
            } else if family == libc::AF_INET6 {
                // SAFETY: AF_INET6 addresses are `sockaddr_in6`.
                let v6 = unsafe { &*address.cast::<libc::sockaddr_in6>() };
                let ip = Ipv6Addr::from(v6.sin6_addr.s6_addr);
                found.push((name, IpAddr::V6(ip)));
            }
        }
        current = entry.ifa_next;
    }
    // SAFETY: `head` came from a successful `getifaddrs` and is freed once.
    unsafe { libc::freeifaddrs(head) };
    tailscale_addresses(&found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tailscale_ranges_count() {
        let cases = [
            ("100.64.0.1", true),
            ("100.127.255.254", true),
            ("100.63.255.255", false),
            ("100.128.0.0", false),
            ("10.0.0.1", false),
            ("127.0.0.1", false),
            ("0.0.0.0", false),
            ("fd7a:115c:a1e0::1", true),
            ("fd7a:115c:a1e0:ab12::1", true),
            ("fd7a:115c:a1e1::1", false),
            ("::1", false),
            ("::ffff:100.64.0.1", true),
        ];
        for (text, expected) in cases {
            let ip: IpAddr = text.parse().unwrap();
            assert_eq!(is_tailnet(ip), expected, "{text}");
        }
    }

    #[test]
    fn magicdns_names_are_under_ts_net() {
        let cases = [
            ("mac.tail1234.ts.net", true),
            ("mac.tail1234.ts.net.", true),
            ("ts.net", false),
            ("mac.example.com", false),
            ("mac..ts.net", false),
            ("mac_1.tail.ts.net", false),
            ("evil.ts.net.example.com", false),
        ];
        for (host, expected) in cases {
            assert_eq!(is_magicdns_name(host), expected, "{host}");
        }
    }

    #[test]
    fn only_the_interface_with_tailscale_ipv6_counts() {
        let entries: Vec<(String, IpAddr)> = [
            ("utun3", "100.101.102.103"),
            ("utun3", "fd7a:115c:a1e0::1"),
            ("utun5", "100.64.9.9"),
            ("en0", "192.168.1.2"),
            ("lo0", "127.0.0.1"),
        ]
        .into_iter()
        .map(|(name, ip)| (name.to_owned(), ip.parse().unwrap()))
        .collect();
        let found: Vec<String> = tailscale_addresses(&entries)
            .into_iter()
            .map(|ip| ip.to_string())
            .collect();
        assert_eq!(found, ["100.101.102.103", "fd7a:115c:a1e0::1"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_addresses_are_all_tailnet() {
        assert!(local_addresses().into_iter().all(is_tailnet));
    }
}
