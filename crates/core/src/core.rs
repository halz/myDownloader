//! The facade the Tauri shell talks to.

use crate::ai::{AiEndpoints, AiHub, KeyStore, MemoryKeyStore};
use crate::api::*;
use crate::db::{Db, NewItem};
use crate::engine::Engine;
pub use crate::engine::Tuning;
use crate::extract::{Extractor, RealExtractor};
use crate::links::{extract_links, ParsedLink};
use crate::pages::{fetch_page_as, page_urls, PageClient, PageOutcome};
use crate::session::{CredentialStore, Session};
use crate::titlekey::{
    contains_key_with, duplicate_signature, insert_key, title_key, DupIndex, DupSig, KeyId,
};
use crate::types::*;
use crate::util::now_secs;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Everything needed to open a [`Core`].
pub struct CoreConfig {
    /// Holds `mydownloader.sqlite3`.
    pub data_dir: PathBuf,
    /// Holds `api.log` (when `settings.apiLog` is on).
    pub log_dir: PathBuf,
    pub credentials: Arc<dyn CredentialStore>,
    /// `None` = the real Rapidgator API. Tests point this at a mock server.
    pub api_base: Option<String>,
    /// Initial `settings.defaultDestDir` (only used until settings are saved).
    pub default_dest_dir: PathBuf,
    /// `None` = the real extractor crate.
    pub extractor: Option<Arc<dyn Extractor>>,
    pub tuning: Tuning,
    /// API keys for the AI providers (the shell uses the OS keychain).
    pub ai_keys: Arc<dyn KeyStore>,
    /// Endpoint overrides for tests and debug builds.
    pub ai_endpoints: AiEndpoints,
    /// Test and debug switch: pages read for a remote controller or the
    /// browser extension may be on loopback (the local mock page server).
    /// Only debug builds of the shell set it; it is false everywhere else.
    pub pages_allow_loopback: bool,
}

impl CoreConfig {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        log_dir: impl Into<PathBuf>,
        credentials: Arc<dyn CredentialStore>,
        default_dest_dir: impl Into<PathBuf>,
    ) -> CoreConfig {
        CoreConfig {
            data_dir: data_dir.into(),
            log_dir: log_dir.into(),
            credentials,
            api_base: None,
            default_dest_dir: default_dest_dir.into(),
            extractor: None,
            tuning: Tuning::default(),
            ai_keys: Arc::new(MemoryKeyStore::new()),
            ai_endpoints: AiEndpoints::default(),
            pages_allow_loopback: false,
        }
    }
}

struct Guard(CancellationToken);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) struct Inner {
    /// One `add_links_text` at a time between looking at the list and adding
    /// to it, so that two calls with the same link add it once.
    pub(crate) links_lock: tokio::sync::Mutex<()>,
    pub(crate) engine: Arc<Engine>,
    pub(crate) session: Arc<Session>,
    pub(crate) db: Arc<Db>,
    api_log: ApiLog,
    log_dir: PathBuf,
    pub(crate) pages: PageClient,
    /// One watch check at a time.
    pub(crate) watch_lock: tokio::sync::Mutex<()>,
    _guard: Guard,
}

/// Cloneable handle. Dropping the last clone stops background work (without
/// losing resumable progress); [`Core::shutdown`] does so gracefully.
#[derive(Clone)]
pub struct Core {
    pub(crate) inner: Arc<Inner>,
}

type R<T> = std::result::Result<T, String>;

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// A download folder must be an absolute path: a relative one would be
/// resolved against the process's working directory, which is arbitrary for
/// a desktop app. A leading `~` is expanded to the home directory.
fn expand_dest(dest: &str, home: Option<&Path>) -> R<String> {
    let d = dest.trim();
    if d.is_empty() {
        return Err("Please choose a download folder".into());
    }
    let expanded: PathBuf = match d {
        "~" => home.map(Path::to_path_buf),
        _ => d
            .strip_prefix("~/")
            .or_else(|| d.strip_prefix("~\\"))
            .map(|rest| home.map(|h| h.join(rest.trim_start_matches(['/', '\\']))))
            .unwrap_or_else(|| Some(PathBuf::from(d))),
    }
    .ok_or_else(|| {
        "Cannot expand \"~\": the home folder is unknown. Please type the full path.".to_string()
    })?;
    if !expanded.is_absolute() {
        return Err(format!(
            "The download folder must be a full path (for example {}), not \"{d}\".",
            if cfg!(windows) {
                "C:\\Downloads"
            } else {
                "/home/you/Downloads"
            }
        ));
    }
    Ok(clean_path(&expanded).to_string_lossy().into_owned())
}

/// Resolves `.` and `..` lexically (an absolute path stays absolute; `..`
/// at the root stays at the root). The download code refuses paths that
/// contain `..`, so they must be gone before a folder is stored.
fn clean_path(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn norm_dest(dest: &str) -> R<String> {
    expand_dest(dest, home_dir().as_deref())
}

pub(crate) fn file_url(id: &str) -> String {
    format!("https://rapidgator.net/file/{id}")
}

fn name_from_url(url: &str, id: &str) -> String {
    let t = url.split(['?', '#']).next().unwrap_or("");
    let after = t.split("/file/").nth(1).unwrap_or("");
    let mut parts = after.split('/');
    let _id = parts.next();
    match parts.next().map(|n| n.trim_end_matches(".html")) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => id.to_string(),
    }
}

