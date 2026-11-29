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

impl Engine {
    pub(crate) fn ai_kick(self: &Arc<Self>, id: i64) {
        let e = self.clone();
        tokio::spawn(async move {
            let _ = e.ai_run(id, None).await;
        });
    }

    /// After a restart: an unfinished AI step starts again.
    pub(crate) fn ai_resume(self: &Arc<Self>) {
        let _ = self.db.reset_stale_ai();
        if let Ok(items) = self.db.all_items() {
            for i in items {
                if i.ai_state == AiState::Pending && i.state == ItemState::Completed {
                    self.ai_kick(i.id);
                }
            }
        }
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

    pub(crate) async fn ai_test(&self) -> Result<(), String> {
        let s = self.settings();
        let key = self.ai.keys.get(s.ai.provider);
        providers::test_request(&self.ai.http, &self.ai.endpoints, &s.ai, key.as_deref()).await
    }

    async fn ai_run(self: &Arc<Self>, id: i64, manual: Option<BookInfo>) -> Result<Run, String> {
        let settings = self.settings();
        if manual.is_none() && !settings.ai.enabled {
            return Ok(Run::Skipped);
        }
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
        let Some(pkg) = self
            .db
            .get_package(item.package_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(Run::Skipped);
        };
        // The book: all staged files of the package that belong to my archive set.
        let staged: Vec<ItemRow> = self
            .db
            .items_of_package(pkg.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|i| {
                matches!(
                    i.ai_state,
                    AiState::Pending | AiState::Processing | AiState::Failed
                )
            })
            .collect();
        let paths: Vec<PathBuf> = staged.iter().map(|i| path_of(i, &pkg.dest_dir)).collect();
        let mine = path_of(&item, &pkg.dest_dir);
        let ex = self.extractor.clone();
        let sets = {
            let paths = paths.clone();
            tokio::task::spawn_blocking(move || ex.find_sets(&paths))
                .await
                .map_err(|e| format!("Internal error: {e}"))?
        };
        let my_set: Option<ArchiveSet> = sets.into_iter().find(|s| s.volumes.contains(&mine));
        let members: Vec<ItemRow> = match &my_set {
            Some(set) => {
                let mut m: Vec<ItemRow> = set
                    .volumes
                    .iter()
                    .filter_map(|v| {
                        staged
                            .iter()
                            .find(|i| &path_of(i, &pkg.dest_dir) == v)
                            .cloned()
                    })
                    .collect();
                if !m.iter().any(|i| i.id == id) {
                    m.push(item.clone());
                }
                m
            }
            None => vec![item.clone()],
        };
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
            let _ = self.db.set_ai(*i, AiState::Processing, None);
        }
        self.changed();
        match self
            .ai_process(&settings, &pkg, &members, my_set, manual)
            .await
        {
            Ok(()) => {
                self.changed();
                Ok(Run::Done)
            }
            Err(msg) => {
                for i in &ids {
                    let _ = self.db.set_ai(*i, AiState::Failed, Some(&msg));
                }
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
        pkg: &crate::db::PackageRow,
        members: &[ItemRow],
        set: Option<ArchiveSet>,
        manual: Option<BookInfo>,
    ) -> Result<(), String> {
        let info: Option<BookInfo> = match manual {
            Some(i) => Some(i),
            None => match set {
                // Not an archive: not held back.
                None => None,
                Some(set) => self.ai_read(settings, pkg, &set).await?,
            },
        };
        self.ai_place(settings, pkg, members, info.as_ref()).await
    }

    /// Reads the cover and asks the model. `Ok(None)`: not an archive of images.
    async fn ai_read(
        self: &Arc<Self>,
        settings: &Settings,
        pkg: &crate::db::PackageRow,
        set: &ArchiveSet,
    ) -> Result<Option<BookInfo>, String> {
        let mut passwords: Vec<String> = vec![];
        for p in pkg.password.iter().chain(settings.extract_passwords.iter()) {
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
                return Err("The archive is password protected and none of the saved passwords fits. Add the password in Settings, then retry.".into())
            }
            Err(e) => return Err(format!("Cannot read the cover: {e}")),
        };
        let (mime, data) = tokio::task::spawn_blocking(move || image::prepare_cover(&cover.bytes))
            .await
            .map_err(|e| format!("Internal error: {e}"))??;
        let key = self.ai.keys.get(settings.ai.provider);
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
            return Err(
                "The AI could not read a title from the cover. Enter the details by hand.".into(),
            );
        }
        if info.confidence < MIN_CONFIDENCE {
            return Err(format!(
                "The AI was not sure enough about this cover (it read \"{}\", confidence {:.2}). Check the details and enter them by hand.",
                info.title.trim(),
                info.confidence
            ));
        }
        Ok(Some(info))
    }

    /// Renames (with `info`) or just moves (without) every volume of the
    /// book, never replacing a file.
    async fn ai_place(
        self: &Arc<Self>,
        settings: &Settings,
        pkg: &crate::db::PackageRow,
        members: &[ItemRow],
        info: Option<&BookInfo>,
    ) -> Result<(), String> {
        let cur: Vec<PathBuf> = members.iter().map(|i| path_of(i, &pkg.dest_dir)).collect();
        for p in &cur {
            if !p.is_file() {
                return Err(format!(
                    "The file {} is missing from the AI folder",
                    file_name_of(p)
                ));
            }
        }
        let split: Vec<(String, String)> =
            cur.iter().map(|p| split_name(&file_name_of(p))).collect();
        let leader = &members[0];
        let (new_base, title, volume, author, publisher, final_state) = match info {
            Some(i) => (
                rename_base(&settings.ai, i),
                i.title.trim().to_string(),
                normalize_volume(&i.volume),
                i.author.trim().to_string(),
                i.publisher.trim().to_string(),
                AiState::Done,
            ),
            None => {
                let (b, _) = &split[0];
                let k = title_key(b);
                (
                    b.clone(),
                    k.as_ref().map(|k| k.title.clone()).unwrap_or_default(),
                    k.map(|k| k.volume).unwrap_or_default(),
                    String::new(),
                    String::new(),
                    AiState::None,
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
        let n = {
            let _g = self.path_lock.lock().unwrap();
            (0..10_000u32)
                .find(|n| {
                    split.iter().all(|(_, suf)| {
                        let p = cand(*n, suf);
                        !p.exists()
                            && !self
                                .db
                                .final_path_in_use(&p.to_string_lossy(), -1)
                                .unwrap_or(false)
                    })
                })
                .ok_or("No free file name was found in the destination folder")?
        };
        let force_copy = self.ai.force_copy;
        for (idx, m) in members.iter().enumerate() {
            let target = cand(n, &split[idx].1);
            let (src, dst) = (cur[idx].clone(), target.clone());
            tokio::task::spawn_blocking(move || mover::move_no_replace(&src, &dst, force_copy))
                .await
                .map_err(|e| format!("Internal error: {e}"))?
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        format!(
                            "A file named {} already exists; nothing was replaced",
                            file_name_of(&target)
                        )
                    } else {
                        format!("Cannot move the file to {}: {e}", dir.display())
                    }
                })?;
            let _ = self.db.set_location(
                m.id,
                &file_name_of(&target),
                &dir.to_string_lossy(),
                &target.to_string_lossy(),
            );
            let _ = self.db.set_ai(m.id, final_state, None);
            self.changed();
        }
        Ok(())
    }
}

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
    fn template_check() {
        assert!(check_template("{title} 第{volume2}巻").is_ok());
        assert!(check_template("{title} {genre}")
            .unwrap_err()
            .contains("{genre}"));
        assert!(check_template("{title").is_err());
    }
}
