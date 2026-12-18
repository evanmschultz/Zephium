//! `zephium-sync`: pair phones with this Mac and manage history sync.
//!
//! The data folder is the Zephium app's: by default the release identity's,
//! `~/Library/Application Support/app.zephium` on macOS and
//! `%APPDATA%\\app.zephium` on Windows. `--data-dir` names another, such
//! as the development identity's `app.zephium.dev`. Every command but
//! `serve` touches only `sync.sqlite` there, so it is safe while the app runs;
//! the app picks the change up within ten seconds.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use zephium_sync::sidecar::{ApproveOutcome, Pairing, Sidecar};
use zephium_sync::{auth, link, tailnet, DEFAULT_PORT};

const USAGE: &str = "usage: zephium-sync [--data-dir DIR] COMMAND

commands:
  pair --name NAME [--host MAGICDNS] [--ip IP]... [--port PORT]
                 pair a phone; prints the link to paste into Zephium on it
                 within ten minutes (the Mac app's Settings > Sync shows
                 the same link as a QR code)
  list           list paired devices, codes waiting for their device and
                 devices asking to link with the code they show
  approve DEVICE approve a device that asks to link, by name or id, once
                 its screen shows the same code as `list`
  reject DEVICE  refuse a device that asks to link, or withdraw its code
  revoke DEVICE  unpair a device, by name or id
  off            stop syncing (the Mac stops listening)
  on             sync again
  serve --data-dir DIR [--test-bind 127.0.0.1:PORT]
                 (macOS) run the sync server on its own store, for tests;
                 never on the folder of a running Zephium";

struct Args {
    data_dir: Option<PathBuf>,
    command: String,
    operand: Option<String>,
    name: Option<String>,
    host: Option<String>,
    ips: Vec<String>,
    port: Option<String>,
    test_bind: Option<String>,
}

fn parse_args(mut raw: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args {
        data_dir: None,
        command: String::new(),
        operand: None,
        name: None,
        host: None,
        ips: Vec::new(),
        port: None,
        test_bind: None,
    };
    while let Some(arg) = raw.next() {
        let mut value = |flag: &str| raw.next().ok_or(format!("{flag} needs a value"));
        match arg.as_str() {
            "--data-dir" => args.data_dir = Some(PathBuf::from(value("--data-dir")?)),
            "--name" => args.name = Some(value("--name")?),
            "--host" => args.host = Some(value("--host")?),
            "--ip" => args.ips.push(value("--ip")?),
            "--port" => args.port = Some(value("--port")?),
            "--test-bind" => args.test_bind = Some(value("--test-bind")?),
            "-h" | "--help" | "help" => return Err(String::new()),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            _ if args.command.is_empty() => args.command = arg,
            _ if args.operand.is_none() => args.operand = Some(arg),
            _ => return Err(format!("unexpected argument {arg}")),
        }
    }
    if args.command.is_empty() {
        return Err(String::new());
    }
    Ok(args)
}

/// The release app's data folder.
fn default_data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("app.zephium")
        })
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(|data| PathBuf::from(data).join("app.zephium"))
    } else {
        None
    }
}

