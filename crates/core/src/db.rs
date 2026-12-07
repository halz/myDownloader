//! SQLite persistence. Secrets (account password / token) are never stored
//! here; only the optional archive password of a package is.

use crate::error::Result;
use crate::types::{AiState, ExtractState, ItemState};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone)]
pub struct PackageRow {
    pub id: i64,
    pub name: String,
    pub dest_dir: String,
    pub created_at: i64,
    pub password: Option<String>,
    pub extract_state: ExtractState,
    pub extract_progress: f64,
    pub extract_error: Option<String>,
    /// Files go in a folder named after the package (`dest_dir/name`).
    pub subfolder: bool,
}

#[derive(Debug, Clone)]
pub struct NewItem {
    pub file_id: String,
    pub url: String,
    pub name: String,
    pub relative_dir: String,
    pub size: u64,
    pub hash: String,
    pub source_url: Option<String>,
    /// Folder the file goes to when it is not the package's; '' = the package's.
    pub dest_dir: String,
    pub ai_state: AiState,
}

#[derive(Debug, Clone)]
pub struct ItemRow {
    pub id: i64,
    pub package_id: i64,
    pub file_id: String,
    pub url: String,
    pub name: String,
    pub relative_dir: String,
    pub size: u64,
    pub downloaded: u64,
    pub state: ItemState,
    pub error: Option<String>,
    pub hash: String,
    pub info_done: bool,
    pub final_path: Option<String>,
    pub single_conn: bool,
    pub verified: bool,
    pub dest_dir: String,
    pub ai_state: AiState,
    pub ai_error: Option<String>,
    pub source_url: Option<String>,
    /// Id shared by the volumes of one AI job (0 = none planned yet).
    pub ai_job: i64,
    /// The planned final path, '' until the job is planned and again after
    /// this file was moved.
    pub ai_target: String,
    /// The AI's answer for the set: `BookInfo` as JSON, `none` for "not a
    /// book of images", `NULL` while nobody was asked.
    pub ai_info: Option<String>,
    /// Size and MD5 of the staged file, taken when the job was planned
    /// (`<size>:<md5>`), '' until then. A file found at the planned name is
    /// taken for the moved book only when it matches.
    pub ai_src: String,
    /// The user renamed this item before it started: keep the name when the
    /// API reports another one.
    pub name_locked: bool,
    /// While a finished file is being renamed on disk: the path it is going
    /// to ('' otherwise). Makes the rename finish (or undo) after a crash.
    pub rename_to: String,
}

#[derive(Debug, Clone)]
pub struct WatchRow {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub interval_minutes: u32,
    pub dest_dir: String,
    pub enabled: bool,
    pub last_checked_at: Option<i64>,
    pub last_added_at: Option<i64>,
    pub last_error: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub next_check_at: i64,
    pub added_links: u32,
    /// Made or changed by a remote controller or the browser extension:
    /// its pages are read at public addresses only, on every check.
    pub restricted: bool,
    /// Name of the packages (and their folder) this watch makes; `None`:
    /// from the page title.
    pub package_name: Option<String>,
    pub package_subfolder: bool,
    pub password: Option<String>,
}

