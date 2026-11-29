//! AI renaming: after an image archive has been downloaded into the staging
//! folder its cover is read by a model and the file is renamed and moved to
//! its final folder.

mod image;
pub mod mover;
pub mod providers;

use crate::db::ItemRow;
use crate::engine::{split_name, Engine};
use crate::extract::ArchiveSet;
use crate::rules::{extension_of, resolve_dest, RuleCtx};
use crate::titlekey::{normalize_volume, pad_volume, title_key};
use crate::types::*;
use crate::util::{safe_join, sanitize_component};
use providers::{AiHttp, Endpoints};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Where API keys live. The desktop shell implements this with the OS
/// keychain. Keys never go to SQLite, logs, events or error texts.
pub trait KeyStore: Send + Sync {
    fn get(&self, provider: AiProvider) -> Option<String>;
    /// `None` removes the key.
    fn set(&self, provider: AiProvider, key: Option<&str>) -> Result<(), String>;
    fn status(&self) -> AiKeyStatus {
        AiKeyStatus {
            anthropic: self.get(AiProvider::Anthropic).is_some(),
            openai_compatible: self.get(AiProvider::OpenaiCompatible).is_some(),
        }
    }
}

/// Keys kept in memory only (tests, and the shell when there is no keychain).
#[derive(Default)]
pub struct MemoryKeyStore {
    keys: Mutex<[Option<String>; 2]>,
}

impl MemoryKeyStore {
    pub fn new() -> Self {
        Self::default()
    }
    fn idx(p: AiProvider) -> usize {
        match p {
            AiProvider::Anthropic => 0,
            AiProvider::OpenaiCompatible => 1,
        }
    }
}

impl KeyStore for MemoryKeyStore {
    fn get(&self, p: AiProvider) -> Option<String> {
        self.keys.lock().unwrap()[Self::idx(p)].clone()
    }
    fn set(&self, p: AiProvider, key: Option<&str>) -> Result<(), String> {
        self.keys.lock().unwrap()[Self::idx(p)] = key.map(str::to_string);
        Ok(())
    }
}

/// Endpoint overrides (tests, debug builds) handed to [`crate::CoreConfig`].
#[derive(Debug, Clone, Default)]
pub struct AiEndpoints {
    /// Default `https://api.anthropic.com`.
    pub anthropic_base: Option<String>,
    /// Replaces `settings.ai.openaiBaseUrl`.
    pub openai_base: Option<String>,
}

pub struct AiHub {
    keys: Arc<dyn KeyStore>,
    http: AiHttp,
    endpoints: Endpoints,
    sem: Semaphore,
    active: Mutex<HashSet<i64>>,
    force_copy: bool,
    fault: Option<mover::Fault>,
}

/// Covers read at the same time.
const MAX_PARALLEL: usize = 2;
/// Cover files larger than this are skipped by the reader.
const MAX_COVER_BYTES: u64 = 32 * 1024 * 1024;
/// Below this the AI is not trusted.
pub const MIN_CONFIDENCE: f64 = 0.5;

impl AiHub {
    pub fn new(
        keys: Arc<dyn KeyStore>,
        eps: &AiEndpoints,
        retry_base: std::time::Duration,
        max_wait: std::time::Duration,
        force_copy: bool,
        fault: Option<mover::Fault>,
    ) -> AiHub {
        let mut ep = Endpoints::default();
        if let Some(b) = eps.anthropic_base.as_ref().filter(|b| !b.trim().is_empty()) {
            ep.anthropic_base = b.trim().to_string();
        }
        ep.openai_override = eps.openai_base.clone().filter(|b| !b.trim().is_empty());
        ep.retry_base = retry_base;
        ep.max_wait = max_wait;
        AiHub {
            keys,
            http: AiHttp::new(),
            endpoints: ep,
            sem: Semaphore::new(MAX_PARALLEL),
            active: Mutex::new(HashSet::new()),
            force_copy,
            fault,
        }
    }

    pub fn keys(&self) -> &Arc<dyn KeyStore> {
        &self.keys
    }
}

struct ActiveGuard<'a>(&'a Mutex<HashSet<i64>>, Vec<i64>);
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        let mut g = self.0.lock().unwrap();
        for id in &self.1 {
            g.remove(id);
        }
    }
}

// ------------------------------------------------------------------ naming

