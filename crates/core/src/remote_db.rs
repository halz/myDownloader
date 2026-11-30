//! The tables of remote control (devices, hosts, kept links, remembered
//! request ids, browser extensions) in the same database. Plain rows: the
//! protocol crate's types are mapped on in `src-tauri`.
//!
//! Only token hashes and public keys are kept; never a token, PSK, offer or
//! private key.

use crate::db::Db;
use rusqlite::{params, OptionalExtension};
use std::sync::Arc;

type R<T> = Result<T, String>;

fn e(err: rusqlite::Error) -> String {
    format!("Database error: {err}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfigRow {
    pub enabled: bool,
    pub listen_port: u16,
    pub device_name: String,
    pub extension_enabled: bool,
    pub extension_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub role: String,
    /// base64url
    pub public_key: String,
    /// hex SHA-256 of the access token
    pub token_hash: String,
    pub paired_at: i64,
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRow {
    pub id: String,
    pub name: String,
    pub public_key: String,
    /// JSON array of address strings
    pub addresses: String,
    pub port: u16,
    pub role: String,
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRow {
    pub host_id: String,
    pub request_id: String,
    /// JSON
    pub args: String,
    pub made_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionRow {
    pub id: String,
    pub name: String,
    pub origin: String,
    /// hex SHA-256 of the token
    pub token_hash: String,
    pub paired_at: i64,
    pub last_used: Option<i64>,
}

#[derive(Clone)]
pub struct RemoteDb {
    db: Arc<Db>,
}

impl RemoteDb {
    pub(crate) fn new(db: Arc<Db>) -> RemoteDb {
        RemoteDb { db }
    }

    /// For tests of the mapping layer: an in-memory database.
    pub fn open_memory() -> R<RemoteDb> {
        Ok(RemoteDb::new(Arc::new(
            Db::open_memory().map_err(|e| e.to_string())?,
        )))
    }

    // ------------------------------------------------------------ config

    pub fn config(&self) -> R<RemoteConfigRow> {
        let c = self.db.conn();
        c.execute("INSERT OR IGNORE INTO remote_config(id) VALUES(1)", [])
            .map_err(e)?;
        c.query_row(
            "SELECT enabled, listen_port, device_name, extension_enabled, extension_port FROM remote_config WHERE id=1",
            [],
            |r| {
                Ok(RemoteConfigRow {
                    enabled: r.get::<_, i64>(0)? != 0,
                    listen_port: r.get::<_, i64>(1)?.clamp(0, 65535) as u16,
                    device_name: r.get(2)?,
                    extension_enabled: r.get::<_, i64>(3)? != 0,
                    extension_port: r.get::<_, i64>(4)?.clamp(0, 65535) as u16,
                })
            },
        )
        .map_err(e)
    }

    pub fn set_config(&self, row: &RemoteConfigRow) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT INTO remote_config(id, enabled, listen_port, device_name, extension_enabled, extension_port)
             VALUES(1, ?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET enabled=?1, listen_port=?2, device_name=?3, extension_enabled=?4, extension_port=?5",
            params![
                row.enabled as i64,
                row.listen_port as i64,
                row.device_name,
                row.extension_enabled as i64,
                row.extension_port as i64
            ],
        )
        .map_err(e)?;
        Ok(())
    }

    // ----------------------------------------------------------- devices

    fn device_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRow> {
        Ok(DeviceRow {
            id: r.get(0)?,
            name: r.get(1)?,
            kind: r.get(2)?,
            role: r.get(3)?,
            public_key: r.get(4)?,
            token_hash: r.get(5)?,
            paired_at: r.get(6)?,
            last_seen: r.get(7)?,
        })
    }

    const DEV_COLS: &'static str =
        "id, name, kind, role, public_key, token_hash, paired_at, last_seen";

    pub fn devices(&self) -> R<Vec<DeviceRow>> {
        let c = self.db.conn();
        let mut st = c
            .prepare(&format!(
                "SELECT {} FROM remote_devices ORDER BY paired_at, id",
                Self::DEV_COLS
            ))
            .map_err(e)?;
        let rows = st.query_map([], Self::device_from).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    pub fn device(&self, id: &str) -> R<Option<DeviceRow>> {
        let c = self.db.conn();
        c.query_row(
            &format!("SELECT {} FROM remote_devices WHERE id=?1", Self::DEV_COLS),
            [id],
            Self::device_from,
        )
        .optional()
        .map_err(e)
    }

    pub fn put_device(&self, d: &DeviceRow) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT OR REPLACE INTO remote_devices(id, name, kind, role, public_key, token_hash, paired_at, last_seen)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![d.id, d.name, d.kind, d.role, d.public_key, d.token_hash, d.paired_at, d.last_seen],
        )
        .map_err(e)?;
        Ok(())
    }

    pub fn update_device(&self, id: &str, name: &str, role: &str) -> R<Option<DeviceRow>> {
        {
            let c = self.db.conn();
            c.execute(
                "UPDATE remote_devices SET name=?2, role=?3 WHERE id=?1",
                params![id, name, role],
            )
            .map_err(e)?;
        }
        self.device(id)
    }

    pub fn remove_device(&self, id: &str) -> R<bool> {
        let c = self.db.conn();
        c.execute("DELETE FROM remote_requests WHERE controller_id=?1", [id])
            .map_err(e)?;
        Ok(c.execute("DELETE FROM remote_devices WHERE id=?1", [id])
            .map_err(e)?
            > 0)
    }

    pub fn touch_device(&self, id: &str, at: i64) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "UPDATE remote_devices SET last_seen=?2 WHERE id=?1",
            params![id, at],
        )
        .map_err(e)?;
        Ok(())
    }

    // ---------------------------------------------------- remembered ids

    pub fn request_result(
        &self,
        controller: &str,
        request_id: &str,
        not_before: i64,
    ) -> R<Option<String>> {
        let c = self.db.conn();
        c.query_row(
            "SELECT result FROM remote_requests WHERE controller_id=?1 AND request_id=?2 AND at>=?3",
            params![controller, request_id, not_before],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)
    }

    pub fn put_request(&self, controller: &str, request_id: &str, result: &str, at: i64) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT OR REPLACE INTO remote_requests(controller_id, request_id, result, at) VALUES(?1,?2,?3,?4)",
            params![controller, request_id, result, at],
        )
        .map_err(e)?;
        Ok(())
    }

    /// Keeps the newest `keep` remembered ids of one controller.
    pub fn trim_requests(&self, controller: &str, keep: usize) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "DELETE FROM remote_requests WHERE controller_id=?1 AND rowid NOT IN
             (SELECT rowid FROM remote_requests WHERE controller_id=?1 ORDER BY at DESC, rowid DESC LIMIT ?2)",
            params![controller, keep as i64],
        )
        .map_err(e)?;
        Ok(())
    }

    pub fn prune_requests(&self, before: i64) -> R<()> {
        let c = self.db.conn();
        c.execute("DELETE FROM remote_requests WHERE at<?1", [before])
            .map_err(e)?;
        Ok(())
    }

    // ------------------------------------------------------------- hosts

    fn host_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<HostRow> {
        Ok(HostRow {
            id: r.get(0)?,
            name: r.get(1)?,
            public_key: r.get(2)?,
            addresses: r.get(3)?,
            port: r.get::<_, i64>(4)?.clamp(0, 65535) as u16,
            role: r.get(5)?,
            last_seen: r.get(6)?,
        })
    }

    const HOST_COLS: &'static str = "id, name, public_key, addresses, port, role, last_seen";

    pub fn hosts(&self) -> R<Vec<HostRow>> {
        let c = self.db.conn();
        let mut st = c
            .prepare(&format!(
                "SELECT {} FROM remote_hosts ORDER BY name, id",
                Self::HOST_COLS
            ))
            .map_err(e)?;
        let rows = st.query_map([], Self::host_from).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    pub fn host(&self, id: &str) -> R<Option<HostRow>> {
        let c = self.db.conn();
        c.query_row(
            &format!("SELECT {} FROM remote_hosts WHERE id=?1", Self::HOST_COLS),
            [id],
            Self::host_from,
        )
        .optional()
        .map_err(e)
    }

    pub fn put_host(&self, h: &HostRow) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT OR REPLACE INTO remote_hosts(id, name, public_key, addresses, port, role, last_seen) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![h.id, h.name, h.public_key, h.addresses, h.port as i64, h.role, h.last_seen],
        )
        .map_err(e)?;
        Ok(())
    }

    /// Also drops the host's kept requests.
    pub fn remove_host(&self, id: &str) -> R<bool> {
        let c = self.db.conn();
        c.execute("DELETE FROM remote_pending WHERE host_id=?1", [id])
            .map_err(e)?;
        Ok(c.execute("DELETE FROM remote_hosts WHERE id=?1", [id])
            .map_err(e)?
            > 0)
    }

    // ----------------------------------------------------------- pending

    pub fn pending(&self, host_id: &str) -> R<Vec<PendingRow>> {
        let c = self.db.conn();
        let mut st = c
            .prepare("SELECT host_id, request_id, args, made_at FROM remote_pending WHERE host_id=?1 ORDER BY made_at, request_id")
            .map_err(e)?;
        let rows = st
            .query_map([host_id], |r| {
                Ok(PendingRow {
                    host_id: r.get(0)?,
                    request_id: r.get(1)?,
                    args: r.get(2)?,
                    made_at: r.get(3)?,
                })
            })
            .map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    pub fn pending_count(&self, host_id: &str) -> R<u32> {
        let c = self.db.conn();
        c.query_row(
            "SELECT COUNT(*) FROM remote_pending WHERE host_id=?1",
            [host_id],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as u32)
        .map_err(e)
    }

    pub fn add_pending(&self, p: &PendingRow) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT OR REPLACE INTO remote_pending(host_id, request_id, args, made_at) VALUES(?1,?2,?3,?4)",
            params![p.host_id, p.request_id, p.args, p.made_at],
        )
        .map_err(e)?;
        Ok(())
    }

    pub fn remove_pending(&self, host_id: &str, request_id: &str) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "DELETE FROM remote_pending WHERE host_id=?1 AND request_id=?2",
            params![host_id, request_id],
        )
        .map_err(e)?;
        Ok(())
    }

    // -------------------------------------------------------- extensions

    fn ext_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExtensionRow> {
        Ok(ExtensionRow {
            id: r.get(0)?,
            name: r.get(1)?,
            origin: r.get(2)?,
            token_hash: r.get(3)?,
            paired_at: r.get(4)?,
            last_used: r.get(5)?,
        })
    }

    pub fn extensions(&self) -> R<Vec<ExtensionRow>> {
        let c = self.db.conn();
        let mut st = c
            .prepare("SELECT id, name, origin, token_hash, paired_at, last_used FROM extension_clients ORDER BY paired_at, id")
            .map_err(e)?;
        let rows = st.query_map([], Self::ext_from).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    pub fn put_extension(&self, x: &ExtensionRow) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "INSERT OR REPLACE INTO extension_clients(id, name, origin, token_hash, paired_at, last_used) VALUES(?1,?2,?3,?4,?5,?6)",
            params![x.id, x.name, x.origin, x.token_hash, x.paired_at, x.last_used],
        )
        .map_err(e)?;
        Ok(())
    }

    pub fn remove_extension(&self, id: &str) -> R<bool> {
        let c = self.db.conn();
        Ok(c.execute("DELETE FROM extension_clients WHERE id=?1", [id])
            .map_err(e)?
            > 0)
    }

    pub fn touch_extension(&self, id: &str, at: i64) -> R<()> {
        let c = self.db.conn();
        c.execute(
            "UPDATE extension_clients SET last_used=?2 WHERE id=?1",
            params![id, at],
        )
        .map_err(e)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_round_trip_and_removal_cascades() {
        let db = RemoteDb::open_memory().unwrap();
        let c = db.config().unwrap();
        assert!(!c.enabled);
        assert_eq!((c.listen_port, c.extension_port), (47822, 47821));
        db.set_config(&RemoteConfigRow {
            enabled: true,
            device_name: "Desk".into(),
            ..c
        })
        .unwrap();
        assert!(db.config().unwrap().enabled);

        let d = DeviceRow {
            id: "d1".into(),
            name: "Phone".into(),
            kind: "android".into(),
            role: "full".into(),
            public_key: "pk".into(),
            token_hash: "ab".into(),
            paired_at: 5,
            last_seen: None,
        };
        db.put_device(&d).unwrap();
        db.put_request("d1", "r1", "{}", 10).unwrap();
        assert_eq!(
            db.request_result("d1", "r1", 0).unwrap().as_deref(),
            Some("{}")
        );
        assert!(db.request_result("d1", "r1", 11).unwrap().is_none());
        assert_eq!(
            db.update_device("d1", "P2", "addOnly")
                .unwrap()
                .unwrap()
                .role,
            "addOnly"
        );
        assert!(db.remove_device("d1").unwrap());
        assert!(db.request_result("d1", "r1", 0).unwrap().is_none());

        let h = HostRow {
            id: "h".into(),
            name: "Desk".into(),
            public_key: "k".into(),
            addresses: "[]".into(),
            port: 1,
            role: "full".into(),
            last_seen: None,
        };
        db.put_host(&h).unwrap();
        db.add_pending(&PendingRow {
            host_id: "h".into(),
            request_id: "r".into(),
            args: "{}".into(),
            made_at: 1,
        })
        .unwrap();
        assert_eq!(db.pending_count("h").unwrap(), 1);
        db.remove_host("h").unwrap();
        assert_eq!(db.pending_count("h").unwrap(), 0);
    }
}
