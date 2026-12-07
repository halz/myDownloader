//! In-memory implementations of the storage traits (tests, and the Android
//! prototype until it has files).

use crate::identity::{SecretStore, Secrets};
use crate::store::*;
use crate::Role;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct MemSecrets(pub Mutex<Option<Secrets>>);

impl SecretStore for MemSecrets {
    fn load(&self) -> Result<Option<Secrets>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, s: &Secrets) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(s.clone());
        Ok(())
    }
}

/// A remembered request: its result, when, and its order.
type Remembered = (Value, i64, u64);

#[derive(Default)]
pub struct MemHostStore {
    devices: Mutex<Vec<DeviceRecord>>,
    requests: Mutex<HashMap<(String, String), Remembered>>,
    seq: std::sync::atomic::AtomicU64,
}

impl MemHostStore {
    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl HostStore for MemHostStore {
    fn devices(&self) -> StoreResult<Vec<DeviceRecord>> {
        Ok(self.devices.lock().unwrap().clone())
    }
    fn device(&self, id: &str) -> StoreResult<Option<DeviceRecord>> {
        Ok(self
            .devices
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.id == id)
            .cloned())
    }
    fn put_device(&self, d: &DeviceRecord) -> StoreResult<()> {
        let mut v = self.devices.lock().unwrap();
        v.retain(|x| x.id != d.id);
        v.push(d.clone());
        Ok(())
    }
    fn update_device(&self, id: &str, name: &str, role: Role) -> StoreResult<Option<DeviceRecord>> {
        let mut v = self.devices.lock().unwrap();
        Ok(v.iter_mut().find(|d| d.id == id).map(|d| {
            d.name = name.to_string();
            d.role = role;
            d.clone()
        }))
    }
    fn remove_device(&self, id: &str) -> StoreResult<bool> {
        let mut v = self.devices.lock().unwrap();
        let before = v.len();
        v.retain(|d| d.id != id);
        self.requests.lock().unwrap().retain(|(c, _), _| c != id);
        Ok(v.len() != before)
    }
    fn touch_device(&self, id: &str, at: i64) -> StoreResult<()> {
        if let Some(d) = self.devices.lock().unwrap().iter_mut().find(|d| d.id == id) {
            d.last_seen = Some(at);
        }
        Ok(())
    }
    fn request_result(
        &self,
        controller: &str,
        request_id: &str,
        not_before: i64,
    ) -> StoreResult<Option<Value>> {
        Ok(self
            .requests
            .lock()
            .unwrap()
            .get(&(controller.to_string(), request_id.to_string()))
            .filter(|(_, at, _)| *at >= not_before)
            .map(|(v, _, _)| v.clone()))
    }
    fn put_request(
        &self,
        controller: &str,
        request_id: &str,
        result: &Value,
        at: i64,
    ) -> StoreResult<()> {
        self.requests.lock().unwrap().insert(
            (controller.to_string(), request_id.to_string()),
            (
                result.clone(),
                at,
                self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            ),
        );
        Ok(())
    }
    fn prune_requests(&self, before: i64) -> StoreResult<()> {
        self.requests
            .lock()
            .unwrap()
            .retain(|_, (_, at, _)| *at >= before);
        Ok(())
    }
    fn trim_requests(&self, controller: &str, keep: usize) -> StoreResult<()> {
        let mut r = self.requests.lock().unwrap();
        let mut mine: Vec<(u64, String)> = r
            .iter()
            .filter(|((c, _), _)| c == controller)
            .map(|((_, id), (_, _, seq))| (*seq, id.clone()))
            .collect();
        mine.sort_unstable();
        let drop_n = mine.len().saturating_sub(keep);
        for (_, id) in mine.into_iter().take(drop_n) {
            r.remove(&(controller.to_string(), id));
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct MemControllerStore {
    hosts: Mutex<Vec<HostRecord>>,
    pending: Mutex<Vec<PendingRecord>>,
}

impl ControllerStore for MemControllerStore {
    fn hosts(&self) -> StoreResult<Vec<HostRecord>> {
        Ok(self.hosts.lock().unwrap().clone())
    }
    fn host(&self, id: &str) -> StoreResult<Option<HostRecord>> {
        Ok(self
            .hosts
            .lock()
            .unwrap()
            .iter()
            .find(|h| h.id == id)
            .cloned())
    }
    fn put_host(&self, h: &HostRecord) -> StoreResult<()> {
        let mut v = self.hosts.lock().unwrap();
        v.retain(|x| x.id != h.id);
        v.push(h.clone());
        Ok(())
    }
    fn remove_host(&self, id: &str) -> StoreResult<bool> {
        let mut v = self.hosts.lock().unwrap();
        let before = v.len();
        v.retain(|h| h.id != id);
        self.pending.lock().unwrap().retain(|p| p.host_id != id);
        Ok(v.len() != before)
    }
    fn update_host(&self, h: &HostRecord) -> StoreResult<()> {
        let mut v = self.hosts.lock().unwrap();
        if let Some(x) = v.iter_mut().find(|x| x.id == h.id) {
            *x = h.clone();
        }
        Ok(())
    }
    fn pending(&self, host_id: &str) -> StoreResult<Vec<PendingRecord>> {
        let mut v: Vec<PendingRecord> = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.host_id == host_id)
            .cloned()
            .collect();
        v.sort_by_key(|p| p.made_at);
        Ok(v)
    }
    fn pending_count(&self, host_id: &str) -> StoreResult<u32> {
        Ok(self
            .pending
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.host_id == host_id)
            .count() as u32)
    }
    fn add_pending(&self, p: &PendingRecord) -> StoreResult<()> {
        self.pending.lock().unwrap().push(p.clone());
        Ok(())
    }
    fn remove_pending(&self, host_id: &str, request_id: &str) -> StoreResult<()> {
        self.pending
            .lock()
            .unwrap()
            .retain(|p| !(p.host_id == host_id && p.request_id == request_id));
        Ok(())
    }
}