/// The file name (without suffix) for a book.
pub fn rename_base(settings: &AiSettings, info: &BookInfo) -> String {
    let volume = normalize_volume(&info.volume);
    let template = if volume.is_empty() {
        &settings.rename_template_no_volume
    } else {
        &settings.rename_template
    };
    let name = template
        .replace("{title}", info.title.trim())
        .replace("{volume2}", &pad_volume(&volume))
        .replace("{volume}", &volume)
        .replace("{author}", info.author.trim())
        .replace("{publisher}", info.publisher.trim());
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_component(&name)
}

/// Placeholders a rename template may use.
pub fn check_template(t: &str) -> Result<(), String> {
    let mut rest = t;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            return Err("a \"{\" without a closing \"}\"".into());
        };
        let name = &after[..j];
        if !["title", "volume", "volume2", "author", "publisher"].contains(&name) {
            return Err(format!(
                "unknown placeholder {{{name}}} (use {{title}} {{volume}} {{volume2}} {{author}} {{publisher}})"
            ));
        }
        rest = &after[j + 1..];
    }
    Ok(())
}

fn path_of(item: &ItemRow, pkg_dest: &str) -> PathBuf {
    match &item.final_path {
        Some(p) => PathBuf::from(p),
        None => {
            let base = if item.dest_dir.is_empty() {
                pkg_dest
            } else {
                &item.dest_dir
            };
            safe_join(Path::new(base), &item.relative_dir, &item.name)
        }
    }
}

fn file_name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn not_waiting() -> String {
    "This file is not waiting in the AI folder".to_string()
}

enum Run {
    Done,
    /// Nothing to do now (waiting for other volumes, or already running).
    Skipped,
}

/// What the AI step decided for a set.
#[derive(Clone)]
enum Decision {
    /// A book of images: renamed from the cover.
    Book(BookInfo),
    /// Not one (or the AI is off): moved on under its own name.
    Plain,
}

impl Decision {
    fn final_state(&self) -> AiState {
        match self {
            Decision::Book(_) => AiState::Done,
            Decision::Plain => AiState::None,
        }
    }
    fn to_db(&self) -> String {
        match self {
            Decision::Book(i) => serde_json::to_string(i).unwrap_or_else(|_| "none".into()),
            Decision::Plain => "none".into(),
        }
    }
    fn from_db(s: &str) -> Option<Decision> {
        if s == "none" {
            return Some(Decision::Plain);
        }
        serde_json::from_str::<BookInfo>(s).ok().map(Decision::Book)
    }
}

/// Why a step stopped.
enum Fail {
    /// The process "died" here (tests only): nothing is cleaned up.
    Crash,
    Msg(String),
}

impl From<String> for Fail {
    fn from(s: String) -> Fail {
        Fail::Msg(s)
    }
}

impl From<&str> for Fail {
    fn from(s: &str) -> Fail {
        Fail::Msg(s.to_string())
    }
}

/// A volume of a split archive that is not the first one.
fn is_later_volume(name: &str) -> bool {
    static R: std::sync::OnceLock<(regex::Regex, regex::Regex, regex::Regex)> =
        std::sync::OnceLock::new();
    let (part, legacy, numbered) = R.get_or_init(|| {
        (
            regex::Regex::new(r"(?i)\.part0*(\d+)\.rar$").expect("regex"),
            regex::Regex::new(r"(?i)\.r\d{2,}$").expect("regex"),
            regex::Regex::new(r"(?i)\.(?:7z|zip|rar)\.0*(\d+)$").expect("regex"),
        )
    });
    let not_one = |c: Option<regex::Captures<'_>>| c.is_some_and(|c| &c[1] != "1");
    not_one(part.captures(name)) || legacy.is_match(name) || not_one(numbered.captures(name))
}

/// What the file system says about one volume's move.
enum Where {
    /// Only the staged file exists.
    Staged,
    /// Only the target exists: the move happened, the record did not follow.
    Moved,
    /// Both exist; whether they hold the same bytes.
    Both(bool),
    Neither,
}

fn classify(src: &Path, dst: &Path) -> std::io::Result<Where> {
    let (s, d) = (src.is_file(), dst.exists());
    Ok(match (s, d) {
        (true, false) => Where::Staged,
        (false, true) => Where::Moved,
        (true, true) => Where::Both(mover::same_content(src, dst)?),
        (false, false) => Where::Neither,
    })
}

