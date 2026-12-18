//! Tailscale address ranges, on macOS the Mac's own tailnet addresses, and
//! how Tailscale stands on this Mac.
//!
//! Tailscale gives each node one IPv4 address in the CGNAT range
//! 100.64.0.0/10 and one IPv6 address in fd7a:115c:a1e0::/48. The Mac binds
//! only those, and the client talks only to them, so sync never leaves the
//! tailnet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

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

/// Where the Tailscale command may be. A Mac app starts with a short PATH,
/// so the usual install places are named too.
const TAILSCALE_COMMANDS: [&str; 4] = [
    "tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];
/// The Mac app's own bundle, present even when its command is not installed.
const TAILSCALE_APP: &str = "/Applications/Tailscale.app";
/// How long `tailscale status` may take before it counts as not answering.
const STATUS_DEADLINE: Duration = Duration::from_secs(3);
/// Most bytes of status read; this Mac's part comes first and is small.
const MAX_STATUS_BYTES: u64 = 4 * 1024 * 1024;

/// What `tailscale status --json` reports about this Mac.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliStatus {
    /// The daemon's state, such as `Running`, `NeedsLogin` or `Stopped`.
    pub backend: Option<String>,
    /// This Mac's MagicDNS name, without its final dot.
    pub host: Option<String>,
    /// This Mac's tailnet addresses.
    pub ips: Vec<IpAddr>,
}

/// What asking the Tailscale command gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliOutcome {
    /// No Tailscale command was found.
    Missing,
    /// A command ran but did not answer: Tailscale is not running.
    NoAnswer,
    Answered(CliStatus),
}

/// Reads `tailscale status --json` output; None when it is not that.
pub fn parse_cli_status(json: &[u8]) -> Option<CliStatus> {
    let status: serde_json::Value = serde_json::from_slice(json).ok()?;
    let backend = status
        .get("BackendState")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let me = status.get("Self");
    let host = me
        .and_then(|me| me.get("DNSName"))
        .and_then(serde_json::Value::as_str)
        .map(|name| name.trim_end_matches('.').to_owned())
        .filter(|name| is_magicdns_name(name));
    let ips = me
        .and_then(|me| me.get("TailscaleIPs"))
        .and_then(serde_json::Value::as_array)
        .map(|ips| {
            ips.iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(|ip| ip.parse::<IpAddr>().ok())
                .filter(|ip| is_tailnet(*ip))
                .collect()
        })
        .unwrap_or_default();
    if backend.is_none() && me.is_none() {
        return None;
    }
    Some(CliStatus { backend, host, ips })
}

/// Asks the Tailscale command for this Mac's status, within a deadline.
pub fn ask_cli() -> CliOutcome {
    let mut found = false;
    for command in TAILSCALE_COMMANDS {
        match run_bounded(command, &["status", "--json", "--peers=false"]) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => found = true,
            Ok(None) => found = true,
            Ok(Some(output)) => {
                if let Some(status) = parse_cli_status(&output) {
                    return CliOutcome::Answered(status);
                }
                found = true;
            }
        }
    }
    if found {
        CliOutcome::NoAnswer
    } else {
        CliOutcome::Missing
    }
}

/// Runs `command` with `args` and returns its output when it succeeds in
/// time; a command still running at the deadline is killed.
fn run_bounded(command: &str, args: &[&str]) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // Read while waiting, so a full pipe never stalls the command.
    let reader = child.stdout.take().map(|stdout| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.take(MAX_STATUS_BYTES).read_to_end(&mut out);
            out
        })
    });
    let deadline = Instant::now() + STATUS_DEADLINE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // A killed command may leave a child holding the pipe: its reader is
    // left to finish on its own rather than waited for.
    Ok(match status {
        Some(status) if status.success() => reader.and_then(|reader| reader.join().ok()),
        _ => None,
    })
}

/// How Tailscale stands on this Mac, as Settings says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// This Mac holds a tailnet address, so a phone can reach it.
    Connected,
    /// Tailscale runs but nobody is signed in.
    SignedOut,
    /// Tailscale is installed but off or not running.
    Off,
    /// Tailscale is not installed.
    Missing,
}

/// Tailscale on this Mac: how it stands, its name and its addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub presence: Presence,
    /// This Mac's MagicDNS name, when Tailscale reports one.
    pub host: Option<String>,
    /// The tailnet addresses this Mac's interfaces hold: where it listens.
    pub ips: Vec<IpAddr>,
}

