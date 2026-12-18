//! History sync between the Zephium Mac app and the owner's phones over a
//! Tailscale tailnet.
//!
//! The Mac is the hub. Phones (leaves) call it; it never calls them. Each
//! side keeps its sync state in a sidecar `sync.sqlite` beside its store, so
//! the store's schema is untouched and every history write still goes through
//! the [`Store`](zephium_core::ports::store::Store) port and its checks.
//!
//! - [`wire`]: the JSON messages and their bounds.
//! - [`auth`]: the HMAC signature every request and reply carries.
//! - [`sidecar`]: paired devices, cursors, tombstones and the on/off flag.
//! - [`hub`]: what the Mac does with one request, with no networking.
//! - [`library`]: the spaces and Essentials every device shares, the edits
//!   sent for them, the Mac's [`LibraryHost`](library::LibraryHost) and the
//!   phone's merge.
//! - [`presence`]: each device's open tabs.
//! - [`client`]: the phone side: pairing links, one sync run, deletions.
//! - [`link`]: linking a new device by a code that waits for it.
//! - [`qr`]: the QR code a link is shown as, drawn here with no network.
//! - `server` (macOS): the listener on the Mac's tailnet addresses.
//!
//! The library merges through the Mac, which orders every edit; presence is
//! never merged (see [`library`] and [`presence`]).
//!
//! History merges as a union keyed by `(url, visited_at)`; the store's import
//! skips a visit it already has, so a visit echoed back to its sender is
//! harmless. Each export cursor is a local `history.id`, which only grows, so
//! visits one phone sends reach every other phone through the Mac.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::sync::Arc;

use zephium_core::ports::store::Store;

pub mod auth;
pub mod client;
mod history;
mod http;
pub mod hub;
pub mod library;
pub mod link;
pub mod presence;
pub mod qr;
pub mod sidecar;
pub mod tailnet;
pub mod wire;

#[cfg(target_os = "macos")]
pub mod server;

#[cfg(test)]
mod test_support;

pub use history::{primary_profile, ProfileError};

/// The store every sync entry point works through.
pub type SharedStore = Arc<dyn Store + Send + Sync>;

/// The port the Mac listens on, on its tailnet addresses only.
pub const DEFAULT_PORT: u16 = 47821;

/// The sidecar's file name inside a data folder.
pub const SIDECAR_FILE: &str = "sync.sqlite";