impl Engine {
    /// Runs the AI step of an item in the background. Safe to call from any
    /// thread (it uses the engine's own runtime handle, not the caller's).
    pub(crate) fn ai_kick(self: &Arc<Self>, id: i64) {
        let e = self.clone();
        self.rt.spawn(async move {
            let _ = e.ai_run(id, None).await;
        });
    }

    /// After a restart: unfinished moves are reconciled with the file system,
    /// then every unfinished AI step starts again.
    pub(crate) async fn ai_resume(self: &Arc<Self>) {
        let _ = self.db.reset_stale_ai();
        let e = self.clone();
        let _ = tokio::task::spawn_blocking(move || e.ai_reconcile()).await;
        self.ai_kick_pending();
    }

    fn ai_kick_pending(self: &Arc<Self>) {
        if let Ok(items) = self.db.all_items() {
            for i in items {
                if i.ai_state == AiState::Pending && i.state == ItemState::Completed {
                    self.ai_kick(i.id);
                }
            }
        }
    }

    /// AI renaming was switched off: files waiting for it are released to
    /// their normal destination (failed ones stay for manual handling).
    pub(crate) fn ai_release_pending(self: &Arc<Self>) {
        if !self.settings().ai.enabled {
            self.ai_kick_pending();
        }
    }

    /// Makes the records agree with the file system after an interrupted
    /// move: temporary copies are removed, and a volume that is at its target
    /// but still recorded in the AI folder is recorded where it is.
    fn ai_reconcile(&self) {
        for t in self.db.ai_tmp_all().unwrap_or_default() {
            let _ = std::fs::remove_file(&t);
            let _ = self.db.ai_tmp_remove(&t);
        }
        let pkgs = self.package_dests();
        for i in self.db.all_items().unwrap_or_default() {
            if i.ai_target.is_empty()
                || i.state != ItemState::Completed
                || !matches!(
                    i.ai_state,
                    AiState::Pending | AiState::Processing | AiState::Failed
                )
            {
                continue;
            }
            let dst = PathBuf::from(&i.ai_target);
            let _ = std::fs::remove_file(mover::tmp_path(&dst));
            let src = path_of(
                &i,
                pkgs.get(&i.package_id).map(String::as_str).unwrap_or(""),
            );
            if dst.is_file() && !src.exists() {
                let state = i
                    .ai_info
                    .as_deref()
                    .and_then(Decision::from_db)
                    .map(|d| d.final_state())
                    .unwrap_or(AiState::None);
                let _ = self.db.ai_finish_member(
                    i.id,
                    &file_name_of(&dst),
                    &dst.parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    &dst.to_string_lossy(),
                    state,
                );
            }
        }
        self.changed();
    }