fn items_from_links(links: Vec<NewLink>) -> Vec<NewItem> {
    let mut seen = HashSet::new();
    links
        .into_iter()
        .filter(|l| !l.file_id.is_empty() && seen.insert(l.file_id.clone()))
        .map(|l| NewItem {
            name: l
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| name_from_url(&l.url, &l.file_id)),
            url: if l.url.is_empty() {
                file_url(&l.file_id)
            } else {
                l.url
            },
            file_id: l.file_id,
            relative_dir: l.relative_dir,
            size: l.size.unwrap_or(0),
            hash: String::new(),
            source_url: l.source_url,
            dest_dir: String::new(),
            ai_state: AiState::None,
        })
        .collect()
}

fn join_rel(parent: &str, name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let name = if name.trim().is_empty() {
        "_".into()
    } else {
        name
    };
    if parent.is_empty() {
        name
    } else {
        format!("{parent}/{name}")
    }
}

const MAX_FOLDER_CALLS: u32 = 5000;
const MAX_FOLDER_DEPTH: u32 = 30;

/// Where an item is shown in the OS file manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealTarget {
    /// Select this file.
    File(PathBuf),
    /// Open this folder.
    Dir(PathBuf),
}

fn existing_dir(dir: &Path) -> R<PathBuf> {
    dir.ancestors()
        .find(|d| d.is_dir())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("The folder {} does not exist", dir.display()))
}

/// What was read from disk for "do I already have this": the keys below
/// each destination folder and those of finished downloads / staging.
#[derive(Default)]
pub(crate) struct ExistIndex {
    trees: std::collections::HashMap<PathBuf, HashSet<KeyId>>,
    extra: Option<HashSet<KeyId>>,
}

