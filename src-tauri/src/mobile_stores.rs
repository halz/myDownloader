//! Storage of the Android app (the controller side only), as files in the
//! app-private data directory. The Android app has no SQLite database and no
//! OS keychain of its own to use: the app's private directory is readable by
//! this app alone, and the manifest excludes it from backups
//! (`android:allowBackup="false"` and the data extraction rules).
//!
//! The same traits the desktop implements in `remote_stores.rs` and
//! `secrets.rs`: [`mydownloader_remote::SecretStore`] for the device's private
//! key and access tokens, [`mydownloader_remote::ControllerStore`] for the PCs
//! and the kept requests.

use mydownloader_remote::util::{b64, unb64};
use mydownloader_remote::{
    ControllerStore, HostRecord, PendingRecord, Role, SecretStore, Secrets, StoreResult,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Writes `bytes` to `path` so that a reader sees the old file or the new one,
/// never half of it, and only this user can read it (mode 0600 on Unix).
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// The device's private key and the access tokens it holds, in one JSON file.
pub struct FileSecretStore(pub PathBuf);

impl SecretStore for FileSecretStore {
    fn load(&self) -> Result<Option<Secrets>, String> {
        match std::fs::read_to_string(&self.0) {
            Ok(v) => serde_json::from_str(&v)
                .map(Some)
                .map_err(|_| "The remote-control key file of this device is unreadable".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("The remote-control key file cannot be read: {e}")),
        }
    }

    fn save(&self, s: &Secrets) -> Result<(), String> {
        let json = serde_json::to_string(s).map_err(|e| e.to_string())?;
        write_private(&self.0, json.as_bytes())
            .map_err(|e| format!("Could not save the remote-control key file: {e}"))
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct HostRow {
    id: String,
    name: String,
    public_key: String,
    addresses: Vec<String>,
    port: u16,
    role: String,
    last_seen: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PendingRow {
    host_id: String,
    request_id: String,
    args: Value,
    made_at: i64,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Table {
    #[serde(default)]
    hosts: Vec<HostRow>,
    #[serde(default)]
    pending: Vec<PendingRow>,
}

fn host_from(r: &HostRow) -> Option<HostRecord> {
    Some(HostRecord {
        id: r.id.clone(),
        name: r.name.clone(),
        public_key: unb64(&r.public_key)?.try_into().ok()?,
        addresses: r.addresses.clone(),
        port: r.port,
        role: Role::parse(&r.role)?,
        last_seen: r.last_seen,
    })
}

fn host_to(h: &HostRecord) -> HostRow {
    HostRow {
        id: h.id.clone(),
        name: h.name.clone(),
        public_key: b64(&h.public_key),
        addresses: h.addresses.clone(),
        port: h.port,
        role: h.role.as_str().into(),
        last_seen: h.last_seen,
    }
}

/// The PCs this phone controls and the requests kept for them, in one JSON
/// file that is rewritten (atomically) after every change.
pub struct FileControllerStore {
    path: PathBuf,
    table: Mutex<Table>,
}

impl FileControllerStore {
    /// Reads the file. A missing file is an empty list. A damaged one is set
    /// aside as `<name>.damaged` and the list starts empty (the PCs can be
    /// paired again); it is never silently overwritten.
    pub fn open(path: PathBuf) -> FileControllerStore {
        let table = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| {
                let mut aside = path.as_os_str().to_owned();
                aside.push(".damaged");
                let _ = std::fs::rename(&path, PathBuf::from(aside));
                Table::default()
            }),
            Err(_) => Table::default(),
        };
        FileControllerStore {
            path,
            table: Mutex::new(table),
        }
    }

    /// Applies `f` to a copy of the table and keeps the result only when the
    /// file was written, so memory never claims more than the disk holds.
    fn change<T>(&self, f: impl FnOnce(&mut Table) -> T) -> StoreResult<T> {
        let mut table = self.table.lock().unwrap();
        let mut next = table.clone();
        let out = f(&mut next);
        let json = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        write_private(&self.path, &json)?;
        *table = next;
        Ok(out)
    }
}

impl ControllerStore for FileControllerStore {
    fn hosts(&self) -> StoreResult<Vec<HostRecord>> {
        let mut v: Vec<HostRecord> = self
            .table
            .lock()
            .unwrap()
            .hosts
            .iter()
            .filter_map(host_from)
            .collect();
        v.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        Ok(v)
    }

    fn host(&self, id: &str) -> StoreResult<Option<HostRecord>> {
        Ok(self
            .table
            .lock()
            .unwrap()
            .hosts
            .iter()
            .find(|h| h.id == id)
            .and_then(host_from))
    }

    fn put_host(&self, h: &HostRecord) -> StoreResult<()> {
        let row = host_to(h);
        self.change(|t| {
            t.hosts.retain(|x| x.id != row.id);
            t.hosts.push(row);
        })
    }

    fn remove_host(&self, id: &str) -> StoreResult<bool> {
        self.change(|t| {
            t.pending.retain(|p| p.host_id != id);
            let before = t.hosts.len();
            t.hosts.retain(|h| h.id != id);
            t.hosts.len() != before
        })
    }

    fn update_host(&self, h: &HostRecord) -> StoreResult<()> {
        // Only a host that is still listed is updated (a forgotten one stays gone).
        if self
            .table
            .lock()
            .unwrap()
            .hosts
            .iter()
            .all(|x| x.id != h.id)
        {
            return Ok(());
        }
        self.put_host(h)
    }

    fn pending(&self, host_id: &str) -> StoreResult<Vec<PendingRecord>> {
        let mut v: Vec<PendingRecord> = self
            .table
            .lock()
            .unwrap()
            .pending
            .iter()
            .filter(|p| p.host_id == host_id)
            .map(|p| PendingRecord {
                host_id: p.host_id.clone(),
                request_id: p.request_id.clone(),
                args: p.args.clone(),
                made_at: p.made_at,
            })
            .collect();
        v.sort_by(|a, b| (a.made_at, &a.request_id).cmp(&(b.made_at, &b.request_id)));
        Ok(v)
    }

    fn pending_count(&self, host_id: &str) -> StoreResult<u32> {
        Ok(self
            .table
            .lock()
            .unwrap()
            .pending
            .iter()
            .filter(|p| p.host_id == host_id)
            .count() as u32)
    }

    fn add_pending(&self, p: &PendingRecord) -> StoreResult<()> {
        let row = PendingRow {
            host_id: p.host_id.clone(),
            request_id: p.request_id.clone(),
            args: p.args.clone(),
            made_at: p.made_at,
        };
        self.change(|t| {
            t.pending
                .retain(|x| !(x.host_id == row.host_id && x.request_id == row.request_id));
            t.pending.push(row);
        })
    }

    fn remove_pending(&self, host_id: &str, request_id: &str) -> StoreResult<()> {
        self.change(|t| {
            t.pending
                .retain(|p| !(p.host_id == host_id && p.request_id == request_id));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(id: &str, name: &str) -> HostRecord {
        HostRecord {
            id: id.into(),
            name: name.into(),
            public_key: [7; 32],
            addresses: vec!["100.64.0.1".into()],
            port: 47822,
            role: Role::Full,
            last_seen: None,
        }
    }

    fn pending(host: &str, req: &str, at: i64) -> PendingRecord {
        PendingRecord {
            host_id: host.into(),
            request_id: req.into(),
            args: json!({"text": "x"}),
            made_at: at,
        }
    }

    #[test]
    fn secrets_round_trip_and_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSecretStore(dir.path().join("remote-secrets.json"));
        assert!(store.load().unwrap().is_none());
        let mut s = Secrets {
            private_key: "k".into(),
            ..Default::default()
        };
        s.access_tokens.insert("h1".into(), "t1".into());
        store.save(&s).unwrap();
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.private_key, "k");
        assert_eq!(back.access_tokens.get("h1").map(String::as_str), Some("t1"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&store.0).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn an_unreadable_secrets_file_is_an_error_not_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        std::fs::write(&p, "not json").unwrap();
        assert!(FileSecretStore(p).load().is_err());
    }

    #[test]
    fn hosts_and_kept_requests_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        {
            let s = FileControllerStore::open(p.clone());
            s.put_host(&host("b", "Beta")).unwrap();
            s.put_host(&host("a", "Alpha")).unwrap();
            s.add_pending(&pending("a", "r2", 20)).unwrap();
            s.add_pending(&pending("a", "r1", 10)).unwrap();
        }
        let s = FileControllerStore::open(p);
        let names: Vec<_> = s.hosts().unwrap().into_iter().map(|h| h.name).collect();
        assert_eq!(names, ["Alpha", "Beta"]);
        assert_eq!(s.host("a").unwrap().unwrap().public_key, [7; 32]);
        assert_eq!(s.pending_count("a").unwrap(), 2);
        let ids: Vec<_> = s
            .pending("a")
            .unwrap()
            .into_iter()
            .map(|p| p.request_id)
            .collect();
        assert_eq!(ids, ["r1", "r2"]);
        assert_eq!(s.pending_count("b").unwrap(), 0);
    }

    #[test]
    fn forgetting_a_host_drops_its_kept_requests_and_update_does_not_resurrect() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileControllerStore::open(dir.path().join("c.json"));
        s.put_host(&host("a", "A")).unwrap();
        s.add_pending(&pending("a", "r", 1)).unwrap();
        assert!(s.remove_host("a").unwrap());
        assert!(!s.remove_host("a").unwrap());
        assert_eq!(s.pending_count("a").unwrap(), 0);
        s.update_host(&host("a", "A2")).unwrap();
        assert!(s.host("a").unwrap().is_none());
    }

    #[test]
    fn putting_a_request_again_replaces_it_and_remove_pending_works() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileControllerStore::open(dir.path().join("c.json"));
        s.add_pending(&pending("a", "r", 1)).unwrap();
        s.add_pending(&pending("a", "r", 2)).unwrap();
        assert_eq!(s.pending("a").unwrap().len(), 1);
        assert_eq!(s.pending("a").unwrap()[0].made_at, 2);
        s.remove_pending("a", "r").unwrap();
        assert_eq!(s.pending_count("a").unwrap(), 0);
    }

    #[test]
    fn a_damaged_file_is_kept_aside_and_the_list_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        std::fs::write(&p, "{broken").unwrap();
        let s = FileControllerStore::open(p.clone());
        assert!(s.hosts().unwrap().is_empty());
        assert!(dir.path().join("c.json.damaged").exists());
        s.put_host(&host("a", "A")).unwrap();
        assert_eq!(FileControllerStore::open(p).hosts().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_write_leaves_memory_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        // The file's directory does not exist: every write fails.
        let s = FileControllerStore::open(dir.path().join("missing").join("c.json"));
        assert!(s.put_host(&host("a", "A")).is_err());
        assert!(s.hosts().unwrap().is_empty());
    }
}