    fn package_dests(&self) -> std::collections::HashMap<i64, String> {
        self.db
            .list_packages()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id, p.dest_dir))
            .collect()
    }

    pub(crate) fn ai_retry(self: &Arc<Self>, ids: &[i64]) -> Result<(), String> {
        let mut any = false;
        for &id in ids {
            let Ok(Some(i)) = self.db.get_item(id) else {
                continue;
            };
            if i.state == ItemState::Completed && i.ai_state == AiState::Failed {
                self.db
                    .set_ai(id, AiState::Pending, None)
                    .map_err(|e| e.to_string())?;
                any = true;
            }
        }
        self.changed();
        if any {
            for &id in ids {
                if matches!(self.db.get_item(id), Ok(Some(i)) if i.ai_state == AiState::Pending) {
                    self.ai_kick(id);
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn ai_resolve(
        self: &Arc<Self>,
        id: i64,
        info: BookInfo,
    ) -> Result<(), String> {
        let item = self
            .db
            .get_item(id)
            .map_err(|e| e.to_string())?
            .ok_or("This item no longer exists")?;
        if item.state != ItemState::Completed
            || !matches!(item.ai_state, AiState::Failed | AiState::Pending)
        {
            return Err(not_waiting());
        }
        if info.title.trim().is_empty() {
            return Err("Please enter a title".into());
        }
        match self.ai_run(id, Some(info)).await? {
            Run::Done => Ok(()),
            Run::Skipped => Err(
                "This file is being processed right now, or waits for the other parts of its archive"
                    .into(),
            ),
        }
    }

    /// The key to send for the configured provider. A key saved for one
    /// service address is never sent to another.
    fn ai_key(&self, s: &AiSettings) -> Result<Option<String>, String> {
        let key = self.ai.keys.get(s.provider);
        if s.provider != AiProvider::OpenaiCompatible || key.is_none() {
            return Ok(key);
        }
        let host = providers::openai_host(&self.ai.endpoints, s);
        let bound = self
            .db
            .kv_get(KEY_HOST_KV)
            .ok()
            .flatten()
            .filter(|b| !b.is_empty());
        key_allowed(&host, bound.as_deref())?;
        Ok(key)
    }

    /// Remembers which service address a key was saved for.
    pub(crate) fn ai_bind_key(&self, provider: AiProvider, saved: bool) {
        if provider != AiProvider::OpenaiCompatible {
            return;
        }
        if saved {
            let host = providers::openai_host(&self.ai.endpoints, &self.settings().ai);
            let _ = self.db.kv_set(KEY_HOST_KV, &host);
        } else {
            let _ = self.db.kv_set(KEY_HOST_KV, "");
        }
    }

    /// Error text with every saved key and anything shaped like one removed.
    fn ai_redact(&self, msg: &str) -> String {
        let keys: Vec<String> = [AiProvider::Anthropic, AiProvider::OpenaiCompatible]
            .iter()
            .filter_map(|p| self.ai.keys.get(*p))
            .collect();
        providers::redact(msg, &keys)
    }

    pub(crate) async fn ai_test(&self) -> Result<(), String> {
        let s = self.settings();
        let key = self.ai_key(&s.ai)?;
        providers::test_request(&self.ai.http, &self.ai.endpoints, &s.ai, key.as_deref())
            .await
            .map_err(|e| self.ai_redact(&e))
    }

    fn fault_at(&self, point: &str) -> bool {
        self.ai.fault.as_ref().is_some_and(|f| f.crash_at(point))
    }

    async fn ai_run(self: &Arc<Self>, id: i64, manual: Option<BookInfo>) -> Result<Run, String> {
        let settings = self.settings();
        let Some(item) = self.db.get_item(id).map_err(|e| e.to_string())? else {
            return Ok(Run::Skipped);
        };
        if item.state != ItemState::Completed
            || !matches!(
                item.ai_state,
                AiState::Pending | AiState::Processing | AiState::Failed
            )
        {
            return Ok(Run::Skipped);
        }
        // With the AI off only files that were still waiting are released.
        let release = !settings.ai.enabled;
        if manual.is_none() && release && item.ai_state != AiState::Pending {
            return Ok(Run::Skipped);
        }
        let dests = self.package_dests();
        let path = |i: &ItemRow| {
            path_of(
                i,
                dests.get(&i.package_id).map(String::as_str).unwrap_or(""),
            )
        };
        let staged: Vec<ItemRow> = self
            .db
            .all_items()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|i| {
                matches!(
                    i.ai_state,
                    AiState::Pending | AiState::Processing | AiState::Failed
                )
            })
            .collect();
        // The book: a job that was planned before, or the archive set the
        // staged files of every package form.
        let mut set: Option<ArchiveSet> = None;
        let members: Vec<ItemRow> = if item.ai_job != 0 {
            let mut m: Vec<ItemRow> = staged
                .iter()
                .filter(|i| i.ai_job == item.ai_job && !i.ai_target.is_empty())
                .cloned()
                .collect();
            m.sort_by(|a, b| a.ai_target.cmp(&b.ai_target));
            m
        } else {
            // With the AI off nothing waits for other parts: whatever is
            // here goes on its way, the rest follows its own plan.
            let fresh: Vec<&ItemRow> = staged
                .iter()
                .filter(|i| i.ai_job == 0 && (!release || i.state == ItemState::Completed))
                .collect();
            let paths: Vec<PathBuf> = fresh.iter().map(|i| path(i)).collect();
            let mine = path(&item);
            let ex = self.extractor.clone();
            let sets = tokio::task::spawn_blocking(move || ex.find_sets(&paths))
                .await
                .map_err(|e| format!("Internal error: {e}"))?;
            match sets.into_iter().find(|s| s.volumes.contains(&mine)) {
                Some(s) => {
                    let mut m: Vec<ItemRow> = s
                        .volumes
                        .iter()
                        .filter_map(|v| fresh.iter().find(|i| &path(i) == v).map(|i| (*i).clone()))
                        .collect();
                    if !m.iter().any(|i| i.id == id) {
                        m.push(item.clone());
                    }
                    set = Some(s);
                    m
                }
                None => {
                    // A later volume without its first one is waiting for it,
                    // never "not an archive".
                    if manual.is_none() && !release && is_later_volume(&file_name_of(&mine)) {
                        let _ = self.db.set_ai(
                            id,
                            AiState::Pending,
                            Some("Waiting for the first part of this split archive"),
                        );
                        self.changed();
                        return Ok(Run::Skipped);
                    }
                    vec![item.clone()]
                }
            }
        };
        if members.is_empty() {
            return Ok(Run::Skipped);
        }
        // A split book is processed once all its parts are here.
        if members.iter().any(|i| i.state != ItemState::Completed) {
            return Ok(Run::Skipped);
        }
        let ids: Vec<i64> = members.iter().map(|i| i.id).collect();
        {
            let mut a = self.ai.active.lock().unwrap();
            if ids.iter().any(|i| a.contains(i)) {
                return Ok(Run::Skipped);
            }
            a.extend(ids.iter().copied());
        }
        let _guard = ActiveGuard(&self.ai.active, ids.clone());
        let _permit = self.ai.sem.acquire().await.map_err(|e| e.to_string())?;
        // The state may have changed while waiting for a free slot.
        if ids.iter().any(|i| {
            !matches!(
                self.db.get_item(*i),
                Ok(Some(r)) if matches!(r.ai_state, AiState::Pending | AiState::Processing | AiState::Failed)
            )
        }) {
            return Ok(Run::Skipped);
        }
        for i in &ids {
            let _ = self.db.ai_begin(*i);
        }
        self.changed();
        // Fresh rows: the plan may have been written while waiting.
        let members: Vec<ItemRow> = ids
            .iter()
            .filter_map(|i| self.db.get_item(*i).ok().flatten())
            .collect();
        match self
            .ai_process(&settings, &members, set, manual, release)
            .await
        {
            Ok(()) => {
                self.changed();
                Ok(Run::Done)
            }
            Err(Fail::Crash) => Ok(Run::Skipped),
            Err(Fail::Msg(msg)) => {
                let msg = self.ai_redact(&msg);
                let _ = self.db.ai_fail_unfinished(&ids, &msg);
                self.changed();
                if matches!(self.db.get_item(id), Ok(Some(_))) {
                    Err(msg)
                } else {
                    Ok(Run::Skipped)
                }
            }
        }
    }

    async fn ai_process(
        self: &Arc<Self>,
        settings: &Settings,
        members: &[ItemRow],
        set: Option<ArchiveSet>,
        manual: Option<BookInfo>,
        release: bool,
    ) -> Result<(), Fail> {
        let ids: Vec<i64> = members.iter().map(|m| m.id).collect();
        let planned = members.iter().any(|m| !m.ai_target.is_empty());
        let job = members[0].ai_job;
        // 1. the decision: the user's, the one made before, or a new one
        let stored = members
            .iter()
            .find_map(|m| m.ai_info.as_deref())
            .and_then(Decision::from_db);
        let decision = match (manual, stored) {
            (Some(info), _) => {
                if job != 0 {
                    let started = self
                        .db
                        .all_items()
                        .map_err(|e| e.to_string())?
                        .iter()
                        .any(|i| i.ai_job == job && i.ai_target.is_empty());
                    if started {
                        return Err(Fail::Msg(
                            "Part of this archive was already moved under its new name. Use Retry to move the rest."
                                .into(),
                        ));
                    }
                }
                if planned {
                    self.db.ai_clear_plan(&ids).map_err(|e| e.to_string())?;
                }
                Decision::Book(info)
            }
            (None, Some(d)) => d,
            (None, None) => {
                if release {
                    Decision::Plain
                } else {
                    match &set {
                        // Not an archive: not held back.
                        None => Decision::Plain,
                        Some(set) => {
                            let pkgs: Vec<crate::db::PackageRow> = members
                                .iter()
                                .filter_map(|m| self.db.get_package(m.package_id).ok().flatten())
                                .collect();
                            match self.ai_read(settings, &pkgs, set).await? {
                                Some(info) => Decision::Book(info),
                                None => Decision::Plain,
                            }
                        }
                    }
                }
            }
        };
        // The answer is kept before anything moves: a retry never asks again.
        let json = decision.to_db();
        if members
            .iter()
            .any(|m| m.ai_info.as_deref() != Some(json.as_str()))
        {
            self.db
                .ai_set_info(&ids, &json)
                .map_err(|e| e.to_string())?;
        }
        if self.fault_at("decided") {
            return Err(Fail::Crash);
        }
        // 2. the name: chosen once, with its collision counter, and kept
        let members: Vec<ItemRow> = ids
            .iter()
            .filter_map(|i| self.db.get_item(*i).ok().flatten())
            .collect();
        let members = if members.iter().all(|m| m.ai_target.is_empty()) {
            self.ai_plan(settings, &members, &decision)?;
            ids.iter()
                .filter_map(|i| self.db.get_item(*i).ok().flatten())
                .collect()
        } else {
            members
        };
        if self.fault_at("planned") {
            return Err(Fail::Crash);
        }
        // 3. the moves
        let mut released: Vec<(i64, PathBuf)> = vec![];
        for m in members.iter().filter(|m| !m.ai_target.is_empty()) {
            let dst = PathBuf::from(&m.ai_target);
            self.ai_move_one(m, &dst, decision.final_state()).await?;
            if decision.final_state() == AiState::None {
                released.push((m.package_id, dst));
            }
        }
        // Files that left the AI step as ordinary files are extracted like
        // any others.
        let mut by_pkg: std::collections::BTreeMap<i64, Vec<PathBuf>> = Default::default();
        for (pid, p) in released {
            by_pkg.entry(pid).or_default().push(p);
        }
        for (pid, files) in by_pkg {
            self.auto_extract_released(pid, files);
        }
        Ok(())
    }

    /// Reads the cover and asks the model. `Ok(None)`: not an archive of images.
    async fn ai_read(
        self: &Arc<Self>,
        settings: &Settings,
        pkgs: &[crate::db::PackageRow],
        set: &ArchiveSet,
    ) -> Result<Option<BookInfo>, Fail> {
        let mut passwords: Vec<String> = vec![];
        for p in pkgs
            .iter()
            .filter_map(|p| p.password.as_ref())
            .chain(settings.extract_passwords.iter())
        {
            if !p.is_empty() && !passwords.contains(p) {
                passwords.push(p.clone());
            }
        }
        let ex = self.extractor.clone();
        let set2 = set.clone();
        let cover =
            tokio::task::spawn_blocking(move || ex.read_cover(&set2, &passwords, MAX_COVER_BYTES))
                .await
                .map_err(|e| format!("Internal error: {e}"))?;
        let cover = match cover {
            Ok(Some(c)) => c,
            Ok(None) => return Ok(None),
            Err(crate::extract::ExtractError::WrongPassword) => {
                return Err(Fail::Msg("The archive is password protected and none of the saved passwords fits. Add the password in Settings, then retry.".into()))
            }
            Err(e) => return Err(Fail::Msg(format!("Cannot read the cover: {e}"))),
        };
        let (mime, data) = tokio::task::spawn_blocking(move || image::prepare_cover(&cover.bytes))
            .await
            .map_err(|e| format!("Internal error: {e}"))??;
        let key = self.ai_key(&settings.ai)?;
        let info = providers::read_cover_info(
            &self.ai.http,
            &self.ai.endpoints,
            &settings.ai,
            key.as_deref(),
            &mime,
            &data,
        )
        .await?;
        if info.title.trim().is_empty() {
            return Err(Fail::Msg(
                "The AI could not read a title from the cover. Enter the details by hand.".into(),
            ));
        }
        if info.confidence < MIN_CONFIDENCE {
            return Err(Fail::Msg(format!(
                "The AI was not sure enough about this cover (it read \"{}\", confidence {:.2}). Check the details and enter them by hand.",
                info.title.trim(),
                info.confidence
            )));
        }
        Ok(Some(info))
    }

    /// Chooses the final name of every volume of the book (one collision
    /// counter for the whole set) and records it, all before anything moves.
    fn ai_plan(
        &self,
        settings: &Settings,
        members: &[ItemRow],
        decision: &Decision,
    ) -> Result<(), Fail> {
        let dests = self.package_dests();
        let cur: Vec<PathBuf> = members
            .iter()
            .map(|i| {
                path_of(
                    i,
                    dests.get(&i.package_id).map(String::as_str).unwrap_or(""),
                )
            })
            .collect();
        for p in &cur {
            if !p.is_file() {
                return Err(Fail::Msg(format!(
                    "The file {} is missing from the AI folder",
                    file_name_of(p)
                )));
            }
        }
        let pkg = self
            .db
            .get_package(members[0].package_id)
            .map_err(|e| e.to_string())?
            .ok_or("This package no longer exists")?;
        let split: Vec<(String, String)> =
            cur.iter().map(|p| split_name(&file_name_of(p))).collect();
        let leader = &members[0];
        let (new_base, title, volume, author, publisher) = match decision {
            Decision::Book(i) => (
                rename_base(&settings.ai, i),
                i.title.trim().to_string(),
                normalize_volume(&i.volume),
                i.author.trim().to_string(),
                i.publisher.trim().to_string(),
            ),
            Decision::Plain => {
                let (b, _) = &split[0];
                let k = title_key(b);
                (
                    b.clone(),
                    k.as_ref().map(|k| k.title.clone()).unwrap_or_default(),
                    k.map(|k| k.volume).unwrap_or_default(),
                    String::new(),
                    String::new(),
                )
            }
        };
        let leader_name = format!("{new_base}{}", split[0].1);
        let ext = extension_of(&leader_name);
        let ctx = RuleCtx {
            file_name: &leader_name,
            work_title: &title,
            volume: &volume,
            package_name: &pkg.name,
            extension: &ext,
            source_url: leader.source_url.as_deref().unwrap_or(""),
            author: Some(author.as_str()).filter(|a| !a.is_empty()),
            publisher: Some(publisher.as_str()).filter(|a| !a.is_empty()),
        };
        let dir = resolve_dest(settings, &ctx, Path::new(&pkg.dest_dir));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Cannot create the folder {}: {e}", dir.display()))?;
        // One counter for the whole set: " (1)" before every part suffix.
        let cand = |n: u32, suffix: &str| {
            if n == 0 {
                dir.join(format!("{new_base}{suffix}"))
            } else {
                dir.join(format!("{new_base} ({n}){suffix}"))
            }
        };
        let _g = self.path_lock.lock().unwrap();
        let n = (0..10_000u32)
            .find(|n| {
                split.iter().all(|(_, suf)| {
                    let p = cand(*n, suf);
                    !p.exists()
                        && !mover::tmp_path(&p).exists()
                        && !self
                            .db
                            .final_path_in_use(&p.to_string_lossy(), -1)
                            .unwrap_or(false)
                })
            })
            .ok_or("No free file name was found in the destination folder")?;
        let targets: Vec<(i64, String)> = members
            .iter()
            .zip(&split)
            .map(|(m, (_, suf))| (m.id, cand(n, suf).to_string_lossy().into_owned()))
            .collect();
        self.db
            .ai_set_plan(members[0].id, &targets)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Moves one volume to its planned place and records it there. Safe to
    /// run again after any interruption: it looks at what is on disk first.
    async fn ai_move_one(&self, m: &ItemRow, dst: &Path, final_state: AiState) -> Result<(), Fail> {
        if self.fault_at("move_start") {
            return Err(Fail::Crash);
        }
        let dests = self.package_dests();
        let src = path_of(
            m,
            dests.get(&m.package_id).map(String::as_str).unwrap_or(""),
        );
        let (s2, d2) = (src.clone(), dst.to_path_buf());
        let state = tokio::task::spawn_blocking(move || classify(&s2, &d2))
            .await
            .map_err(|e| format!("Internal error: {e}"))?
            .map_err(|e| format!("Cannot look at {}: {e}", file_name_of(dst)))?;
        match state {
            Where::Moved => {}
            Where::Neither => {
                return Err(Fail::Msg(format!(
                    "The file {} is missing from the AI folder",
                    file_name_of(&src)
                )))
            }
            Where::Both(false) => {
                return Err(Fail::Msg(format!(
                    "A file named {} already exists; nothing was replaced",
                    file_name_of(dst)
                )))
            }
            Where::Both(true) => {
                std::fs::remove_file(&src).map_err(|e| {
                    format!(
                        "Cannot remove {} from the AI folder: {e}",
                        file_name_of(&src)
                    )
                })?;
            }
            Where::Staged => {
                let tmp = mover::tmp_path(dst).to_string_lossy().into_owned();
                let _ = self.db.ai_tmp_add(&tmp);
                let (s2, d2) = (src.clone(), dst.to_path_buf());
                let force_copy = self.ai.force_copy;
                let fault = self.ai.fault.clone();
                let res = tokio::task::spawn_blocking(move || {
                    mover::move_with(&s2, &d2, force_copy, fault.as_ref())
                })
                .await
                .map_err(|e| format!("Internal error: {e}"))?;
                if let Err(e) = res {
                    if mover::is_crash(&e) {
                        return Err(Fail::Crash);
                    }
                    let _ = self.db.ai_tmp_remove(&tmp);
                    return Err(Fail::Msg(
                        if e.kind() == std::io::ErrorKind::AlreadyExists {
                            format!(
                                "A file named {} already exists; nothing was replaced",
                                file_name_of(dst)
                            )
                        } else {
                            format!(
                                "Cannot move the file to {}: {e}",
                                dst.parent().unwrap_or(dst).display()
                            )
                        },
                    ));
                }
                let _ = self.db.ai_tmp_remove(&tmp);
            }
        }
        if self.fault_at("db") {
            return Err(Fail::Crash);
        }
        self.db
            .ai_finish_member(
                m.id,
                &file_name_of(dst),
                &dst.parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                &dst.to_string_lossy(),
                final_state,
            )
            .map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }
}

/// May the OpenAI-compatible key be sent to `host`, given the host it was
/// saved for? Always to this computer; otherwise only to the saved address.
fn key_allowed(host: &str, bound: Option<&str>) -> Result<(), String> {
    if crate::util::is_loopback_host(host) || bound == Some(host) {
        return Ok(());
    }
    Err(match bound {
        Some(b) => format!(
            "The saved API key belongs to {b}, but the AI service address is now {host}. The key is not sent there. Please save the API key again in Settings."
        ),
        None => format!(
            "The saved API key is not tied to the AI service address {host}. The key is not sent. Please save the API key again in Settings."
        ),
    })
}

/// Where the key's service address is remembered.
const KEY_HOST_KV: &str = "ai_key_host_openai";

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> AiSettings {
        Settings::with_defaults("/dl".into()).ai
    }
    fn book(title: &str, vol: &str) -> BookInfo {
        BookInfo {
            title: title.into(),
            volume: vol.into(),
            author: "A".into(),
            publisher: "P".into(),
            confidence: 0.9,
        }
    }

    #[test]
    fn names_from_templates() {
        assert_eq!(
            rename_base(&s(), &book("Sample Saga", "3")),
            "Sample Saga 第03巻"
        );
        assert_eq!(
            rename_base(&s(), &book("Sample Saga", "第１２巻")),
            "Sample Saga 第12巻"
        );
        assert_eq!(rename_base(&s(), &book("Sample Saga", "")), "Sample Saga");
        assert_eq!(
            rename_base(&s(), &book("Sample Saga", "1-10")),
            "Sample Saga 第01-10巻"
        );
        let mut t = s();
        t.rename_template = "[{author}] {title} v{volume} ({publisher})".into();
        assert_eq!(rename_base(&t, &book("X", "3")), "[A] X v3 (P)");
        // path separators and traversal cannot survive
        assert_eq!(
            rename_base(&s(), &book("../../etc/passwd", "")),
            ".._.._etc_passwd"
        );
        assert_eq!(rename_base(&s(), &book("..", "")), "_");
        assert!(!rename_base(&s(), &book("a\\b/c", "")).contains(['/', '\\']));
    }

    #[test]
    fn a_key_goes_only_where_it_was_saved_for() {
        assert!(key_allowed("api.example.com", Some("api.example.com")).is_ok());
        assert!(key_allowed("localhost", None).is_ok());
        assert!(key_allowed("127.0.0.1", Some("api.example.com")).is_ok());
        let e = key_allowed("evil.example.net", Some("api.example.com")).unwrap_err();
        assert!(e.contains("api.example.com") && e.contains("save the API key again"));
        assert!(key_allowed("evil.example.net", None).is_err());
        assert!(key_allowed("192.168.1.9", Some("192.168.1.8")).is_err());
    }

    #[test]
    fn later_volumes_are_recognised() {
        for n in [
            "a.part2.rar",
            "a.part02.rar",
            "a.r00",
            "a.R12",
            "a.7z.002",
            "a.zip.003",
        ] {
            assert!(is_later_volume(n), "{n}");
        }
        for n in [
            "a.part1.rar",
            "a.part001.rar",
            "a.rar",
            "a.zip",
            "a.7z.001",
            "a.cbz",
        ] {
            assert!(!is_later_volume(n), "{n}");
        }
    }

    #[test]
    fn template_check() {
        assert!(check_template("{title} 第{volume2}巻").is_ok());
        assert!(check_template("{title} {genre}")
            .unwrap_err()
            .contains("{genre}"));
        assert!(check_template("{title").is_err());
    }
}
