//! mydownloader-remote: remote control of myDownloader over the owner's
//! tailnet (see `docs/remote-protocol.md`).
//!
//! No desktop-only dependencies: keychain and SQLite stay in `src-tauri`,
//! behind the traits in [`store`]. The host side ([`host`]) listens on the
//! tailnet addresses; the controller side ([`controller`]) connects to hosts.
//!
//! Secrets (tokens, PSKs, offers, private keys) and message contents are
//! never logged and never put in error texts.

pub mod controller;
pub mod host;
pub mod identity;
pub mod keys;
pub mod mem;
pub mod net;
pub mod offer;
pub mod policy;
pub mod store;
pub mod util;
pub mod wire;

pub use controller::Controller;
pub use host::Host;
pub use identity::{Identity, SecretStore, Secrets};
pub use net::{AddressSource, FixedAddresses, FixedInterfaces, IfAddr, Os, SystemAddresses};
pub use offer::Offer;
pub use policy::{REMOTE_ADD_ONLY, REMOTE_DENIED};
pub use store::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a controller may do on a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "full")]
    Full,
    #[serde(rename = "addOnly")]
    AddOnly,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Full => "full",
            Role::AddOnly => "addOnly",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "full" => Some(Role::Full),
            "addOnly" => Some(Role::AddOnly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Desktop,
    Android,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Desktop => "desktop",
            DeviceKind::Android => "android",
        }
    }
    pub fn parse(s: &str) -> Option<DeviceKind> {
        match s {
            "desktop" => Some(DeviceKind::Desktop),
            "android" => Some(DeviceKind::Android),
            _ => None,
        }
    }
}

/// Timings and test switches. The defaults are the protocol's values; none of
/// this is reachable from settings or commands.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// TEST ONLY: also listen on / accept offers naming loopback addresses.
    /// Real builds leave this false; the desktop app sets it only in debug
    /// builds from an environment variable.
    pub allow_loopback: bool,
    /// How often the host looks for tailnet addresses again.
    pub recheck: Duration,
    pub connect_timeout: Duration,
    pub handshake_timeout: Duration,
    pub request_timeout: Duration,
    pub long_request_timeout: Duration,
    pub idle_timeout: Duration,
    pub ping_interval: Duration,
    /// A host counts as reachable this long after its last handshake.
    pub online_window: Duration,
    pub pairing_ttl: Duration,
    /// How often a controller looks for hosts with kept links.
    pub pending_interval: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    pub progress_interval: Duration,
    pub messages_per_minute: u32,
    /// Age after which a kept request is dropped.
    pub pending_max_age: i64,
    /// A connection that has not finished the HTTP upgrade is cut after this.
    pub pre_upgrade_timeout: Duration,
    /// A session socket must complete the handshake within this.
    pub session_deadline: Duration,
    /// WebSocket ping from the host, and how long it waits for a pong.
    pub ws_ping_interval: Duration,
    pub ws_pong_timeout: Duration,
    /// One send on a socket may take this long.
    pub send_timeout: Duration,
    /// Controller: a ping unanswered for this long drops the connection.
    pub pong_deadline: Duration,
    /// Controller: a connection silent for this long is pinged before a
    /// request is sent on it, with `stale_ping_timeout` to answer.
    pub stale_after: Duration,
    pub stale_ping_timeout: Duration,
    /// Controller: while a request is outstanding on a connection and nothing
    /// has arrived for `busy_ping_after`, the connection is pinged; no pong
    /// within `busy_pong_deadline` fails the request and drops the connection.
    pub busy_ping_after: Duration,
    pub busy_pong_deadline: Duration,
    /// Kept requests the host answers with an error: first retry after
    /// `retry_base`, doubling up to `retry_max`; dropped after
    /// `max_failed_deliveries` failures.
    pub retry_base: Duration,
    pub retry_max: Duration,
    pub max_failed_deliveries: u32,
    /// Remembered request ids kept per controller.
    pub max_request_ids: usize,
    /// How long a host remembers request ids.
    pub request_memory: i64,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            allow_loopback: false,
            recheck: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            long_request_timeout: Duration::from_secs(120),
            idle_timeout: Duration::from_secs(600),
            ping_interval: Duration::from_secs(20),
            online_window: Duration::from_secs(60),
            pairing_ttl: Duration::from_secs(600),
            pending_interval: Duration::from_secs(60),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            progress_interval: Duration::from_secs(1),
            messages_per_minute: 600,
            pending_max_age: 7 * 86400,
            pre_upgrade_timeout: Duration::from_secs(5),
            session_deadline: Duration::from_secs(10),
            ws_ping_interval: Duration::from_secs(30),
            ws_pong_timeout: Duration::from_secs(60),
            send_timeout: Duration::from_secs(10),
            pong_deadline: Duration::from_secs(15),
            stale_after: Duration::from_secs(30),
            stale_ping_timeout: Duration::from_secs(5),
            busy_ping_after: Duration::from_secs(10),
            busy_pong_deadline: Duration::from_secs(5),
            retry_base: Duration::from_secs(60),
            retry_max: Duration::from_secs(3600),
            max_failed_deliveries: 5,
            max_request_ids: 1000,
            request_memory: 8 * 86400,
        }
    }
}