/// Decides [`Status`] from the interface addresses, the command's answer and
/// whether the Tailscale app is installed.
pub fn decide(local: Vec<IpAddr>, cli: CliOutcome, app_installed: bool) -> Status {
    let installed = app_installed || cli != CliOutcome::Missing;
    let answer = match cli {
        CliOutcome::Answered(status) => Some(status),
        CliOutcome::Missing | CliOutcome::NoAnswer => None,
    };
    let signed_out = answer
        .as_ref()
        .and_then(|status| status.backend.as_deref())
        .is_some_and(|backend| matches!(backend, "NeedsLogin" | "NeedsMachineAuth"));
    let presence = if !local.is_empty() {
        Presence::Connected
    } else if !installed {
        Presence::Missing
    } else if signed_out {
        Presence::SignedOut
    } else {
        Presence::Off
    };
    Status {
        presence,
        host: answer.and_then(|status| status.host),
        ips: local,
    }
}

/// How Tailscale stands on this Mac now. Runs the Tailscale command, so it
/// can take up to a few seconds: call it off the interface thread. Off
/// macOS no address is ever bound, so it is never [`Presence::Connected`].
pub fn status() -> Status {
    #[cfg(target_os = "macos")]
    let local = local_addresses();
    #[cfg(not(target_os = "macos"))]
    let local = Vec::new();
    decide(
        local,
        ask_cli(),
        std::path::Path::new(TAILSCALE_APP).is_dir(),
    )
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

    #[test]
    fn status_json_gives_the_state_name_and_addresses() {
        let running = br#"{"BackendState":"Running","Self":{"DNSName":"mac.tail1234.ts.net.","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1","10.0.0.1"]}}"#;
        assert_eq!(
            parse_cli_status(running),
            Some(CliStatus {
                backend: Some("Running".into()),
                host: Some("mac.tail1234.ts.net".into()),
                ips: vec![
                    "100.101.102.103".parse().unwrap(),
                    "fd7a:115c:a1e0::1".parse().unwrap()
                ],
            })
        );
        let signed_out =
            br#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","TailscaleIPs":null}}"#;
        assert_eq!(
            parse_cli_status(signed_out),
            Some(CliStatus {
                backend: Some("NeedsLogin".into()),
                host: None,
                ips: vec![],
            })
        );
        let bad_name = br#"{"BackendState":"Running","Self":{"DNSName":"evil.example.com."}}"#;
        assert_eq!(parse_cli_status(bad_name).unwrap().host, None);
        for not_status in [&b"not json"[..], b"{}", b"[]", b"null"] {
            assert_eq!(parse_cli_status(not_status), None);
        }
    }

    #[test]
    fn presence_reads_addresses_first_then_the_command() {
        let ip: IpAddr = "100.64.0.1".parse().unwrap();
        let answered = |backend: &str| {
            CliOutcome::Answered(CliStatus {
                backend: Some(backend.into()),
                host: Some("mac.tail.ts.net".into()),
                ips: vec![],
            })
        };
        let cases = [
            (
                "connected",
                vec![ip],
                answered("Running"),
                true,
                Presence::Connected,
            ),
            (
                "addresses, no command",
                vec![ip],
                CliOutcome::Missing,
                false,
                Presence::Connected,
            ),
            (
                "signed out",
                vec![],
                answered("NeedsLogin"),
                true,
                Presence::SignedOut,
            ),
            (
                "machine not approved",
                vec![],
                answered("NeedsMachineAuth"),
                true,
                Presence::SignedOut,
            ),
            ("stopped", vec![], answered("Stopped"), true, Presence::Off),
            (
                "not running",
                vec![],
                CliOutcome::NoAnswer,
                true,
                Presence::Off,
            ),
            (
                "app without command",
                vec![],
                CliOutcome::Missing,
                true,
                Presence::Off,
            ),
            (
                "not installed",
                vec![],
                CliOutcome::Missing,
                false,
                Presence::Missing,
            ),
        ];
        for (name, local, cli, app, expected) in cases {
            let status = decide(local.clone(), cli, app);
            assert_eq!(status.presence, expected, "{name}");
            assert_eq!(
                status.ips, local,
                "{name}: the link names only bound addresses"
            );
        }
        assert_eq!(
            decide(vec![ip], answered("Running"), true).host.as_deref(),
            Some("mac.tail.ts.net")
        );
    }

    #[test]
    fn a_command_that_does_not_exist_reads_as_missing() {
        let error = run_bounded("/nonexistent/zephium-tailscale", &[]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_or_slow_command_gives_no_output() {
        assert_eq!(
            run_bounded("/bin/sh", &["-c", "echo hi"]).unwrap(),
            Some(b"hi\n".to_vec())
        );
        assert_eq!(
            run_bounded("/bin/sh", &["-c", "echo hi; exit 1"]).unwrap(),
            None
        );
        let started = Instant::now();
        assert_eq!(
            run_bounded("/bin/sh", &["-c", "exec sleep 30"]).unwrap(),
            None
        );
        assert!(started.elapsed() < STATUS_DEADLINE + Duration::from_secs(5));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_addresses_are_all_tailnet() {
        assert!(local_addresses().into_iter().all(is_tailnet));
    }
}