fn data_dir(args: &Args) -> Result<PathBuf, String> {
    let dir = args
        .data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or("pass --data-dir")?;
    if !dir.is_dir() {
        return Err(format!(
            "no Zephium data folder at {}; open Zephium once, or pass --data-dir",
            dir.display()
        ));
    }
    Ok(dir)
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("zephium-sync: {message}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("zephium-sync: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), String> {
    match args.command.as_str() {
        "pair" => pair(args),
        "list" => list(args),
        "approve" | "reject" => decide(args),
        "revoke" => {
            let device = args
                .operand
                .as_deref()
                .ok_or("revoke needs a device name or id")?;
            let sidecar = Sidecar::open(&data_dir(args)?).map_err(|e| e.to_string())?;
            match sidecar.revoke(device).map_err(|e| e.to_string())? {
                0 => Err(format!("no paired device is called {device}")),
                _ => {
                    println!("{device} is unpaired; it can no longer sync.");
                    Ok(())
                }
            }
        }
        "off" | "on" => {
            let on = args.command == "on";
            let sidecar = Sidecar::open(&data_dir(args)?).map_err(|e| e.to_string())?;
            sidecar.set_enabled(on).map_err(|e| e.to_string())?;
            println!("Sync is {}.", if on { "on" } else { "off" });
            Ok(())
        }
        "serve" => serve(args),
        other => Err(format!("unknown command {other}\n{USAGE}")),
    }
}

fn pair(args: &Args) -> Result<(), String> {
    let name = args
        .name
        .as_deref()
        .ok_or("pair needs --name, such as --name iphone")?;
    let dir = data_dir(args)?;
    let port = match args.port.as_deref() {
        None => DEFAULT_PORT,
        Some(port) => port.parse().map_err(|_| format!("bad port {port}"))?,
    };
    let detected = detect_tailscale();
    let host = args
        .host
        .clone()
        .or_else(|| detected.as_ref().and_then(|found| found.0.clone()));
    let mut ips: Vec<IpAddr> = args
        .ips
        .iter()
        .map(|ip| ip.parse().map_err(|_| format!("bad address {ip}")))
        .collect::<Result<_, _>>()?;
    if ips.is_empty() {
        ips = local_tailnet_addresses();
    }
    if ips.is_empty() {
        ips = detected.map(|found| found.1).unwrap_or_default();
    }
    if host.is_none() && ips.is_empty() {
        return Err("no tailnet address found: turn Tailscale on, or pass --host or --ip".into());
    }
    let sidecar = Sidecar::open(&dir).map_err(|e| e.to_string())?;
    let code = link::create(&sidecar, name, host, ips, port, auth::now_unix())
        .map_err(|e| e.to_string())?;
    println!("{}", code.link.as_str());
    eprintln!(
        "Made a link for {}. Paste it into Zephium on that device within ten minutes; unused, \
         it stops working then. It holds the device's secret: share it with nothing else. \
         When the device asks to link, `zephium-sync list` shows its code; check the device \
         shows the same code, then run `zephium-sync approve`.",
        code.name
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn local_tailnet_addresses() -> Vec<IpAddr> {
    tailnet::local_addresses()
}

#[cfg(not(target_os = "macos"))]
fn local_tailnet_addresses() -> Vec<IpAddr> {
    Vec::new()
}

/// The MagicDNS name and addresses `tailscale status` reports, if the
/// Tailscale command is installed and answers.
fn detect_tailscale() -> Option<(Option<String>, Vec<IpAddr>)> {
    match tailnet::ask_cli() {
        tailnet::CliOutcome::Answered(status) => Some((status.host, status.ips)),
        tailnet::CliOutcome::Missing | tailnet::CliOutcome::NoAnswer => None,
    }
}

fn list(args: &Args) -> Result<(), String> {
    let sidecar = Sidecar::open(&data_dir(args)?).map_err(|e| e.to_string())?;
    let enabled = sidecar.enabled().map_err(|e| e.to_string())?;
    let devices = sidecar.devices().map_err(|e| e.to_string())?;
    println!("Sync is {}.", if enabled { "on" } else { "off" });
    if devices.is_empty() {
        println!("No device is paired.");
    }
    let now = auth::now_unix();
    for device in devices {
        let seen = match &device.pairing {
            Pairing::Linked => device.last_seen.map_or_else(
                || "approved, waiting for the device".to_owned(),
                |at| format!("synced {} ago", ago(now.saturating_sub(at))),
            ),
            Pairing::Waiting { .. } => "waiting for the device to scan its code".to_owned(),
            Pairing::Asking(asking) if asking.contested => format!(
                "asks to link, but two devices used its code: reject it and make a new one (code {})",
                auth::spaced_code(&asking.code)
            ),
            Pairing::Asking(asking) => format!(
                "asks to link{}: approve if it shows {}",
                asking
                    .model
                    .as_deref()
                    .map(|model| format!(" (an {model})"))
                    .unwrap_or_default(),
                auth::spaced_code(&asking.code)
            ),
        };
        println!("{}  {}  {seen}", device.name, device.id);
    }
    Ok(())
}

/// `approve` or `reject` a device that asks to link.
fn decide(args: &Args) -> Result<(), String> {
    let wanted = args
        .operand
        .as_deref()
        .ok_or(format!("{} needs a device name or id", args.command))?;
    let sidecar = Sidecar::open(&data_dir(args)?).map_err(|e| e.to_string())?;
    let device = sidecar
        .devices()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|device| device.id == wanted || device.name == wanted)
        .ok_or(format!("no device is called {wanted}"))?;
    if args.command == "reject" {
        return if sidecar.cancel_link(&device.id).map_err(|e| e.to_string())? {
            println!("{} is refused; its code no longer works.", device.name);
            Ok(())
        } else {
            Err(format!(
                "{} is linked already; remove it with revoke",
                device.name
            ))
        };
    }
    match sidecar
        .approve(&device.id, auth::now_unix())
        .map_err(|e| e.to_string())?
    {
        ApproveOutcome::Approved => {
            println!("{} is linked; it syncs from now on.", device.name);
            Ok(())
        }
        ApproveOutcome::Contested => Err(format!(
            "two devices used the code for {}; reject it and make a new one",
            device.name
        )),
        ApproveOutcome::NotAsking => Err(format!(
            "{} is not asking to link (not scanned yet, expired or linked)",
            device.name
        )),
    }
}

fn ago(seconds: i64) -> String {
    match seconds {
        ..=59 => format!("{} s", seconds.max(0)),
        60..=3599 => format!("{} min", seconds / 60),
        3600..=86_399 => format!("{} h", seconds / 3600),
        _ => format!("{} days", seconds / 86_400),
    }
}

#[cfg(not(target_os = "macos"))]
fn serve(_args: &Args) -> Result<(), String> {
    Err("serve runs only on macOS".into())
}

#[cfg(target_os = "macos")]
fn serve(args: &Args) -> Result<(), String> {
    use std::sync::Arc;
    use zephium_core::ports::store::{SessionLoad, Store};

    // Never the default: a second store on a running app's folder would
    // write past that app's store.
    let dir = args
        .data_dir
        .clone()
        .ok_or("serve needs --data-dir naming a folder no running Zephium uses")?;
    create_private_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let store = zephium_store::SqliteStore::open(&dir).map_err(|e| e.to_string())?;
    if matches!(store.load_session(), SessionLoad::Absent) {
        store.save_session(first_session());
        if !store.flush() {
            return Err("the new store could not save its first profile".into());
        }
    }
    let store: zephium_sync::SharedStore = Arc::new(store);
    match args.test_bind.as_deref() {
        Some(addr) => {
            let addr = addr.parse().map_err(|_| format!("bad address {addr}"))?;
            let server =
                zephium_sync::server::serve_fixed(store, &dir, addr).map_err(|e| e.to_string())?;
            println!("listening on {}", server.local_addr());
            loop {
                std::thread::park();
            }
        }
        None => {
            zephium_sync::server::start(store, &dir);
            println!("listening on this Mac's tailnet addresses while a device is paired");
            loop {
                std::thread::park();
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// One default profile with one space, as a first run makes.
#[cfg(target_os = "macos")]
fn first_session() -> zephium_core::session::SessionState {
    use zephium_core::ids::{ProfileId, SpaceId};
    use zephium_core::profiles::ProfileKind;
    use zephium_core::session::{PersistedProfile, PersistedSpace, SessionState};
    let profile = ProfileId::generate();
    let space = SpaceId::generate();
    SessionState {
        profiles: vec![PersistedProfile {
            id: profile,
            name: "Personal".into(),
            kind: ProfileKind::Default,
        }],
        spaces: vec![PersistedSpace {
            id: space,
            profile,
            name: "Space".into(),
            look: Default::default(),
        }],
        active_space: Some(space),
        ..SessionState::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_parse_in_any_order() {
        let args = parse_args(
            [
                "pair",
                "--name",
                "iphone",
                "--data-dir",
                "/tmp/x",
                "--ip",
                "100.64.0.1",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert_eq!(args.command, "pair");
        assert_eq!(args.name.as_deref(), Some("iphone"));
        assert_eq!(args.data_dir, Some(PathBuf::from("/tmp/x")));
        assert_eq!(args.ips, ["100.64.0.1"]);
        let cases: [&[&str]; 4] = [
            &[],
            &["--name"],
            &["list", "--bogus"],
            &["revoke", "a", "b"],
        ];
        for case in cases {
            assert!(
                parse_args(case.iter().map(|s| s.to_string())).is_err(),
                "{case:?}"
            );
        }
    }

    #[test]
    fn times_read_as_short_spans() {
        let cases = [
            (5, "5 s"),
            (-3, "0 s"),
            (120, "2 min"),
            (7200, "2 h"),
            (172_800, "2 days"),
        ];
        for (seconds, text) in cases {
            assert_eq!(ago(seconds), text);
        }
    }
}