/// A watch link held back because the same book exists.
#[derive(Debug, Clone)]
pub struct SkippedRow {
    pub file_id: String,
    pub url: String,
    pub name: Option<String>,
    pub size: Option<u64>,
    /// A duplicate volume: the download item that stands in for it (the kept
    /// copy), whatever it is called by now. `None`: held for another reason.
    pub stand_in: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegRow {
    pub start: u64,
    /// Exclusive; `u64::MAX` when the size is unknown.
    pub end: u64,
    /// Bytes already written within this segment.
    pub pos: u64,
}

const ITEM_COLS: &str = "id, package_id, file_id, url, name, relative_dir, size, downloaded, state, error, hash, info_done, final_path, single_conn, verified, dest_dir, ai_state, ai_error, source_url, ai_job, ai_target, ai_info, ai_src, name_locked, rename_to";

fn item_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ItemRow> {
    Ok(ItemRow {
        id: r.get(0)?,
        package_id: r.get(1)?,
        file_id: r.get(2)?,
        url: r.get(3)?,
        name: r.get(4)?,
        relative_dir: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
        downloaded: r.get::<_, i64>(7)?.max(0) as u64,
        state: ItemState::parse(&r.get::<_, String>(8)?),
        error: r.get(9)?,
        hash: r.get(10)?,
        info_done: r.get::<_, i64>(11)? != 0,
        final_path: r.get(12)?,
        single_conn: r.get::<_, i64>(13)? != 0,
        verified: r.get::<_, i64>(14)? != 0,
        dest_dir: r.get(15)?,
        ai_state: AiState::parse(&r.get::<_, String>(16)?),
        ai_error: r.get(17)?,
        source_url: r.get(18)?,
        ai_job: r.get(19)?,
        ai_target: r.get(20)?,
        ai_info: r.get(21)?,
        ai_src: r.get(22)?,
        name_locked: r.get::<_, i64>(23)? != 0,
        rename_to: r.get(24)?,
    })
}

const WATCH_COLS: &str = "id, url, title, interval_minutes, dest_dir, enabled, last_checked_at, last_added_at, last_error, etag, last_modified, next_check_at, added_links, restricted, package_name, package_subfolder, password";

fn watch_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WatchRow> {
    Ok(WatchRow {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        interval_minutes: r.get::<_, i64>(3)?.max(0) as u32,
        dest_dir: r.get(4)?,
        enabled: r.get::<_, i64>(5)? != 0,
        last_checked_at: r.get(6)?,
        last_added_at: r.get(7)?,
        last_error: r.get(8)?,
        etag: r.get(9)?,
        last_modified: r.get(10)?,
        next_check_at: r.get(11)?,
        added_links: r.get::<_, i64>(12)?.max(0) as u32,
        restricted: r.get::<_, i64>(13)? != 0,
        package_name: r.get(14)?,
        package_subfolder: r.get::<_, i64>(15)? != 0,
        password: r.get(16)?,
    })
}

fn pkg_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PackageRow> {
    Ok(PackageRow {
        id: r.get(0)?,
        name: r.get(1)?,
        dest_dir: r.get(2)?,
        created_at: r.get(3)?,
        password: r.get(4)?,
        extract_state: ExtractState::parse(&r.get::<_, String>(5)?),
        extract_progress: r.get(6)?,
        extract_error: r.get(7)?,
        subfolder: r.get::<_, i64>(8)? != 0,
    })
}

const PKG_COLS: &str =
    "id, name, dest_dir, created_at, password, extract_state, extract_progress, extract_error, subfolder";

impl Db {
    /// The connection, for modules that keep their own tables here.
    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    pub fn open(path: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    #[allow(dead_code)]
    pub fn open_memory() -> Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Db> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS packages(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                dest_dir TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                password TEXT,
                extract_state TEXT NOT NULL DEFAULT 'none',
                extract_progress REAL NOT NULL DEFAULT 0,
                extract_error TEXT);
             CREATE TABLE IF NOT EXISTS items(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                package_id INTEGER NOT NULL REFERENCES packages(id) ON DELETE CASCADE,
                file_id TEXT NOT NULL,
                url TEXT NOT NULL,
                name TEXT NOT NULL,
                relative_dir TEXT NOT NULL DEFAULT '',
                size INTEGER NOT NULL DEFAULT 0,
                downloaded INTEGER NOT NULL DEFAULT 0,
                state TEXT NOT NULL,
                error TEXT,
                hash TEXT NOT NULL DEFAULT '',
                info_done INTEGER NOT NULL DEFAULT 0,
                final_path TEXT,
                single_conn INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS items_pkg ON items(package_id);
             CREATE TABLE IF NOT EXISTS segments(
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                idx INTEGER NOT NULL,
                start INTEGER NOT NULL,
                end INTEGER NOT NULL,
                pos INTEGER NOT NULL,
                PRIMARY KEY(item_id, idx));
             CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS watches(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                interval_minutes INTEGER NOT NULL,
                dest_dir TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_checked_at INTEGER,
                last_added_at INTEGER,
                last_error TEXT,
                etag TEXT,
                last_modified TEXT,
                next_check_at INTEGER NOT NULL DEFAULT 0,
                added_links INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS watch_links(
                watch_id INTEGER NOT NULL REFERENCES watches(id) ON DELETE CASCADE,
                key TEXT NOT NULL,
                status TEXT NOT NULL,
                checked_at INTEGER NOT NULL,
                PRIMARY KEY(watch_id, key));
             CREATE TABLE IF NOT EXISTS ai_tmp(path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS remote_config(
                id INTEGER PRIMARY KEY CHECK(id = 1),
                enabled INTEGER NOT NULL DEFAULT 0,
                listen_port INTEGER NOT NULL DEFAULT 47822,
                device_name TEXT NOT NULL DEFAULT '',
                extension_enabled INTEGER NOT NULL DEFAULT 0,
                extension_port INTEGER NOT NULL DEFAULT 47821);
             CREATE TABLE IF NOT EXISTS remote_devices(
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                role TEXT NOT NULL,
                public_key TEXT NOT NULL,
                token_hash TEXT NOT NULL,
                paired_at INTEGER NOT NULL,
                last_seen INTEGER);
             CREATE TABLE IF NOT EXISTS remote_hosts(
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                public_key TEXT NOT NULL,
                addresses TEXT NOT NULL,
                port INTEGER NOT NULL,
                role TEXT NOT NULL,
                last_seen INTEGER);
             CREATE TABLE IF NOT EXISTS remote_pending(
                host_id TEXT NOT NULL,
                request_id TEXT NOT NULL,
                args TEXT NOT NULL,
                made_at INTEGER NOT NULL,
                PRIMARY KEY(host_id, request_id));
             CREATE TABLE IF NOT EXISTS remote_requests(
                controller_id TEXT NOT NULL,
                request_id TEXT NOT NULL,
                result TEXT NOT NULL,
                at INTEGER NOT NULL,
                PRIMARY KEY(controller_id, request_id));
             CREATE TABLE IF NOT EXISTS extension_clients(
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                origin TEXT NOT NULL,
                token_hash TEXT NOT NULL,
                paired_at INTEGER NOT NULL,
                last_used INTEGER);",
        )?;
        // Columns added after the first release.
        let has_verified: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('items') WHERE name='verified'")?
            .exists([])?;
        if !has_verified {
            conn.execute(
                "ALTER TABLE items ADD COLUMN verified INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // Packages made before the package folder existed keep their
        // destinations: 0.
        let has_sub: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('packages') WHERE name='subfolder'")?
            .exists([])?;
        if !has_sub {
            conn.execute(
                "ALTER TABLE packages ADD COLUMN subfolder INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        for (col, def) in [
            ("dest_dir", "TEXT NOT NULL DEFAULT ''"),
            ("ai_state", "TEXT NOT NULL DEFAULT 'none'"),
            ("ai_error", "TEXT"),
            ("source_url", "TEXT"),
            ("ai_job", "INTEGER NOT NULL DEFAULT 0"),
            ("ai_target", "TEXT NOT NULL DEFAULT ''"),
            ("ai_info", "TEXT"),
            ("ai_src", "TEXT NOT NULL DEFAULT ''"),
            ("name_locked", "INTEGER NOT NULL DEFAULT 0"),
            ("rename_to", "TEXT NOT NULL DEFAULT ''"),
        ] {
            let has: bool = conn
                .prepare("SELECT 1 FROM pragma_table_info('items') WHERE name=?1")?
                .exists([col])?;
            if !has {
                conn.execute(&format!("ALTER TABLE items ADD COLUMN {col} {def}"), [])?;
            }
        }
        // What a watch holds back is remembered with what is needed to judge
        // it again; rows of the first format cannot be, so they are checked
        // anew.
        for (col, def) in [
            ("name", "TEXT"),
            ("size", "INTEGER"),
            ("url", "TEXT"),
            ("stand_in", "INTEGER"),
        ] {
            let has: bool = conn
                .prepare("SELECT 1 FROM pragma_table_info('watch_links') WHERE name=?1")?
                .exists([col])?;
            if !has {
                conn.execute(
                    &format!("ALTER TABLE watch_links ADD COLUMN {col} {def}"),
                    [],
                )?;
            }
        }
        // Watches made or changed from outside (a remote controller, the
        // extension) are read at public addresses only.
        let has_restricted: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('watches') WHERE name='restricted'")?
            .exists([])?;
        if !has_restricted {
            conn.execute(
                "ALTER TABLE watches ADD COLUMN restricted INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // Per-watch package settings (0.3.1). Watches that exist keep what
        // they did: the package folder follows the global setting as it is
        // now, no fixed name, no password.
        // Each column only if it is missing, and all in one transaction with
        // the backfill: an interrupted start leaves nothing half done.
        let col = |name: &str| -> rusqlite::Result<bool> {
            conn.prepare("SELECT 1 FROM pragma_table_info('watches') WHERE name=?1")?
                .exists([name])
        };
        if !col("package_subfolder")? || !col("package_name")? || !col("password")? {
            let had_folder = col("package_subfolder")?;
            let tx = conn.unchecked_transaction()?;
            if !col("package_name")? {
                tx.execute("ALTER TABLE watches ADD COLUMN package_name TEXT", [])?;
            }
            if !col("password")? {
                tx.execute("ALTER TABLE watches ADD COLUMN password TEXT", [])?;
            }
            if !had_folder {
                tx.execute(
                    "ALTER TABLE watches ADD COLUMN package_subfolder INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
                let stored: Option<bool> = tx
                    .query_row("SELECT value FROM kv WHERE key='settings'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?
                    .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
                    .and_then(|v| v.get("packageSubfolder").and_then(|b| b.as_bool()));
                let folder = stored.unwrap_or_else(|| {
                    crate::types::Settings::with_defaults(String::new()).package_subfolder
                });
                tx.execute("UPDATE watches SET package_subfolder=?1", [folder as i64])?;
            }
            tx.commit()?;
        }
        conn.execute("DELETE FROM watch_links WHERE status='existing'", [])?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<R>) -> Result<R> {
        let mut g = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(f(&mut g)?)
    }

    // ------------------------------------------------------------- kv

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0))
                .optional()
        })
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
                params![key, value],
            )
            .map(|_| ())
        })
    }

    // ------------------------------------------------------- packages

    #[allow(clippy::too_many_arguments)]
    pub fn insert_package(
        &self,
        name: &str,
        dest_dir: &str,
        password: Option<&str>,
        created_at: i64,
        subfolder: bool,
        items: &[NewItem],
        state: ItemState,
    ) -> Result<i64> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO packages(name,dest_dir,created_at,password,subfolder) VALUES(?1,?2,?3,?4,?5)",
                params![name, dest_dir, created_at, password, subfolder as i64],
            )?;
            let pid = tx.last_insert_rowid();
            {
                let mut st = tx.prepare(
                    "INSERT INTO items(package_id,file_id,url,name,relative_dir,size,state,hash,source_url,dest_dir,ai_state)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                )?;
                for it in items {
                    st.execute(params![
                        pid,
                        it.file_id,
                        it.url,
                        it.name,
                        it.relative_dir,
                        it.size as i64,
                        state.as_str(),
                        it.hash,
                        it.source_url,
                        it.dest_dir,
                        it.ai_state.as_str()
                    ])?;
                }
            }
            tx.commit()?;
            Ok(pid)
        })
    }

    /// Adds items to a package that already exists.
    pub fn insert_items(&self, pid: i64, items: &[NewItem], state: ItemState) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare(
                    "INSERT INTO items(package_id,file_id,url,name,relative_dir,size,state,hash,source_url,dest_dir,ai_state)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                )?;
                for it in items {
                    st.execute(params![
                        pid,
                        it.file_id,
                        it.url,
                        it.name,
                        it.relative_dir,
                        it.size as i64,
                        state.as_str(),
                        it.hash,
                        it.source_url,
                        it.dest_dir,
                        it.ai_state.as_str()
                    ])?;
                }
            }
            tx.commit()
        })
    }

    pub fn list_packages(&self) -> Result<Vec<PackageRow>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("SELECT {PKG_COLS} FROM packages ORDER BY id"))?;
            let rows = st.query_map([], pkg_from_row)?;
            rows.collect()
        })
    }

    pub fn get_package(&self, id: i64) -> Result<Option<PackageRow>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {PKG_COLS} FROM packages WHERE id=?1"),
                [id],
                pkg_from_row,
            )
            .optional()
        })
    }

    pub fn delete_package(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM packages WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    pub fn set_extract(
        &self,
        id: i64,
        state: ExtractState,
        progress: f64,
        error: Option<&str>,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE packages SET extract_state=?2, extract_progress=?3, extract_error=?4 WHERE id=?1",
                params![id, state.as_str(), progress, error],
            )
            .map(|_| ())
        })
    }

    pub fn reset_stale_extractions(&self) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE packages SET extract_state='failed', extract_progress=0,
                 extract_error='Extraction was interrupted' WHERE extract_state='extracting'",
                [],
            )
            .map(|_| ())
        })
    }

    // ---------------------------------------------------------- items

    pub fn items_of_package(&self, pid: i64) -> Result<Vec<ItemRow>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {ITEM_COLS} FROM items WHERE package_id=?1 ORDER BY id"
            ))?;
            let rows = st.query_map([pid], item_from_row)?;
            rows.collect()
        })
    }

    pub fn all_items(&self) -> Result<Vec<ItemRow>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("SELECT {ITEM_COLS} FROM items ORDER BY id"))?;
            let rows = st.query_map([], item_from_row)?;
            rows.collect()
        })
    }

    pub fn get_item(&self, id: i64) -> Result<Option<ItemRow>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {ITEM_COLS} FROM items WHERE id=?1"),
                [id],
                item_from_row,
            )
            .optional()
        })
    }

    pub fn queued_ids(&self, limit: usize) -> Result<Vec<i64>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT id FROM items WHERE state='queued' ORDER BY package_id, id LIMIT ?1",
            )?;
            let rows = st.query_map([limit as i64], |r| r.get(0))?;
            rows.collect()
        })
    }

    pub fn set_state(&self, id: i64, state: ItemState, error: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET state=?2, error=?3 WHERE id=?1",
                params![id, state.as_str(), error],
            )
            .map(|_| ())
        })
    }

    /// Moves every item of `ids` that is `queued` to `paused` in one
    /// statement, so the scheduler can never start one of them in between.
    pub fn pause_queued(&self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.with(|c| {
            let list = ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            c.execute(
                &format!(
                    "UPDATE items SET state='paused', error=NULL WHERE state='queued' AND id IN ({list})"
                ),
                [],
            )
        })
    }

    /// Several conditional transitions in one transaction.
    pub fn transition_many(&self, ids: &[i64], from: &[ItemState], to: ItemState) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.with(|c| {
            let states = from
                .iter()
                .map(|s| format!("'{}'", s.as_str()))
                .collect::<Vec<_>>()
                .join(",");
            let list = ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            c.execute(
                &format!(
                    "UPDATE items SET state=?1, error=NULL WHERE state IN ({states}) AND id IN ({list})"
                ),
                params![to.as_str()],
            )
        })
    }

    pub fn set_verified(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE items SET verified=1 WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    /// Forget name/hash knowledge so the next run asks `file/info` again.
    pub fn reset_info(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE items SET hash='', info_done=0 WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    pub fn set_info(&self, id: i64, name: &str, size: u64, hash: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET name=?2, size=?3, hash=?4, info_done=1 WHERE id=?1",
                params![id, name, size as i64, hash],
            )
            .map(|_| ())
        })
    }

    pub fn set_info_done(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE items SET info_done=1 WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    pub fn set_size(&self, id: i64, size: u64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET size=?2 WHERE id=?1",
                params![id, size as i64],
            )
            .map(|_| ())
        })
    }

    pub fn set_final_path(&self, id: i64, path: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET final_path=?2 WHERE id=?1",
                params![id, path],
            )
            .map(|_| ())
        })
    }

    pub fn set_single_conn(&self, id: i64, v: bool) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET single_conn=?2 WHERE id=?1",
                params![id, v as i64],
            )
            .map(|_| ())
        })
    }

    pub fn set_downloaded(&self, id: i64, n: u64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET downloaded=?2 WHERE id=?1",
                params![id, n as i64],
            )
            .map(|_| ())
        })
    }

    pub fn final_path_in_use(&self, path: &str, except_id: i64) -> Result<bool> {
        self.with(|c| {
            c.query_row(
                "SELECT 1 FROM items WHERE (lower(final_path)=lower(?1) OR lower(ai_target)=lower(?1)) AND id<>?2 LIMIT 1",
                params![path, except_id],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
        })
    }

    pub fn delete_item(&self, id: i64) -> Result<()> {
        self.with(|c| c.execute("DELETE FROM items WHERE id=?1", [id]).map(|_| ()))
    }

    pub fn package_item_count(&self, pid: i64) -> Result<(i64, i64)> {
        self.with(|c| {
            c.query_row(
                "SELECT COUNT(*), COALESCE(SUM(state='completed'),0) FROM items WHERE package_id=?1",
                [pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
    }

    /// Items that were mid-flight when the app stopped become queued.
    pub fn requeue_interrupted(&self) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET state='queued' WHERE state IN ('resolving','downloading','verifying')",
                [],
            )
            .map(|_| ())
        })
    }

    // ----------------------------------------------------- AI / planning

    /// Where an item goes and whether it is subject to AI renaming; only
    /// valid before its file path is fixed.
    pub fn set_plan(&self, id: i64, dest_dir: &str, relative_dir: &str, ai: AiState) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET dest_dir=?2, relative_dir=?3, ai_state=?4 WHERE id=?1",
                params![id, dest_dir, relative_dir, ai.as_str()],
            )
            .map(|_| ())
        })
    }

    pub fn set_ai(&self, id: i64, state: AiState, error: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET ai_state=?2, ai_error=?3 WHERE id=?1",
                params![id, state.as_str(), error],
            )
            .map(|_| ())
        })
    }

    /// The AI's answer (or `none`) for every volume of a set.
    pub fn ai_set_info(&self, ids: &[i64], info: &str) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for id in ids {
                tx.execute("UPDATE items SET ai_info=?2 WHERE id=?1", params![id, info])?;
            }
            tx.commit()
        })
    }

    /// Fixes the job: its id and the final path of every volume, in one go.
    pub fn ai_set_plan(&self, job: i64, targets: &[(i64, String, String)]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for (id, t, sig) in targets {
                tx.execute(
                    "UPDATE items SET ai_job=?2, ai_target=?3, ai_src=?4 WHERE id=?1",
                    params![id, job, t, sig],
                )?;
            }
            tx.commit()
        })
    }

    /// Forgets the plan of volumes that did not move yet.
    pub fn ai_clear_plan(&self, ids: &[i64]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for id in ids {
                tx.execute(
                    "UPDATE items SET ai_job=0, ai_target='', ai_src='' WHERE id=?1",
                    params![id],
                )?;
            }
            tx.commit()
        })
    }

    /// A volume reached its final place: location and state change together.
    pub fn ai_finish_member(
        &self,
        id: i64,
        name: &str,
        dest_dir: &str,
        final_path: &str,
        state: AiState,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET name=?2, dest_dir=?3, final_path=?4, relative_dir='', ai_state=?5, ai_error=NULL, ai_target='', ai_src='' WHERE id=?1",
                params![id, name, dest_dir, final_path, state.as_str()],
            )
            .map(|_| ())
        })
    }

    /// Marks the volumes that are still in the AI step as failed; those that
    /// already reached their place keep their state.
    pub fn ai_fail_unfinished(&self, ids: &[i64], msg: &str) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for id in ids {
                tx.execute(
                    "UPDATE items SET ai_state='failed', ai_error=?2 WHERE id=?1 AND ai_state IN ('processing','pending')",
                    params![id, msg],
                )?;
            }
            tx.commit()
        })
    }

    /// A later volume waits for its first part: written only while the row
    /// still waits and has no job (a part that was finished meanwhile is not
    /// touched). False when nothing was written.
    pub fn ai_set_waiting(&self, id: i64, hint: &str) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET ai_state='pending', ai_error=?2
                 WHERE id=?1 AND ai_state IN ('pending','failed') AND ai_job=0",
                params![id, hint],
            )
            .map(|n| n > 0)
        })
    }

    /// Only an unfinished volume goes back to `processing`.
    pub fn ai_begin(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET ai_state='processing', ai_error=NULL WHERE id=?1 AND ai_state IN ('pending','processing','failed')",
                [id],
            )
            .map(|_| ())
        })
    }

    pub fn ai_tmp_add(&self, path: &str) -> Result<()> {
        self.with(|c| {
            c.execute("INSERT OR IGNORE INTO ai_tmp(path) VALUES(?1)", [path])
                .map(|_| ())
        })
    }

    pub fn ai_tmp_remove(&self, path: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM ai_tmp WHERE path=?1", [path])
                .map(|_| ())
        })
    }

    pub fn ai_tmp_all(&self) -> Result<Vec<String>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT path FROM ai_tmp")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect()
        })
    }

    /// An item that has not started gets another name (kept when the API
    /// reports its own); its reserved path, if any, is forgotten. One
    /// statement, and only while the item is still waiting with no data: false
    /// when it has started in the meantime.
    pub fn rename_unstarted(&self, id: i64, name: &str) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET name=?2, name_locked=1, final_path=NULL
                 WHERE id=?1 AND state IN ('queued','paused','failed') AND downloaded=0",
                params![id, name],
            )
            .map(|n| n > 0)
        })
    }

    /// A finished file is about to be renamed on disk to `to`.
    pub fn rename_begin(&self, id: i64, to: &str) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE items SET rename_to=?2 WHERE id=?1", params![id, to])
                .map(|_| ())
        })
    }

    /// The file is at its new path: name and path change together.
    pub fn rename_finish(&self, id: i64, name: &str, final_path: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET name=?2, final_path=?3, rename_to='' WHERE id=?1",
                params![id, name, final_path],
            )
            .map(|_| ())
        })
    }

    /// The rename did not happen.
    pub fn rename_clear(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE items SET rename_to='' WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    /// Packages that still have a file in the AI step.
    pub fn package_ai_open(&self, pid: i64) -> Result<bool> {
        self.with(|c| {
            c.query_row(
                "SELECT 1 FROM items WHERE package_id=?1 AND ai_state IN ('pending','processing','failed') LIMIT 1",
                [pid],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
        })
    }

    /// An interrupted AI step starts over.
    pub fn reset_stale_ai(&self) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE items SET ai_state='pending' WHERE ai_state='processing'",
                [],
            )
            .map(|_| ())
        })
    }

    // -------------------------------------------------------- watches

    /// A new watch and the links already dealt with, in one transaction: a
    /// failed write leaves no watch that would queue the whole page.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_watch_with_seen(
        &self,
        url: &str,
        title: &str,
        interval: u32,
        dest_dir: &str,
        next_check_at: i64,
        restricted: bool,
        package_name: Option<&str>,
        package_subfolder: bool,
        password: Option<&str>,
        seen: &[(String, &str)],
        now: i64,
    ) -> Result<i64> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO watches(url,title,interval_minutes,dest_dir,next_check_at,restricted,package_name,package_subfolder,password) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    url,
                    title,
                    interval,
                    dest_dir,
                    next_check_at,
                    restricted as i64,
                    package_name,
                    package_subfolder as i64,
                    password
                ],
            )?;
            let id = tx.last_insert_rowid();
            {
                let mut st = tx.prepare(
                    "INSERT INTO watch_links(watch_id,key,status,checked_at) VALUES(?1,?2,?3,?4)
                     ON CONFLICT(watch_id,key) DO UPDATE SET status=?3, checked_at=?4",
                )?;
                for (k, status) in seen {
                    st.execute(params![id, k, status, now])?;
                }
            }
            tx.commit()?;
            Ok(id)
        })
    }

    /// The packages this watch makes: their name (`None`: from the page
    /// title), folder flag and archive password.
    pub fn set_watch_package(
        &self,
        id: i64,
        package_name: Option<&str>,
        package_subfolder: bool,
        password: Option<&str>,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE watches SET package_name=?2, package_subfolder=?3, password=?4 WHERE id=?1",
                params![id, package_name, package_subfolder as i64, password],
            )
            .map(|_| ())
        })
    }

    /// Marks a watch as one whose pages are read at public addresses only.
    /// There is no way back except removing the watch.
    pub fn set_watch_restricted(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE watches SET restricted=1 WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    pub fn list_watches(&self) -> Result<Vec<WatchRow>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("SELECT {WATCH_COLS} FROM watches ORDER BY id"))?;
            let rows = st.query_map([], watch_from_row)?;
            rows.collect()
        })
    }

    pub fn get_watch(&self, id: i64) -> Result<Option<WatchRow>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {WATCH_COLS} FROM watches WHERE id=?1"),
                [id],
                watch_from_row,
            )
            .optional()
        })
    }

    pub fn update_watch_settings(
        &self,
        id: i64,
        dest_dir: &str,
        interval: u32,
        enabled: bool,
        next_check_at: i64,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE watches SET dest_dir=?2, interval_minutes=?3, enabled=?4, next_check_at=?5 WHERE id=?1",
                params![id, dest_dir, interval, enabled as i64, next_check_at],
            )
            .map(|_| ())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_watch_checked(
        &self,
        id: i64,
        now: i64,
        title: Option<&str>,
        error: Option<&str>,
        validators: Option<(Option<&str>, Option<&str>)>,
        next_check_at: i64,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE watches SET last_checked_at=?2, last_error=?3, next_check_at=?4 WHERE id=?1",
                params![id, now, error, next_check_at],
            )?;
            if let Some(t) = title.filter(|t| !t.is_empty()) {
                c.execute("UPDATE watches SET title=?2 WHERE id=?1", params![id, t])?;
            }
            if let Some((e, m)) = validators {
                c.execute(
                    "UPDATE watches SET etag=?2, last_modified=?3 WHERE id=?1",
                    params![id, e, m],
                )?;
            }
            Ok(())
        })
    }

    pub fn clear_watch_validators(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE watches SET etag=NULL, last_modified=NULL WHERE id=?1",
                [id],
            )
            .map(|_| ())
        })
    }

    pub fn add_watch_added(&self, id: i64, count: u32, now: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE watches SET added_links=added_links+?2, last_added_at=?3 WHERE id=?1",
                params![id, count, now],
            )
            .map(|_| ())
        })
    }

    pub fn delete_watch(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM watches WHERE id=?1", [id])
                .map(|_| ())
        })
    }

    /// key -> (status, checked_at)
    pub fn watch_links(&self, id: i64) -> Result<HashMap<String, (String, i64)>> {
        self.with(|c| {
            let mut st =
                c.prepare("SELECT key, status, checked_at FROM watch_links WHERE watch_id=?1")?;
            let rows = st.query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (r.get::<_, String>(1)?, r.get::<_, i64>(2)?),
                ))
            })?;
            rows.collect()
        })
    }

    pub fn watch_count_status(&self, id: i64, status: &str) -> Result<u32> {
        self.with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM watch_links WHERE watch_id=?1 AND status=?2",
                params![id, status],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n.max(0) as u32)
        })
    }

    /// Links held back because the book exists, with what is needed to judge
    /// them again.
    pub fn watch_skipped(&self, id: i64) -> Result<Vec<SkippedRow>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT key, url, name, size, stand_in FROM watch_links WHERE watch_id=?1 AND status='skipped' ORDER BY checked_at, key",
            )?;
            let rows = st.query_map([id], |r| {
                let key: String = r.get(0)?;
                Ok(SkippedRow {
                    file_id: key.strip_prefix("f:").unwrap_or(&key).to_string(),
                    url: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    name: r.get(2)?,
                    size: r.get::<_, Option<i64>>(3)?.map(|s| s.max(0) as u64),
                    stand_in: r.get(4)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Records a link as skipped together with its name, size and address.
    pub fn watch_set_skipped(&self, id: i64, rows: &[SkippedRow], now: i64) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare(
                    "INSERT INTO watch_links(watch_id,key,status,checked_at,name,size,url,stand_in) VALUES(?1,?2,'skipped',?3,?4,?5,?6,?7)
                     ON CONFLICT(watch_id,key) DO UPDATE SET status='skipped', checked_at=?3, name=?4, size=?5, url=?6, stand_in=?7",
                )?;
                for r in rows {
                    st.execute(params![
                        id,
                        format!("f:{}", r.file_id),
                        now,
                        r.name,
                        r.size.map(|s| s as i64),
                        r.url,
                        r.stand_in
                    ])?;
                }
            }
            tx.commit()
        })
    }

    /// The newest item downloading this remote file, if any.
    pub fn item_id_by_file(&self, file_id: &str) -> Result<Option<i64>> {
        self.with(|c| {
            c.query_row(
                "SELECT MAX(id) FROM items WHERE file_id=?1",
                [file_id],
                |r| r.get::<_, Option<i64>>(0),
            )
        })
    }

    pub fn watch_forget(&self, id: i64, keys: &[String]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            for k in keys {
                tx.execute(
                    "DELETE FROM watch_links WHERE watch_id=?1 AND key=?2",
                    params![id, k],
                )?;
            }
            tx.commit()
        })
    }

    pub fn upsert_watch_links(&self, id: i64, entries: &[(String, &str)], now: i64) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare(
                    "INSERT INTO watch_links(watch_id,key,status,checked_at) VALUES(?1,?2,?3,?4)
                     ON CONFLICT(watch_id,key) DO UPDATE SET status=?3, checked_at=?4",
                )?;
                for (k, status) in entries {
                    st.execute(params![id, k, status, now])?;
                }
            }
            tx.commit()
        })
    }

    // ------------------------------------------------------- segments

    pub fn load_segments(&self, id: i64) -> Result<Vec<SegRow>> {
        self.with(|c| {
            let mut st =
                c.prepare("SELECT start, end, pos FROM segments WHERE item_id=?1 ORDER BY idx")?;
            let rows = st.query_map([id], |r| {
                let end: i64 = r.get(1)?;
                Ok(SegRow {
                    start: r.get::<_, i64>(0)?.max(0) as u64,
                    end: if end < 0 { u64::MAX } else { end as u64 },
                    pos: r.get::<_, i64>(2)?.max(0) as u64,
                })
            })?;
            rows.collect()
        })
    }

    pub fn save_segments(&self, id: i64, segs: &[SegRow], downloaded: u64) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM segments WHERE item_id=?1", [id])?;
            {
                let mut st = tx.prepare(
                    "INSERT INTO segments(item_id,idx,start,end,pos) VALUES(?1,?2,?3,?4,?5)",
                )?;
                for (i, s) in segs.iter().enumerate() {
                    let end = if s.end == u64::MAX { -1 } else { s.end as i64 };
                    st.execute(params![id, i as i64, s.start as i64, end, s.pos as i64])?;
                }
            }
            tx.execute(
                "UPDATE items SET downloaded=?2 WHERE id=?1",
                params![id, downloaded as i64],
            )?;
            tx.commit()
        })
    }

    pub fn clear_segments(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM segments WHERE item_id=?1", [id])
                .map(|_| ())
        })
    }
}