impl ExistIndex {
    async fn load_trees(&mut self, dirs: Vec<PathBuf>) {
        let todo: Vec<PathBuf> = dirs
            .into_iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|d| !self.trees.contains_key(d))
            .collect();
        if todo.is_empty() {
            return;
        }
        let got = tokio::task::spawn_blocking(move || {
            todo.into_iter()
                .map(|d| {
                    let k = crate::existing::collect_keys(&d);
                    (d, k)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        self.trees.extend(got);
    }
}

struct FolderFile {
    rel_dir: String,
    file: FileNode,
}

impl Core {
    pub async fn open(cfg: CoreConfig) -> R<Core> {
        std::fs::create_dir_all(&cfg.data_dir)
            .map_err(|e| format!("Cannot create data folder: {e}"))?;
        let db = Arc::new(Db::open(&cfg.data_dir.join("mydownloader.sqlite3"))?);
        let events = EventBus::new();
        let api_log = ApiLog::new(cfg.log_dir.clone());
        let base = cfg
            .api_base
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let api = Arc::new(ApiClient::new(
            &base,
            api_log.clone(),
            RetryPolicy {
                max_attempts: 3,
                backoff: cfg.tuning.api_backoff,
            },
        ));
        let session = Arc::new(Session::new(
            api,
            cfg.credentials.clone(),
            events.clone(),
            db.clone(),
        ));

        // Settings: stored values over defaults.
        let defaults = Settings::with_defaults(cfg.default_dest_dir.to_string_lossy().into_owned());
        let settings = load_settings(&db, &defaults);
        api_log.set_enabled(settings.api_log);
        if let Ok(Some(j)) = db.kv_get("account") {
            if let Ok(u) = serde_json::from_str::<UserInfo>(&j) {
                session.restore_cached_user(u);
            }
        }
        db.requeue_interrupted()?;
        db.reset_stale_extractions()?;

        let mut hb = reqwest::Client::builder()
            .user_agent(concat!("myDownloader/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::limited(5));
        if is_loopback_url(&base) {
            hb = hb.no_proxy();
        }
        let http = hb
            .build()
            .map_err(|e| format!("Cannot create HTTP client: {e}"))?;
        let extractor = cfg
            .extractor
            .clone()
            .unwrap_or_else(|| Arc::new(RealExtractor));
        let ai = AiHub::new(
            cfg.ai_keys.clone(),
            &cfg.ai_endpoints,
            cfg.tuning.ai_retry_base,
            cfg.tuning.ai_max_retry_wait,
            cfg.tuning.ai_force_copy,
            cfg.tuning.ai_fault.clone(),
        );
        let engine = Engine::new(
            db.clone(),
            session.clone(),
            events,
            http,
            settings,
            extractor,
            cfg.tuning.clone(),
            ai,
        );
        engine.start();
        engine.rename_reconcile();
        engine.ai_resume().await;
        let guard = Guard(engine.root.clone());
        let inner = Arc::new(Inner {
            engine,
            session,
            db,
            api_log,
            log_dir: cfg.log_dir,
            pages: PageClient::new(std::time::Duration::from_secs(20), cfg.pages_allow_loopback),
            watch_lock: tokio::sync::Mutex::new(()),
            links_lock: tokio::sync::Mutex::new(()),
            _guard: guard,
        });
        crate::watch::start(&inner, cfg.tuning.watch_tick);
        Ok(Core { inner })
    }

    /// Events as `{event, payload}` values; see [`CoreEvent`].
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<CoreEvent> {
        self.inner.engine.events.subscribe()
    }

    /// Lets the shell publish `clipboard:links` through the same stream.
    pub fn emit(&self, e: CoreEvent) {
        self.inner.engine.events.emit(e);
    }

    /// Test hook: a simulated crash (`Tuning::ai_fault` with an `engine:`
    /// point) has happened and nothing is written any more.
    #[doc(hidden)]
    pub fn debug_halted(&self) -> bool {
        self.inner.engine.debug_halted()
    }

    /// The remote-control tables of the database.
    pub fn remote_db(&self) -> crate::remote_db::RemoteDb {
        crate::remote_db::RemoteDb::new(self.inner.db.clone())
    }

    /// Directory holding the API log (for `open_log_dir`).
    pub fn log_dir(&self) -> &Path {
        &self.inner.log_dir
    }

    /// Stops all transfers, saving their offsets. Items resume on next open.
    pub async fn shutdown(&self) {
        self.inner.engine.shutdown().await;
    }

    fn eng(&self) -> &Arc<Engine> {
        &self.inner.engine
    }

    // ---------------------------------------------------------- account

    pub fn get_account(&self) -> AccountState {
        self.inner.session.account_state()
    }

    pub async fn refresh_account(&self) -> R<AccountState> {
        let st = self
            .inner
            .session
            .refresh_user()
            .await
            .map_err(|e| e.details)?;
        self.save_account_cache();
        Ok(st)
    }

    pub async fn login(
        &self,
        email: String,
        password: String,
        code: Option<String>,
        remember: bool,
    ) -> R<AccountState> {
        let st = self
            .inner
            .session
            .login(email.trim(), &password, code.as_deref(), remember)
            .await
            .map_err(|e| e.details)?;
        self.save_account_cache();
        Ok(st)
    }

    pub fn logout(&self) {
        self.inner.session.logout();
        let _ = self.inner.db.kv_set("account", "null");
    }

    fn save_account_cache(&self) {
        if let Some(u) = self.inner.session.cached_user() {
            if let Ok(j) = serde_json::to_string(&u) {
                let _ = self.inner.db.kv_set("account", &j);
            }
        }
    }

    // ------------------------------------------------------ link grabber

    /// `read_pages: false` reads nothing from the web: only the Rapidgator
    /// links written in `text` itself count and `pages` stays empty.
    pub async fn check_links(
        &self,
        text: &str,
        dest_dir: Option<&str>,
        read_pages: bool,
    ) -> R<LinkCheckResult> {
        self.check_links_for(text, dest_dir, read_pages, false)
            .await
    }

    /// `restricted`: the pages are read for a remote controller or the
    /// browser extension, so only public addresses are read.
    pub async fn check_links_for(
        &self,
        text: &str,
        dest_dir: Option<&str>,
        read_pages: bool,
        restricted: bool,
    ) -> R<LinkCheckResult> {
        #[allow(clippy::large_enum_variant)]
        enum Slot {
            Pending(usize),
            Done(CheckedLink),
        }
        struct Pend {
            id: String,
            url: String,
            hint: Option<String>,
            source: Option<String>,
        }
        // Pasted links first, then the links found on pages.
        let mut found: Vec<(ParsedLink, Option<String>)> =
            extract_links(text).into_iter().map(|l| (l, None)).collect();
        let mut pages: Vec<PageInfo> = vec![];
        let urls = if read_pages { page_urls(text) } else { vec![] };
        for (n, url) in urls.into_iter().enumerate() {
            if n >= crate::pages::MAX_PAGES_PER_CALL {
                pages.push(PageInfo {
                    url,
                    title: String::new(),
                    clean_title: String::new(),
                    link_count: 0,
                    error: Some(format!(
                        "Only the first {} pages are read at once",
                        crate::pages::MAX_PAGES_PER_CALL
                    )),
                });
                continue;
            }
            match fetch_page_as(&self.inner.pages, &url, None, restricted).await {
                Ok(PageOutcome::Page(p)) => {
                    pages.push(PageInfo {
                        url: url.clone(),
                        title: p.title.clone(),
                        clean_title: p.clean_title.clone(),
                        link_count: p.links.len() as u32,
                        error: None,
                    });
                    found.extend(p.links.into_iter().map(|l| (l, Some(url.clone()))));
                }
                Ok(PageOutcome::NotModified) => unreachable!("no validators were sent"),
                Err(e) => pages.push(PageInfo {
                    url,
                    title: String::new(),
                    clean_title: String::new(),
                    link_count: 0,
                    error: Some(e),
                }),
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut slots: Vec<Slot> = vec![];
        let mut pend: Vec<Pend> = vec![];
        for (l, source) in found {
            match l {
                ParsedLink::File { id, url, name } => {
                    if seen.insert(id.clone()) {
                        slots.push(Slot::Pending(pend.len()));
                        pend.push(Pend {
                            id,
                            url,
                            hint: name,
                            source,
                        });
                    }
                }
                ParsedLink::Folder { id, url } => match self.walk_folder(&id).await {
                    Ok(files) => {
                        for f in files {
                            if !seen.insert(f.file.file_id.clone()) {
                                continue;
                            }
                            slots.push(Slot::Done(CheckedLink {
                                url: if f.file.url.is_empty() {
                                    file_url(&f.file.file_id)
                                } else {
                                    f.file.url.clone()
                                },
                                file_id: f.file.file_id.clone(),
                                name: Some(f.file.name).filter(|n| !n.is_empty()),
                                size: Some(f.file.size),
                                status: LinkStatus::Online,
                                relative_dir: f.rel_dir,
                                error: None,
                                source_url: source.clone(),
                                title_key: None,
                                exists_locally: false,
                                duplicate_of: None,
                            }));
                        }
                    }
                    Err(e) if e.is_session_error() => return Err(e.details),
                    Err(e) => slots.push(Slot::Done(CheckedLink {
                        url,
                        file_id: String::new(),
                        name: None,
                        size: None,
                        status: LinkStatus::Unknown,
                        relative_dir: String::new(),
                        error: Some(e.details),
                        source_url: source,
                        title_key: None,
                        exists_locally: false,
                        duplicate_of: None,
                    })),
                },
            }
        }
        let mut results: Vec<Option<CheckedLink>> = vec![None; pend.len()];
        // After a retryable failure (outage, 5xx) the remaining batches are
        // not tried: each would cost three more requests for nothing.
        let mut retryable_failure: Option<ApiError> = None;
        for (b, chunk) in pend.chunks(25).enumerate() {
            let res = match &retryable_failure {
                Some(e) => Err(e.clone()),
                None => {
                    let urls: Vec<String> = chunk.iter().map(|p| p.url.clone()).collect();
                    let r = self.inner.session.check_link(&urls).await;
                    if let Err(e) = &r {
                        if e.retryable() {
                            retryable_failure = Some(e.clone());
                        }
                    }
                    r
                }
            };
            for (i, p) in chunk.iter().enumerate() {
                let mut link = CheckedLink {
                    url: p.url.clone(),
                    file_id: p.id.clone(),
                    name: p.hint.clone(),
                    size: None,
                    status: LinkStatus::Unknown,
                    relative_dir: String::new(),
                    error: None,
                    source_url: p.source.clone(),
                    title_key: None,
                    exists_locally: false,
                    duplicate_of: None,
                };
                match &res {
                    Err(e) if e.is_session_error() => return Err(e.details.clone()),
                    Err(e) => link.error = Some(e.details.clone()),
                    Ok(entries) => {
                        let hit = entries
                            .iter()
                            .find(|e| e.url == p.url || e.url.contains(&p.id))
                            .or_else(|| (entries.len() == chunk.len()).then(|| &entries[i]));
                        match hit {
                            None => link.error = Some("No result returned for this link".into()),
                            Some(e) => {
                                link.status = match e.status.trim().to_ascii_uppercase().as_str() {
                                    "ACCESS" => LinkStatus::Online,
                                    "NO ACCESS" => LinkStatus::Offline,
                                    _ => LinkStatus::Unknown,
                                };
                                if let Some(n) = &e.filename {
                                    link.name = Some(n.clone());
                                }
                                link.size = e.size.filter(|s| *s >= 0).map(|s| s as u64);
                            }
                        }
                    }
                }
                results[b * 25 + i] = Some(link);
            }
        }
        let mut links: Vec<CheckedLink> = slots
            .into_iter()
            .map(|s| match s {
                Slot::Done(l) => l,
                Slot::Pending(i) => results[i].take().expect("checked"),
            })
            .collect();
        self.annotate(&mut links, dest_dir).await;
        Ok(LinkCheckResult { links, pages })
    }

    /// Fills `titleKey` and `existsLocally`.
    pub(crate) async fn annotate(&self, links: &mut [CheckedLink], dest_dir: Option<&str>) {
        let mut idx = ExistIndex::default();
        self.annotate_with(&mut idx, links, dest_dir).await;
    }

    /// Like [`annotate`](Self::annotate), reusing what an earlier call read
    /// from disk (a watch check annotates batch after batch).
    pub(crate) async fn annotate_with(
        &self,
        idx: &mut ExistIndex,
        links: &mut [CheckedLink],
        dest_dir: Option<&str>,
    ) {
        let settings = self.eng().settings();
        let base = dest_dir
            .filter(|d| !d.trim().is_empty())
            .and_then(|d| norm_dest(d).ok());
        for l in links.iter_mut() {
            l.title_key = l.name.as_deref().and_then(title_key);
        }
        // The folders each link would go to (rules may redirect).
        let mut dirs_of: Vec<Vec<PathBuf>> = vec![];
        let mut wanted: Vec<PathBuf> = vec![];
        for l in links.iter() {
            let mut dirs: Vec<PathBuf> = vec![];
            if let (Some(b), Some(name)) = (&base, &l.name) {
                dirs.push(PathBuf::from(b));
                let plan = crate::plan::plan_item(
                    &settings,
                    "",
                    Path::new(b),
                    false,
                    name,
                    "",
                    l.source_url.as_deref(),
                );
                if plan.ai_state == AiState::None && !plan.dest_dir.is_empty() {
                    let p = PathBuf::from(&plan.dest_dir);
                    // Rules decide the base; the grouping folder is below it.
                    let p = if settings.group_by_work_title {
                        p.parent().map(Path::to_path_buf).unwrap_or(p)
                    } else {
                        p
                    };
                    if !dirs.contains(&p) {
                        dirs.push(p);
                    }
                }
            }
            wanted.extend(dirs.iter().cloned());
            dirs_of.push(dirs);
        }
        idx.load_trees(wanted).await;
        if idx.extra.is_none() {
            idx.extra = Some(self.extra_known_keys(&settings).await);
        }
        let extra = idx.extra.as_ref().expect("loaded");
        for (l, dirs) in links.iter_mut().zip(dirs_of) {
            let Some(k) = &l.title_key else { continue };
            let size = l.size;
            let loose = settings.skip_duplicate_volumes;
            l.exists_locally = dirs.iter().any(|d| {
                idx.trees
                    .get(d)
                    .is_some_and(|t| contains_key_with(t, k, size, loose))
            }) || contains_key_with(extra, k, size, loose);
        }
        mark_duplicates(links, settings.skip_duplicate_volumes);
    }

    /// With `skipExisting`: keys of the finished downloads whose file is
    /// still there and, with AI renaming, of the staging folder. Only names
    /// that can identify a book count (see `titlekey::is_meaningful`); a
    /// download that is queued, paused or failed is not "existing".
    async fn extra_known_keys(&self, settings: &Settings) -> HashSet<KeyId> {
        if !settings.skip_existing {
            return HashSet::new();
        }
        let items = self.inner.db.all_items().unwrap_or_default();
        let staging = (settings.ai.enabled && !settings.ai.staging_dir.trim().is_empty())
            .then(|| PathBuf::from(&settings.ai.staging_dir));
        tokio::task::spawn_blocking(move || {
            let mut out = HashSet::new();
            for i in items {
                if i.state != ItemState::Completed {
                    continue;
                }
                let there = i
                    .final_path
                    .as_deref()
                    .is_some_and(|p| Path::new(p).exists());
                if !there {
                    continue;
                }
                let Some(fp) = i.final_path.as_deref() else {
                    continue;
                };
                // The app's own `name (1)` duplicate adds nothing.
                if crate::existing::is_app_duplicate(Path::new(fp)) {
                    continue;
                }
                if let Some(k) = title_key(&i.name) {
                    let size = std::fs::metadata(fp).map(|m| m.len()).ok();
                    insert_key(&mut out, &k, size);
                }
            }
            if let Some(d) = staging {
                out.extend(crate::existing::collect_keys(&d));
            }
            out
        })
        .await
        .unwrap_or_default()
    }

    /// Local check only: does `dest_dir` (or below) hold a file or folder
    /// with the key; with `skipExisting` the finished downloads and the
    /// staging folder count too.
    pub async fn find_existing(&self, dest_dir: &str, keys: Vec<TitleKey>) -> R<Vec<bool>> {
        let dest = norm_dest(dest_dir)?;
        let settings = self.eng().settings();
        let extra = self.extra_known_keys(&settings).await;
        let loose = settings.skip_duplicate_volumes;
        let d = PathBuf::from(dest);
        let have = tokio::task::spawn_blocking(move || crate::existing::collect_keys(&d))
            .await
            .map_err(|e| e.to_string())?;
        Ok(keys
            .iter()
            // No size is known here: a weak title is never "existing".
            .map(|k| {
                contains_key_with(&have, k, None, loose)
                    || contains_key_with(&extra, k, None, loose)
            })
            .collect())
    }

    /// All files below a folder (all pages, recursively). The folder's own
    /// name is the first component of every `rel_dir`.
    async fn walk_folder(&self, root_id: &str) -> std::result::Result<Vec<FolderFile>, ApiError> {
        self.walk_folder_limited(root_id, MAX_FOLDER_CALLS, MAX_FOLDER_DEPTH)
            .await
    }

    async fn walk_folder_limited(
        &self,
        root_id: &str,
        max_calls: u32,
        max_depth: u32,
    ) -> std::result::Result<Vec<FolderFile>, ApiError> {
        let too_big = || {
            ApiError::new(
                ApiErrorKind::Api,
                0,
                format!(
                    "This folder is too large to list completely (more than {max_calls} requests or {max_depth} levels deep). Nothing was added; download its subfolders separately."
                ),
            )
        };
        let mut out = vec![];
        let mut queue: VecDeque<(String, String, u32)> = VecDeque::new();
        queue.push_back((root_id.to_string(), String::new(), 0));
        let mut visited: HashSet<String> = HashSet::new();
        let mut calls = 0u32;
        while let Some((fid, parent_rel, depth)) = queue.pop_front() {
            if !visited.insert(fid.clone()) {
                continue;
            }
            if depth > max_depth {
                return Err(too_big());
            }
            let mut page = 1u32;
            let mut my_rel: Option<String> = None;
            loop {
                calls += 1;
                if calls > max_calls {
                    return Err(too_big());
                }
                let fc = self
                    .inner
                    .session
                    .folder_content(Some(&fid), page, None)
                    .await?;
                let rel = my_rel
                    .get_or_insert_with(|| join_rel(&parent_rel, &fc.folder.name))
                    .clone();
                for f in fc.folder.files {
                    out.push(FolderFile {
                        rel_dir: rel.clone(),
                        file: f,
                    });
                }
                for sub in fc.folder.folders {
                    if !sub.folder_id.is_empty() {
                        queue.push_back((sub.folder_id, rel.clone(), depth + 1));
                    }
                }
                if (page as u64) >= fc.pager.total {
                    break;
                }
                page += 1;
            }
        }
        Ok(out)
    }

    // ---------------------------------------------------------- packages

    pub async fn add_package(
        &self,
        name: String,
        dest_dir: String,
        password: Option<String>,
        links: Vec<NewLink>,
        auto_start: bool,
        package_subfolder: bool,
    ) -> R<i64> {
        self.create_package(
            name,
            dest_dir,
            password,
            items_from_links(links),
            auto_start,
            package_subfolder,
        )
    }

    /// Adds links to a package that exists (one watch check = one package).
    pub(crate) fn append_package_links(&self, pid: i64, links: Vec<NewLink>) -> R<()> {
        let pkg = self
            .inner
            .db
            .get_package(pid)?
            .ok_or("This package no longer exists")?;
        let mut items = items_from_links(links);
        self.plan_new_items(&pkg.name, &pkg.dest_dir, pkg.subfolder, &mut items);
        self.inner.db.insert_items(pid, &items, ItemState::Queued)?;
        self.eng().changed();
        self.eng().schedule();
        Ok(())
    }

    /// Folder rules and AI staging, decided with what is known now.
    fn plan_new_items(&self, name: &str, dest: &str, subfolder: bool, items: &mut [NewItem]) {
        let settings = self.eng().settings();
        for it in items.iter_mut() {
            let plan = crate::plan::plan_item(
                &settings,
                name,
                Path::new(dest),
                subfolder,
                &it.name,
                &it.relative_dir,
                it.source_url.as_deref(),
            );
            it.dest_dir = plan.dest_dir;
            it.relative_dir = plan.relative_dir;
            it.ai_state = plan.ai_state;
        }
    }

    pub(crate) fn create_package(
        &self,
        name: String,
        dest_dir: String,
        password: Option<String>,
        mut items: Vec<NewItem>,
        auto_start: bool,
        subfolder: bool,
    ) -> R<i64> {
        if items.is_empty() {
            return Err("No links to add".into());
        }
        let dest = norm_dest(&dest_dir)?;
        let name = if name.trim().is_empty() {
            "Package".to_string()
        } else {
            name.trim().to_string()
        };
        self.plan_new_items(&name, &dest, subfolder, &mut items);
        let state = if auto_start {
            ItemState::Queued
        } else {
            ItemState::Paused
        };
        let pw = password.filter(|p| !p.is_empty());
        let id = self.inner.db.insert_package(
            &name,
            &dest,
            pw.as_deref(),
            now_secs(),
            subfolder,
            &items,
            state,
        )?;
        // Recent destinations, most recent first, max 10.
        let mut s = self.eng().settings();
        s.recent_dest_dirs.retain(|d| d != &dest);
        s.recent_dest_dirs.insert(0, dest);
        let s = s.normalized();
        let _ = self.persist_settings(&s);
        self.eng().apply_settings(s);
        self.eng().changed();
        Ok(id)
    }

    pub fn list_packages(&self) -> R<Vec<DownloadPackage>> {
        Ok(self.eng().list_packages()?)
    }

    /// Queues paused and failed items.
    pub fn start_items(&self, ids: &[i64]) -> R<()> {
        Ok(self
            .eng()
            .start_items(ids, &[ItemState::Paused, ItemState::Failed])?)
    }

    pub async fn pause_items(&self, ids: &[i64]) -> R<()> {
        Ok(self.eng().pause(ids).await?)
    }

    pub fn retry_items(&self, ids: &[i64]) -> R<()> {
        Ok(self.eng().start_items(ids, &[ItemState::Failed])?)
    }

    pub async fn remove_items(&self, ids: &[i64], delete_files: bool) -> R<()> {
        Ok(self.eng().remove_items(ids, delete_files).await?)
    }

    pub async fn remove_packages(&self, ids: &[i64], delete_files: bool) -> R<()> {
        Ok(self.eng().remove_packages(ids, delete_files).await?)
    }

    pub fn get_api_status(&self) -> ApiStatus {
        self.eng().api_status()
    }

    /// Ends an API hold now; the next item probes the API.
    pub fn resume_api(&self) -> ApiStatus {
        self.eng().resume_api()
    }

    /// Queues every paused and failed item and lifts an API hold.
    pub fn start_all(&self) -> R<()> {
        Ok(self.eng().start_all()?)
    }

    pub async fn pause_all(&self) -> R<()> {
        Ok(self.eng().pause_all().await?)
    }

    pub fn clear_completed(&self) -> R<()> {
        Ok(self.eng().clear_completed()?)
    }

    /// What to show in the file manager for an item: the finished file when
    /// it exists, otherwise the folder it is (or will be) downloaded into.
    /// Never creates anything: a folder that does not exist yet is replaced
    /// by its nearest existing parent.
    pub fn reveal_target(&self, id: i64) -> R<RevealTarget> {
        let db = &self.inner.db;
        let item = db.get_item(id)?.ok_or("This item no longer exists")?;
        let pkg = db
            .get_package(item.package_id)?
            .ok_or("This package no longer exists")?;
        let path = match &item.final_path {
            Some(p) => PathBuf::from(p),
            None => {
                let base = if item.dest_dir.is_empty() {
                    &pkg.dest_dir
                } else {
                    &item.dest_dir
                };
                crate::util::safe_join(Path::new(base), &item.relative_dir, &item.name)
            }
        };
        if item.state == ItemState::Completed && path.is_file() {
            return Ok(RevealTarget::File(path));
        }
        let dir = path.parent().unwrap_or(Path::new(&pkg.dest_dir));
        Ok(RevealTarget::Dir(existing_dir(dir)?))
    }

    /// A package's destination folder (nearest existing parent when it has
    /// not been created yet).
    pub fn package_dir(&self, package_id: i64) -> R<PathBuf> {
        let pkg = self
            .inner
            .db
            .get_package(package_id)?
            .ok_or("This package no longer exists")?;
        let dest = Path::new(&pkg.dest_dir);
        if pkg.subfolder {
            // The folder named after the package (what a rule or the AI step
            // moved elsewhere is found below).
            let own = dest.join(crate::util::sanitize_component(pkg.name.trim()));
            if own.is_dir() {
                return existing_dir(&own);
            }
        } else if dest.is_dir() {
            return existing_dir(dest);
        }
        // Files that were moved elsewhere (folder rules, AI renaming): show
        // where the first of them lives.
        let moved = self
            .inner
            .db
            .items_of_package(package_id)?
            .into_iter()
            .filter(|i| i.state == ItemState::Completed)
            .filter_map(|i| i.final_path)
            .filter_map(|p| Path::new(&p).parent().map(Path::to_path_buf))
            .find(|d| d.is_dir());
        match moved {
            Some(d) => Ok(d),
            None => existing_dir(dest),
        }
    }

    /// Starts extraction in the background; progress arrives as
    /// `extract:progress` events.
    pub async fn extract_package(&self, package_id: i64) -> R<()> {
        Ok(self.eng().start_extraction(package_id).await?)
    }

    // ---------------------------------------------------------- my files

    pub async fn browse_folder(
        &self,
        folder_id: Option<String>,
        page: u32,
        sort_column: SortColumn,
        sort_direction: SortDirection,
    ) -> R<FolderListing> {
        let fc = self
            .inner
            .session
            .folder_content(
                folder_id.as_deref(),
                page.max(1),
                Some((sort_column.as_str(), sort_direction.as_str())),
            )
            .await
            .map_err(|e| e.details)?;
        let f = fc.folder;
        let map_folder = |n: &FolderNode| RemoteFolder {
            folder_id: n.folder_id.clone(),
            parent_folder_id: n.parent_folder_id.clone(),
            name: n.name.clone(),
            nb_folders: n.nb_folders,
            nb_files: n.nb_files,
            size_files: n.size_files,
            created: n.created,
        };
        Ok(FolderListing {
            folder: map_folder(&f),
            folders: f.folders.iter().map(map_folder).collect(),
            files: f
                .files
                .iter()
                .map(|x| RemoteFile {
                    file_id: x.file_id.clone(),
                    name: x.name.clone(),
                    size: x.size,
                    created: x.created,
                    url: x.url.clone(),
                    hash: x.hash.clone(),
                })
                .collect(),
            page: fc.pager.current.max(1) as u32,
            total_pages: fc.pager.total.max(1) as u32,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_remote(
        &self,
        name: String,
        dest_dir: String,
        password: Option<String>,
        files: Vec<RemoteFile>,
        folder_ids: Vec<String>,
        auto_start: bool,
        package_subfolder: bool,
    ) -> R<i64> {
        let mut seen = HashSet::new();
        let mut items = vec![];
        let mut push = |rel: String, f: &RemoteFile| {
            if f.file_id.is_empty() || !seen.insert(f.file_id.clone()) {
                return;
            }
            items.push(NewItem {
                file_id: f.file_id.clone(),
                url: if f.url.is_empty() {
                    file_url(&f.file_id)
                } else {
                    f.url.clone()
                },
                name: f.name.clone(),
                relative_dir: rel,
                source_url: None,
                dest_dir: String::new(),
                ai_state: AiState::None,
                size: f.size,
                hash: f.hash.trim().to_ascii_lowercase(),
            });
        };
        for f in &files {
            push(String::new(), f);
        }
        for fid in &folder_ids {
            for ff in self.walk_folder(fid).await.map_err(|e| e.details)? {
                let rf = RemoteFile {
                    file_id: ff.file.file_id,
                    name: ff.file.name,
                    size: ff.file.size,
                    created: ff.file.created,
                    url: ff.file.url,
                    hash: ff.file.hash,
                };
                push(ff.rel_dir, &rf);
            }
        }
        if items.is_empty() {
            return Err("Nothing selected".into());
        }
        self.create_package(
            name,
            dest_dir,
            password,
            items,
            auto_start,
            package_subfolder,
        )
    }

    // ------------------------------------------------------ batch rename

    /// What `rename_items` would do with `ids`, changing nothing.
    pub fn preview_rename(&self, ids: &[i64], options: &RenameOptions) -> R<Vec<RenameRow>> {
        Ok(self.eng().preview_rename(ids, options)?)
    }

    /// Replaces text in the names of the items (see `RenameOptions`).
    pub async fn rename_items(&self, ids: &[i64], options: &RenameOptions) -> R<Vec<RenameRow>> {
        Ok(self.eng().rename_items(ids, options).await?)
    }

    // ---------------------------------------------------------- AI rename

    pub fn get_ai_key_status(&self) -> AiKeyStatus {
        self.eng().ai.keys().status()
    }

    /// Stores (or, when empty, removes) an API key.
    pub fn set_ai_key(&self, provider: AiProvider, key: &str) -> R<AiKeyStatus> {
        let k = key.trim();
        if k.chars().any(|c| c.is_control()) {
            return Err("The key must not contain line breaks or control characters".into());
        }
        let keys = self.eng().ai.keys();
        keys.set(provider, if k.is_empty() { None } else { Some(k) })?;
        // A key is tied to the service address it was saved for.
        self.eng().ai_bind_key(provider, !k.is_empty());
        Ok(keys.status())
    }

    /// One tiny request with the saved AI settings.
    pub async fn test_ai(&self) -> R<()> {
        self.eng().ai_test().await
    }

    pub fn ai_retry_items(&self, ids: &[i64]) -> R<()> {
        self.eng().ai_retry(ids)
    }

    pub async fn ai_resolve_item(&self, id: i64, info: BookInfo) -> R<()> {
        self.eng().ai_resolve(id, info).await
    }

    // ---------------------------------------------------------- settings

    pub fn get_settings(&self) -> Settings {
        self.eng().settings()
    }

    pub fn set_settings(&self, settings: Settings) -> R<Settings> {
        let mut s = settings.normalized();
        if s.default_dest_dir.trim().is_empty() {
            s.default_dest_dir = self.eng().settings().default_dest_dir;
        } else {
            s.default_dest_dir = norm_dest(&s.default_dest_dir)?;
        }
        validate_settings(&mut s)?;
        self.persist_settings(&s)?;
        self.inner.api_log.set_enabled(s.api_log);
        self.eng().apply_settings(s.clone());
        // With AI renaming off, files that waited for it are let go.
        self.eng().ai_release_pending();
        Ok(s)
    }

    fn persist_settings(&self, s: &Settings) -> R<()> {
        let j = serde_json::to_string(s).map_err(|e| e.to_string())?;
        Ok(self.inner.db.kv_set("settings", &j)?)
    }
}

/// Rejects settings that cannot work, naming the culprit; nothing is stored
/// then. Normalises the folders.
fn validate_settings(s: &mut Settings) -> R<()> {
    crate::rules::validate_rules(&mut s.folder_rules, &|d| norm_dest(d))?;
    let ai = &mut s.ai;
    let active = ai.enabled;
    ai.anthropic_model = ai.anthropic_model.trim().to_string();
    if ai.anthropic_model.is_empty() {
        if active && ai.provider == AiProvider::Anthropic {
            return Err("AI: please enter a Claude model name".into());
        }
        ai.anthropic_model = "claude-opus-5-5".into();
    }
    ai.openai_model = ai.openai_model.trim().to_string();
    if active && ai.provider == AiProvider::OpenaiCompatible && ai.openai_model.is_empty() {
        return Err("AI: please enter a model name for the OpenAI-compatible service".into());
    }
    let base = ai.openai_base_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        if active && ai.provider == AiProvider::OpenaiCompatible {
            return Err("AI: please enter the address of the OpenAI-compatible service".into());
        }
        ai.openai_base_url = "https://api.openai.com/v1".into();
    } else {
        let ok = url::Url::parse(&base)
            .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
            .unwrap_or(false);
        if !ok {
            return Err("AI: the service address must start with http:// or https://".into());
        }
        crate::ai::providers::check_transport(&base)?;
        ai.openai_base_url = base;
    }
    if ai.staging_dir.trim().is_empty() {
        if active {
            return Err("AI: please choose the folder for unprocessed files".into());
        }
        ai.staging_dir = Path::new(&s.default_dest_dir)
            .join("_AI未処理")
            .to_string_lossy()
            .into_owned();
    } else {
        ai.staging_dir =
            norm_dest(&ai.staging_dir).map_err(|e| format!("AI unprocessed folder: {e}"))?;
    }
    for (label, t) in [
        ("rename template", &mut ai.rename_template),
        (
            "rename template without volume",
            &mut ai.rename_template_no_volume,
        ),
    ] {
        *t = t.trim().to_string();
        if t.is_empty() {
            return Err(format!("AI {label}: please enter a template"));
        }
        crate::ai::check_template(t).map_err(|e| format!("AI {label}: {e}"))?;
    }
    Ok(())
}

fn merge_json(base: &mut serde_json::Value, over: serde_json::Value) {
    match (base, over) {
        (serde_json::Value::Object(b), serde_json::Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge_json(slot, v),
                    _ => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, o) => *b = o,
    }
}

/// Marks the links that are another copy of an earlier link of the same
/// result: the same work, volume and split part (whatever bracket such as
/// `[Service]` is in front). The first one that is online is kept, every
/// other one points at its `url`. A copy of a link that exists locally exists
/// locally too.
pub(crate) fn mark_duplicates(links: &mut [CheckedLink], on: bool) {
    for l in links.iter_mut() {
        l.duplicate_of = None;
    }
    if !on {
        return;
    }
    let sigs: Vec<Option<DupSig>> = links
        .iter()
        .map(|l| l.title_key.as_ref().and_then(duplicate_signature))
        .collect();
    // the first online link of a book is kept; later online links of it, and
    // offline ones, point at it
    let mut keeper: DupIndex<usize> = DupIndex::default();
    let mut dup_of: Vec<Option<usize>> = vec![None; links.len()];
    for pass_online in [true, false] {
        for i in 0..links.len() {
            let Some(sig) = &sigs[i] else { continue };
            if (links[i].status == LinkStatus::Online) != pass_online {
                continue;
            }
            match keeper.get(sig) {
                Some(&k) => dup_of[i] = Some(k),
                None if pass_online => keeper.insert(sig.clone(), i),
                None => {}
            }
        }
    }
    for i in 0..links.len() {
        if let Some(k) = dup_of[i] {
            let (url, exists) = (links[k].url.clone(), links[k].exists_locally);
            links[i].duplicate_of = Some(url);
            if exists {
                links[i].exists_locally = true;
            }
        }
    }
}

fn load_settings(db: &Db, defaults: &Settings) -> Settings {
    let mut v = serde_json::to_value(defaults).unwrap_or_default();
    if let Ok(Some(j)) = db.kv_get("settings") {
        if let Ok(stored @ serde_json::Value::Object(_)) =
            serde_json::from_str::<serde_json::Value>(&j)
        {
            merge_json(&mut v, stored);
        }
    }
    serde_json::from_value::<Settings>(v)
        .unwrap_or_else(|_| defaults.clone())
        .normalized()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_must_be_absolute() {
        let home = Path::new("/home/u");
        assert_eq!(expand_dest(" /data/dl ", Some(home)).unwrap(), "/data/dl");
        assert_eq!(
            expand_dest("~/Downloads/x", Some(home)).unwrap(),
            "/home/u/Downloads/x"
        );
        assert_eq!(expand_dest("~", Some(home)).unwrap(), "/home/u");
        assert!(expand_dest("Downloads", Some(home))
            .unwrap_err()
            .contains("full path"));
        assert!(expand_dest("./dl", Some(home)).is_err());
        assert!(expand_dest("../dl", Some(home)).is_err());
        assert!(expand_dest("~other/dl", Some(home)).is_err());
        assert!(expand_dest("~/dl", None).unwrap_err().contains("home"));
        assert!(expand_dest("  ", Some(home)).is_err());
        assert_eq!(
            expand_dest("/data/a/../b/./c/", Some(home)).unwrap(),
            "/data/b/c"
        );
        assert_eq!(expand_dest("/data/../../x", Some(home)).unwrap(), "/x");
        assert_eq!(
            expand_dest("~/dl/../other", Some(home)).unwrap(),
            "/home/u/other"
        );
    }
}
