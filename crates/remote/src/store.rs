//! Storage behind small traits: `src-tauri` provides SQLite, tests memory.
//! Methods are synchronous and short.

use crate::{DeviceKind, Role};
use serde_json::Value;

pub type StoreResult<T> = Result<T, String>;

/// A controller allowed to operate this PC. Only the token's hash is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub role: Role,
    pub public_key: [u8; 32],
    /// SHA-256 of the access token.
    pub token_hash: [u8; 32],
    pub paired_at: i64,
    pub last_seen: Option<i64>,
}

pub trait HostStore: Send + Sync {
    fn devices(&self) -> StoreResult<Vec<DeviceRecord>>;
    fn device(&self, id: &str) -> StoreResult<Option<DeviceRecord>>;
    /// Inserts or replaces (a re-paired device).
    fn put_device(&self, d: &DeviceRecord) -> StoreResult<()>;
    fn update_device(&self, id: &str, name: &str, role: Role) -> StoreResult<Option<DeviceRecord>>;
    /// Also forgets the device's remembered request ids.
    fn remove_device(&self, id: &str) -> StoreResult<bool>;
    fn touch_device(&self, id: &str, at: i64) -> StoreResult<()>;
    /// The result remembered for a request id, if newer than `not_before`.
    fn request_result(
        &self,
        controller: &str,
        request_id: &str,
        not_before: i64,
    ) -> StoreResult<Option<Value>>;
    fn put_request(
        &self,
        controller: &str,
        request_id: &str,
        result: &Value,
        at: i64,
    ) -> StoreResult<()>;
    fn prune_requests(&self, before: i64) -> StoreResult<()>;
    /// Keeps the newest `keep` remembered ids of one controller.
    fn trim_requests(&self, controller: &str, keep: usize) -> StoreResult<()>;
}

/// A PC this device controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRecord {
    pub id: String,
    pub name: String,
    pub public_key: [u8; 32],
    pub addresses: Vec<String>,
    pub port: u16,
    pub role: Role,
    pub last_seen: Option<i64>,
}

/// An `add_links_text` request kept until the host is reachable.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRecord {
    pub host_id: String,
    pub request_id: String,
    pub args: Value,
    pub made_at: i64,
}

pub trait ControllerStore: Send + Sync {
    fn hosts(&self) -> StoreResult<Vec<HostRecord>>;
    fn host(&self, id: &str) -> StoreResult<Option<HostRecord>>;
    fn put_host(&self, h: &HostRecord) -> StoreResult<()>;
    /// Also drops the host's kept requests.
    fn remove_host(&self, id: &str) -> StoreResult<bool>;
    fn update_host(&self, h: &HostRecord) -> StoreResult<()>;
    fn pending(&self, host_id: &str) -> StoreResult<Vec<PendingRecord>>;
    fn pending_count(&self, host_id: &str) -> StoreResult<u32>;
    fn add_pending(&self, p: &PendingRecord) -> StoreResult<()>;
    fn remove_pending(&self, host_id: &str, request_id: &str) -> StoreResult<()>;
}
