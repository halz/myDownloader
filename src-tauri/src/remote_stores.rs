//! SQLite implementations of the remote crate's storage traits, on the rows
//! of `mydownloader_core::RemoteDb`.

use mydownloader_core::{DeviceRow, HostRow, PendingRow, RemoteDb};
use mydownloader_remote::util::{b64, hex, unb64, unhex32};
use mydownloader_remote::{
    ControllerStore, DeviceKind, DeviceRecord, HostRecord, HostStore, PendingRecord, Role,
    StoreResult,
};
use serde_json::Value;

fn key32(s: &str) -> StoreResult<[u8; 32]> {
    unb64(s)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| "A stored key is damaged".to_string())
}

fn dev_from(r: DeviceRow) -> StoreResult<DeviceRecord> {
    Ok(DeviceRecord {
        kind: DeviceKind::parse(&r.kind).ok_or("A stored device is damaged")?,
        role: Role::parse(&r.role).ok_or("A stored device is damaged")?,
        public_key: key32(&r.public_key)?,
        token_hash: unhex32(&r.token_hash).ok_or("A stored device is damaged")?,
        id: r.id,
        name: r.name,
        paired_at: r.paired_at,
        last_seen: r.last_seen,
    })
}

fn dev_to(d: &DeviceRecord) -> DeviceRow {
    DeviceRow {
        id: d.id.clone(),
        name: d.name.clone(),
        kind: d.kind.as_str().into(),
        role: d.role.as_str().into(),
        public_key: b64(&d.public_key),
        token_hash: hex(&d.token_hash),
        paired_at: d.paired_at,
        last_seen: d.last_seen,
    }
}

pub struct SqlHostStore(pub RemoteDb);

impl HostStore for SqlHostStore {
    fn devices(&self) -> StoreResult<Vec<DeviceRecord>> {
        // A damaged row is skipped: it can never match a token.
        Ok(self
            .0
            .devices()?
            .into_iter()
            .filter_map(|r| dev_from(r).ok())
            .collect())
    }
    fn device(&self, id: &str) -> StoreResult<Option<DeviceRecord>> {
        self.0.device(id)?.map(dev_from).transpose()
    }
    fn put_device(&self, d: &DeviceRecord) -> StoreResult<()> {
        self.0.put_device(&dev_to(d))
    }
    fn update_device(&self, id: &str, name: &str, role: Role) -> StoreResult<Option<DeviceRecord>> {
        self.0
            .update_device(id, name, role.as_str())?
            .map(dev_from)
            .transpose()
    }
    fn remove_device(&self, id: &str) -> StoreResult<bool> {
        self.0.remove_device(id)
    }
    fn touch_device(&self, id: &str, at: i64) -> StoreResult<()> {
        self.0.touch_device(id, at)
    }
    fn request_result(
        &self,
        controller: &str,
        request_id: &str,
        not_before: i64,
    ) -> StoreResult<Option<Value>> {
        Ok(self
            .0
            .request_result(controller, request_id, not_before)?
            .and_then(|s| serde_json::from_str(&s).ok()))
    }
    fn put_request(
        &self,
        controller: &str,
        request_id: &str,
        result: &Value,
        at: i64,
    ) -> StoreResult<()> {
        self.0
            .put_request(controller, request_id, &result.to_string(), at)
    }
    fn prune_requests(&self, before: i64) -> StoreResult<()> {
        self.0.prune_requests(before)
    }
    fn trim_requests(&self, controller: &str, keep: usize) -> StoreResult<()> {
        self.0.trim_requests(controller, keep)
    }
}

fn host_from(r: HostRow) -> StoreResult<HostRecord> {
    Ok(HostRecord {
        role: Role::parse(&r.role).ok_or("A stored host is damaged")?,
        public_key: key32(&r.public_key)?,
        addresses: serde_json::from_str(&r.addresses)
            .map_err(|_| "A stored host is damaged".to_string())?,
        id: r.id,
        name: r.name,
        port: r.port,
        last_seen: r.last_seen,
    })
}

fn host_to(h: &HostRecord) -> HostRow {
    HostRow {
        id: h.id.clone(),
        name: h.name.clone(),
        public_key: b64(&h.public_key),
        addresses: serde_json::to_string(&h.addresses).unwrap_or_else(|_| "[]".into()),
        port: h.port,
        role: h.role.as_str().into(),
        last_seen: h.last_seen,
    }
}

pub struct SqlControllerStore(pub RemoteDb);

impl ControllerStore for SqlControllerStore {
    fn hosts(&self) -> StoreResult<Vec<HostRecord>> {
        Ok(self
            .0
            .hosts()?
            .into_iter()
            .filter_map(|r| host_from(r).ok())
            .collect())
    }
    fn host(&self, id: &str) -> StoreResult<Option<HostRecord>> {
        self.0.host(id)?.map(host_from).transpose()
    }
    fn put_host(&self, h: &HostRecord) -> StoreResult<()> {
        self.0.put_host(&host_to(h))
    }
    fn remove_host(&self, id: &str) -> StoreResult<bool> {
        self.0.remove_host(id)
    }
    fn update_host(&self, h: &HostRecord) -> StoreResult<()> {
        // Only a host that is still listed is updated (a forgotten one stays gone).
        if self.0.host(&h.id)?.is_some() {
            self.0.put_host(&host_to(h))?;
        }
        Ok(())
    }
    /// Kept requests whose arguments do not read back are deleted, not kept
    /// and not counted.
    fn pending(&self, host_id: &str) -> StoreResult<Vec<PendingRecord>> {
        let mut out = vec![];
        for p in self.0.pending(host_id)? {
            match serde_json::from_str::<Value>(&p.args) {
                Ok(args) if args.is_object() => out.push(PendingRecord {
                    args,
                    host_id: p.host_id,
                    request_id: p.request_id,
                    made_at: p.made_at,
                }),
                _ => self.0.remove_pending(&p.host_id, &p.request_id)?,
            }
        }
        Ok(out)
    }
    fn pending_count(&self, host_id: &str) -> StoreResult<u32> {
        Ok(self.pending(host_id)?.len() as u32)
    }
    fn add_pending(&self, p: &PendingRecord) -> StoreResult<()> {
        self.0.add_pending(&PendingRow {
            host_id: p.host_id.clone(),
            request_id: p.request_id.clone(),
            args: p.args.to_string(),
            made_at: p.made_at,
        })
    }
    fn remove_pending(&self, host_id: &str, request_id: &str) -> StoreResult<()> {
        self.0.remove_pending(host_id, request_id)
    }
}