/// Who runs a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Local,
    /// The browser extension's loopback endpoint: a local process, but not
    /// the owner at the keyboard.
    Extension,
    Remote(Role),
}

/// The host's command table: the same code the Tauri commands run.
#[async_trait::async_trait]
pub trait Dispatcher: Send + Sync {
    /// Is `cmd` a command (exact, case-sensitive match)?
    fn knows(&self, cmd: &str) -> bool;
    /// Runs `cmd`. For `Caller::Remote` the implementation must check the
    /// policy again ([`policy::check`]).
    async fn call(&self, caller: Caller, cmd: &str, args: Value) -> Result<Value, String>;
}

/// Where status and list changes are announced (`remote:status`, ...).
pub trait Notifier: Send + Sync {
    fn emit(&self, name: &str, payload: Value);
}

pub struct NoNotifier;
impl Notifier for NoNotifier {
    fn emit(&self, _: &str, _: Value) {}
}

pub const HOST_INFO_CMD: &str = "get_host_info";
pub const ADD_LINKS_CMD: &str = "add_links_text";
pub const MSG_NOT_ALLOWED: &str = "This operation is not allowed from a remote device";
pub const MSG_ADD_ONLY: &str = "This device may only add links";
pub const MSG_OLDER: &str = "This device's myDownloader is older; update it";

/// `RemoteStatus.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenState {
    Off,
    Listening,
    NoTailnet,
    Error,
}

/// `RemoteStatus` of `src/lib/types.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub state: ListenState,
    pub error: Option<String>,
    pub addresses: Vec<String>,
    pub port: u16,
}

/// `PairedDevice` of `src/lib/types.ts` (host side).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub role: Role,
    pub paired_at: i64,
    pub last_seen_at: Option<i64>,
    pub connected: bool,
}

/// `RemoteHost` of `src/lib/types.ts` (controller side).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHost {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub online: bool,
    pub last_seen_at: Option<i64>,
    pub pending_links: u32,
    /// Why kept links could not be delivered or were dropped; null when
    /// there is nothing to report.
    pub pending_error: Option<String>,
}

/// `PairingOffer` of `src/lib/types.ts`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOffer {
    pub code: String,
    pub role: Role,
    pub expires_at: i64,
}

impl std::fmt::Debug for PairingOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PairingOffer({:?}, exp {})", self.role, self.expires_at)
    }
}

/// A name shown to the user, from what a peer sent: trimmed, bounded, no
/// control characters.
pub fn clean_name(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).collect();
    t.trim().chars().take(64).collect()
}
