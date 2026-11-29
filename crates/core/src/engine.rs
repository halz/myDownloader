//! Download engine: scheduler, per-item workers, progress, extraction.

use crate::api::ApiError;
use crate::db::{Db, ItemRow, SegRow};
use crate::error::{CoreError, Result};
use crate::extract::{ExtractOptions, Extractor};
use crate::session::Session;
use crate::transfer::{
    remove_part_files, run_transfer, seg_path, Limiter, SegState, TransferEnd, TransferParams,
};
use crate::types::*;
use crate::util::{fmt_bytes, is_within, now_secs, redact_urls, safe_join, sanitize_component};
use md5::{Digest, Md5};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Timing / sizing knobs. Defaults are for production; tests shrink them.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// Base delay between API retries (the client tries at most 3 times).
    pub api_backoff: Duration,
    /// Base delay for transient download failures (doubles, capped at 30 s).
    pub net_backoff: Duration,
    /// Consecutive failures without progress before an item is `failed`.
    pub max_stall_retries: u32,
    pub progress_interval: Duration,
    pub checkpoint_interval: Duration,
    /// Files are not split into segments smaller than this.
    pub min_segment_size: u64,
    /// Upper bound for the `delay` the API asks us to wait.
    pub max_download_delay: Duration,
    /// How long the whole queue stays on hold after the API failed, per
    /// consecutive failure (the last entry repeats).
    pub hold_backoff: Vec<Duration>,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            api_backoff: Duration::from_millis(700),
            net_backoff: Duration::from_secs(2),
            max_stall_retries: 6,
            progress_interval: Duration::from_millis(250),
            checkpoint_interval: Duration::from_secs(1),
            min_segment_size: 4 * 1024 * 1024,
            max_download_delay: Duration::from_secs(120),
            hold_backoff: vec![
                Duration::from_secs(60),
                Duration::from_secs(120),
                Duration::from_secs(300),
                Duration::from_secs(600),
            ],
        }
    }
}

const REASON_NONE: u8 = 0;
const REASON_PAUSE: u8 = 1;
const REASON_REMOVE: u8 = 2;

struct SpeedCalc {
    last: u64,
    speed: f64,
}

pub struct ItemRuntime {
    state: Mutex<ItemState>,
    segs: Mutex<Vec<Arc<SegState>>>,
    received: Arc<AtomicU64>,
    base_downloaded: AtomicU64,
    speed: Mutex<SpeedCalc>,
}

impl ItemRuntime {
    fn downloaded(&self) -> u64 {
        let segs = self.segs.lock().unwrap();
        if segs.is_empty() {
            self.base_downloaded.load(Ordering::Relaxed)
        } else {
            segs.iter().map(|s| s.pos.load(Ordering::Relaxed)).sum()
        }
    }
    fn committed(&self) -> u64 {
        self.segs
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.committed.load(Ordering::Relaxed))
            .sum()
    }
    fn update_speed(&self, dt: f64, active: bool) -> u64 {
        let now = self.received.load(Ordering::Relaxed);
        let mut s = self.speed.lock().unwrap();
        let inst = now.saturating_sub(s.last) as f64 / dt;
        s.last = now;
        s.speed = if !active {
            0.0
        } else if s.speed == 0.0 {
            inst
        } else {
            0.6 * s.speed + 0.4 * inst
        };
        s.speed as u64
    }
    fn current_speed(&self) -> u64 {
        self.speed.lock().unwrap().speed as u64
    }
}

pub struct Running {
    token: CancellationToken,
    reason: AtomicU8,
    rt: Arc<ItemRuntime>,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Running {
    fn cancel(&self, reason: u8) {
        self.reason.store(reason, Ordering::SeqCst);
        self.token.cancel();
    }
    fn take_handle(&self) -> Option<tokio::task::JoinHandle<()>> {
        self.handle.lock().unwrap().take()
    }
}

enum Exit {
    Completed,
    Failed(String),
    Cancelled,
    /// The API is failing: back to `queued`, the queue is on hold.
    Requeue,
}

/// API health as the queue sees it. A failed request (after the client's own
/// three tries) puts the whole queue on hold; when the backoff is over a
/// single item probes the API, and only a success releases the rest.
struct Gate {
    /// Some API call succeeded since the last failure (or since startup).
    verified: bool,
    held: bool,
    until: Instant,
    retry_at: i64,
    message: Option<String>,
    /// Index into `Tuning::hold_backoff` for the next failure.
    step: usize,
    /// Item currently probing the API.
    probe: Option<i64>,
}

pub struct Engine {
    pub db: Arc<Db>,
    pub session: Arc<Session>,
    pub events: EventBus,
    pub limiter: Arc<Limiter>,
    pub tuning: Tuning,
    pub root: CancellationToken,
    pub extract_cancel: Arc<AtomicBool>,
    http: reqwest::Client,
    settings: RwLock<Settings>,
    extractor: Arc<dyn Extractor>,
    running: Mutex<HashMap<i64, Arc<Running>>>,
    notify: Notify,
    dirty: Mutex<HashSet<i64>>,
    extracting: Mutex<HashSet<i64>>,
    path_lock: Mutex<()>,
    gate: Mutex<Gate>,
}

async fn or_cancel<T>(token: &CancellationToken, fut: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        _ = token.cancelled() => None,
        r = fut => Some(r),
    }
}

fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Compound archive suffixes that must stay intact when a counter is added.
fn compound_suffix() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(\.part\d+\.rar|\.(?:7z|zip|rar)\.\d{2,4}|\.tar\.(?:gz|bz2|xz|zst))$",
        )
        .unwrap()
    })
}

/// `("x", ".part1.rar")`, `("x", ".7z.001")`, or stem and last extension.
fn split_name(name: &str) -> (String, String) {
    if let Some(m) = compound_suffix().find(name) {
        if m.start() > 0 {
            return (name[..m.start()].to_string(), name[m.start()..].to_string());
        }
    }
    let p = Path::new(name);
    match (p.file_stem(), p.extension()) {
        (Some(st), Some(ext)) => (
            st.to_string_lossy().into_owned(),
            format!(".{}", ext.to_string_lossy()),
        ),
        _ => (name.to_string(), String::new()),
    }
}

/// Suffixes that belong to a multi-volume set (as opposed to `.tar.gz`).
fn is_volume_suffix(suffix: &str) -> bool {
    let l = suffix.to_ascii_lowercase();
    compound_suffix().is_match(&l) && !l.starts_with(".tar.")
}

/// The counter in `base (n)suffix`, if `name` has that shape.
fn counter_of(name: &str, base: &str, suffix: &str) -> Option<u32> {
    let rest = name.strip_prefix(base)?.strip_prefix(" (")?;
    let n = rest.strip_suffix(suffix)?.strip_suffix(')')?;
    n.parse().ok()
}

fn is_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn plan_segments(size: u64, conns: u32, min_seg: u64) -> Vec<SegRow> {
    if size == 0 {
        return vec![SegRow {
            start: 0,
            end: u64::MAX,
            pos: 0,
        }];
    }
    let by_size = size.div_ceil(min_seg.max(1)).max(1);
    let n = (conns.max(1) as u64).min(by_size);
    let chunk = size.div_ceil(n);
    (0..n)
        .map(|i| SegRow {
            start: i * chunk,
            end: ((i + 1) * chunk).min(size),
            pos: 0,
        })
        .filter(|s| s.start < s.end)
        .collect()
}

fn segments_valid(rows: &[SegRow], size: u64) -> bool {
    if rows.is_empty() || rows[0].start != 0 {
        return false;
    }
    if size == 0 {
        return rows.len() == 1;
    }
    let mut at = 0;
    for r in rows {
        if r.start != at || r.end == u64::MAX || r.pos > r.end - r.start {
            return false;
        }
        at = r.end;
    }
    at == size
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Arc<Db>,
        session: Arc<Session>,
        events: EventBus,
        http: reqwest::Client,
        settings: Settings,
        extractor: Arc<dyn Extractor>,
        tuning: Tuning,
    ) -> Arc<Engine> {
        let limiter = Arc::new(Limiter::new());
        let e = Arc::new(Engine {
            db,
            session,
            events,
            limiter,
            tuning,
            root: CancellationToken::new(),
            extract_cancel: Arc::new(AtomicBool::new(false)),
            http,
            settings: RwLock::new(settings.clone()),
            extractor,
            running: Mutex::new(HashMap::new()),
            notify: Notify::new(),
            dirty: Mutex::new(HashSet::new()),
            extracting: Mutex::new(HashSet::new()),
            path_lock: Mutex::new(()),
            gate: Mutex::new(Gate {
                verified: false,
                held: false,
                until: Instant::now(),
                retry_at: 0,
                message: None,
                step: 0,
                probe: None,
            }),
        });
        e.apply_settings(settings);
        e
    }

    pub fn start(self: &Arc<Self>) {
        let a = self.clone();
        tokio::spawn(async move { a.scheduler_loop().await });
        let b = self.clone();
        tokio::spawn(async move { b.ticker().await });
        self.schedule();
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn apply_settings(&self, s: Settings) {
        self.limiter.set_rate(if s.speed_limit_enabled {
            Some(s.speed_limit_kib * 1024)
        } else {
            None
        });
        *self.settings.write().unwrap() = s;
        self.schedule();
    }

    pub fn schedule(&self) {
        self.notify.notify_one();
    }

    pub fn changed(&self) {
        self.events.emit(CoreEvent::DownloadsChanged);
    }

    // ------------------------------------------------------ API hold

    fn status_of(&self, g: &Gate) -> ApiStatus {
        let waiting = g.held && Instant::now() < g.until;
        ApiStatus {
            available: !g.held,
            message: if g.held { g.message.clone() } else { None },
            retry_at: waiting.then_some(g.retry_at),
        }
    }

    pub fn api_status(&self) -> ApiStatus {
        let g = self.gate.lock().unwrap();
        self.status_of(&g)
    }

    fn emit_status(&self) {
        self.events.emit(CoreEvent::ApiStatus(self.api_status()));
    }

    /// No API request may be made right now.
    fn hold_blocks(&self) -> bool {
        let g = self.gate.lock().unwrap();
        g.held && Instant::now() < g.until
    }

    /// An API call got an answer (a definitive error counts as an answer).
    fn api_ok(&self) {
        let was_held = {
            let mut g = self.gate.lock().unwrap();
            if g.verified && !g.held {
                return;
            }
            let was = g.held;
            g.verified = true;
            g.held = false;
            g.step = 0;
            g.probe = None;
            g.message = None;
            was
        };
        if was_held {
            self.emit_status();
        }
        self.schedule();
    }

    /// An API call failed with a retryable error even after the client's
    /// three tries: hold the queue.
    fn api_failed(self: &Arc<Self>, e: &ApiError) {
        let delay = {
            let mut g = self.gate.lock().unwrap();
            if g.held && Instant::now() < g.until {
                // Several workers saw the same outage: count it once.
                return;
            }
            let steps = &self.tuning.hold_backoff;
            let delay = steps
                .get(g.step.min(steps.len().saturating_sub(1)))
                .copied()
                .unwrap_or(Duration::from_secs(60));
            g.step = (g.step + 1).min(steps.len().saturating_sub(1));
            g.verified = false;
            g.held = true;
            g.until = Instant::now() + delay;
            g.retry_at = now_secs() + delay.as_secs().max(1) as i64;
            g.message = Some(redact_urls(&e.details));
            g.probe = None;
            delay
        };
        self.emit_status();
        let eng = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = eng.root.cancelled() => {}
                _ = tokio::time::sleep(delay) => {
                    // Probing starts now: the retry time has passed.
                    eng.emit_status();
                    eng.schedule();
                }
            }
        });
    }

    /// Looks at the outcome of an API call. Returns true when the queue is
    /// now on hold because of it.
    fn note_api<T>(self: &Arc<Self>, r: &std::result::Result<T, ApiError>) -> bool {
        match r {
            Err(e) if e.retryable() => {
                self.api_failed(e);
                true
            }
            _ => {
                self.api_ok();
                false
            }
        }
    }

    /// Ends the hold now. The next item probes the API; its success releases
    /// the rest of the queue.
    pub fn resume_api(&self) -> ApiStatus {
        let changed = {
            let mut g = self.gate.lock().unwrap();
            if g.held {
                g.until = Instant::now();
                g.step = 0;
                g.probe = None;
                true
            } else {
                false
            }
        };
        if changed {
            self.emit_status();
        }
        self.schedule();
        self.api_status()
    }

    // ------------------------------------------------------ scheduler

    async fn scheduler_loop(self: Arc<Self>) {
        loop {
            tokio::select! {
                _ = self.root.cancelled() => break,
                _ = self.notify.notified() => {}
            }
            self.fill_slots();
        }
    }

    fn fill_slots(self: &Arc<Self>) {
        if self.root.is_cancelled() {
            return;
        }
        let max = self.settings().max_concurrent_downloads as usize;
        let mut started = false;
        // On hold: nothing starts. Right after a hold (or at startup): one
        // item at a time until an API call has succeeded.
        let probe_only = {
            let g = self.gate.lock().unwrap();
            if g.held && Instant::now() < g.until {
                return;
            }
            !g.verified
        };
        {
            let mut running = self.running.lock().unwrap();
            if running.len() >= max {
                return;
            }
            let ids = match self.db.queued_ids(max + running.len()) {
                Ok(i) => i,
                Err(_) => return,
            };
            for id in ids {
                if running.len() >= max {
                    break;
                }
                if running.contains_key(&id) {
                    continue;
                }
                if probe_only {
                    let mut g = self.gate.lock().unwrap();
                    if g.probe.is_some() {
                        break;
                    }
                    g.probe = Some(id);
                }
                if self.db.set_state(id, ItemState::Resolving, None).is_err() {
                    let mut g = self.gate.lock().unwrap();
                    if g.probe == Some(id) {
                        g.probe = None;
                    }
                    continue;
                }
                let base = self
                    .db
                    .get_item(id)
                    .ok()
                    .flatten()
                    .map(|i| i.downloaded)
                    .unwrap_or(0);
                let run = Arc::new(Running {
                    token: self.root.child_token(),
                    reason: AtomicU8::new(REASON_NONE),
                    rt: Arc::new(ItemRuntime {
                        state: Mutex::new(ItemState::Resolving),
                        segs: Mutex::new(vec![]),
                        received: Arc::new(AtomicU64::new(0)),
                        base_downloaded: AtomicU64::new(base),
                        speed: Mutex::new(SpeedCalc {
                            last: 0,
                            speed: 0.0,
                        }),
                    }),
                    handle: Mutex::new(None),
                });
                running.insert(id, run.clone());
                let eng = self.clone();
                let r2 = run.clone();
                let h = tokio::spawn(async move {
                    let exit = eng.process(id, &r2).await;
                    eng.finish(id, &r2, exit);
                });
                *run.handle.lock().unwrap() = Some(h);
                started = true;
                if probe_only {
                    break;
                }
            }
        }
        if started {
            self.changed();
        }
    }

    fn set_state(&self, id: i64, run: &Running, st: ItemState) {
        *run.rt.state.lock().unwrap() = st;
        let _ = self.db.set_state(id, st, None);
        self.changed();
    }

    /// Persists the committed segment offsets of a running item.
    fn persist(&self, id: i64, run: &Running) {
        let segs = run.rt.segs.lock().unwrap().clone();
        if segs.is_empty() {
            return;
        }
        let rows: Vec<SegRow> = segs
            .iter()
            .map(|s| SegRow {
                start: s.start,
                end: s.end.load(Ordering::Relaxed),
                pos: s.committed.load(Ordering::Relaxed),
            })
            .collect();
        let done: u64 = rows.iter().map(|r| r.pos).sum();
        let _ = self.db.save_segments(id, &rows, done);
    }

    fn finish(self: &Arc<Self>, id: i64, run: &Arc<Running>, exit: Exit) {
        let item = self.db.get_item(id).ok().flatten();
        {
            let mut g = self.gate.lock().unwrap();
            if g.probe == Some(id) {
                g.probe = None;
            }
        }
        match exit {
            Exit::Completed => {}
            Exit::Failed(msg) => {
                self.persist(id, run);
                // Never keep a (temporary, secret) URL in the database.
                let _ = self
                    .db
                    .set_state(id, ItemState::Failed, Some(&redact_urls(&msg)));
            }
            Exit::Requeue => {
                self.persist(id, run);
                let _ = self.db.set_state(id, ItemState::Queued, None);
            }
            Exit::Cancelled => {
                self.persist(id, run);
                match run.reason.load(Ordering::SeqCst) {
                    REASON_PAUSE => {
                        let _ = self.db.set_state(id, ItemState::Paused, None);
                    }
                    REASON_REMOVE => {}
                    _ => {
                        let _ = self.db.set_state(id, ItemState::Queued, None);
                    }
                }
            }
        }
        self.dirty.lock().unwrap().insert(id);
        self.running.lock().unwrap().remove(&id);
        self.changed();
        if let Some(item) = item {
            let completed = self
                .db
                .get_item(id)
                .ok()
                .flatten()
                .map(|i| i.state == ItemState::Completed)
                .unwrap_or(false);
            if completed {
                self.after_completed(item.package_id);
            }
        }
        self.schedule();
    }

    fn after_completed(self: &Arc<Self>, pid: i64) {
        let Ok((total, done)) = self.db.package_item_count(pid) else {
            return;
        };
        if total == 0 || total != done {
            return;
        }
        let Ok(Some(pkg)) = self.db.get_package(pid) else {
            return;
        };
        self.events
            .emit(CoreEvent::PackageCompleted(PackageCompletedEvent {
                package_id: pid,
                name: pkg.name,
                dest_dir: pkg.dest_dir,
            }));
        if self.settings().auto_extract {
            let e = self.clone();
            tokio::spawn(async move {
                let _ = e.start_extraction(pid).await;
            });
        }
    }

    // --------------------------------------------------------- worker

    /// A free path for item `id`, based on `wanted`. A clash is resolved by
    /// numbering: `name (1).ext`. The counter goes in front of a compound
    /// archive suffix (`x (1).part1.rar`, `x (1).7z.001`, `x (1).tar.gz`) so
    /// the file is still recognised as an archive, and all volumes of one set
    /// in a package get the same counter so the set stays a set.
    fn unique_path(&self, id: i64, wanted: &Path) -> PathBuf {
        let dir = wanted.parent().unwrap_or(Path::new("")).to_path_buf();
        let name = wanted
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (base, suffix) = split_name(&name);
        struct Member {
            id: i64,
            suffix: String,
            final_path: Option<String>,
        }
        let mut members = vec![Member {
            id,
            suffix: suffix.clone(),
            final_path: None,
        }];
        let mut preferred: Option<u32> = None;
        if let Some(me) = self.db.get_item(id).ok().flatten() {
            if is_volume_suffix(&suffix) {
                for o in self
                    .db
                    .items_of_package(me.package_id)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|o| o.id != id && o.relative_dir == me.relative_dir)
                {
                    let (ob, os) = split_name(&sanitize_component(&o.name));
                    if !ob.eq_ignore_ascii_case(&base) || !is_volume_suffix(&os) {
                        continue;
                    }
                    if let Some(fp) = &o.final_path {
                        let fname = Path::new(fp)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if preferred.is_none() {
                            preferred = counter_of(&fname, &base, &os);
                        }
                    }
                    members.push(Member {
                        id: o.id,
                        suffix: os,
                        final_path: o.final_path.clone(),
                    });
                }
            }
        }
        let cand = |n: u32, suffix: &str| -> PathBuf {
            if n == 0 {
                dir.join(format!("{base}{suffix}"))
            } else {
                dir.join(format!("{base} ({n}){suffix}"))
            }
        };
        let taken_by = |p: &Path, m: &Member| -> bool {
            if m.final_path.as_deref() == Some(&*p.to_string_lossy()) {
                return false; // the member's own file
            }
            p.exists()
                || part_path(p).exists()
                || self
                    .db
                    .final_path_in_use(&p.to_string_lossy(), m.id)
                    .unwrap_or(false)
        };
        let free = |n: u32| members.iter().all(|m| !taken_by(&cand(n, &m.suffix), m));
        if let Some(n) = preferred.filter(|n| *n > 0 && free(*n)) {
            return cand(n, &suffix);
        }
        for n in 0..10_000 {
            if free(n) {
                return cand(n, &suffix);
            }
        }
        wanted.to_path_buf()
    }

    async fn process(self: &Arc<Self>, id: i64, run: &Arc<Running>) -> Exit {
        macro_rules! tri {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => return Exit::Failed(CoreError::from(e).to_string()),
                }
            };
        }
        let token = &run.token;
        let Some(mut item) = tri!(self.db.get_item(id)) else {
            return Exit::Cancelled;
        };
        let Some(pkg) = tri!(self.db.get_package(item.package_id)) else {
            return Exit::Cancelled;
        };

        // ---- 1. name / size / hash
        if !item.info_done {
            if item.hash.is_empty() {
                if self.hold_blocks() {
                    return Exit::Requeue;
                }
                let res = match or_cancel(token, self.session.file_info(&item.file_id)).await {
                    None => return Exit::Cancelled,
                    Some(r) => r,
                };
                // Only a failure is noted here: the API counts as working
                // once `file/download` has answered too.
                let on_hold = match &res {
                    Err(e) if e.retryable() => {
                        self.api_failed(e);
                        true
                    }
                    _ => false,
                };
                match res {
                    Ok(info) => {
                        let name = if info.name.is_empty() {
                            item.name.clone()
                        } else {
                            info.name
                        };
                        let size = if info.size > 0 { info.size } else { item.size };
                        let hash = info.hash.trim().to_ascii_lowercase();
                        tri!(self.db.set_info(id, &name, size, &hash));
                        item.name = name;
                        item.size = size;
                        item.hash = hash;
                    }
                    Err(e) if e.is_session_error() => return Exit::Failed(e.details),
                    // The API is failing (not answering "no"): never record
                    // this item as "info done", it would lose its MD5 check
                    // for good. Wait until the API works again.
                    Err(_) if on_hold => return Exit::Requeue,
                    // A definitive answer (e.g. unknown file): go on without a hash.
                    Err(_) => {}
                }
            }
            tri!(self.db.set_info_done(id));
            item.info_done = true;
        }

        // ---- 2. target path, disk space
        let dest = PathBuf::from(&pkg.dest_dir);
        let final_path = match &item.final_path {
            Some(p) => PathBuf::from(p),
            None => {
                let _g = self.path_lock.lock().unwrap();
                let wanted = safe_join(&dest, &item.relative_dir, &item.name);
                if let Some(dir) = wanted.parent() {
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        return Exit::Failed(format!(
                            "Cannot create folder {}: {e}",
                            dir.display()
                        ));
                    }
                }
                let p = self.unique_path(id, &wanted);
                tri!(self.db.set_final_path(id, Some(&p.to_string_lossy())));
                p
            }
        };
        if !is_within(&final_path, &dest) {
            return Exit::Failed("Refusing to write outside the destination folder".into());
        }
        if let Some(dir) = final_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let part = part_path(&final_path);
        let settings = self.settings();
        if item.size > 0 {
            let mut need = item.size.saturating_sub(item.downloaded.min(item.size));
            // Joining the segments needs room for one extra segment.
            let n_seg = plan_segments(
                item.size,
                if item.single_conn {
                    1
                } else {
                    settings.connections_per_file
                },
                self.tuning.min_segment_size,
            )
            .len() as u64;
            if n_seg > 1 {
                need += item.size.div_ceil(n_seg);
            }
            if let Some(dir) = final_path.parent() {
                if let Ok(free) = fs4::available_space(dir) {
                    if free < need {
                        return Exit::Failed(format!(
                            "Not enough free disk space: {} needed, {} available",
                            fmt_bytes(need),
                            fmt_bytes(free)
                        ));
                    }
                }
            }
        }

        // ---- 3. transfer loop
        let mut url: Option<String> = None;
        let mut stalls = 0u32;
        let mut url_refreshes = 0u32;
        let mut restarts = 0u32;
        let mut reset = false;
        let max_stalls = self.tuning.max_stall_retries;
        loop {
            if token.is_cancelled() {
                return Exit::Cancelled;
            }
            let u = match url.clone() {
                Some(u) => u,
                None => {
                    if self.hold_blocks() {
                        return Exit::Requeue;
                    }
                    self.set_state(id, run, ItemState::Resolving);
                    let res =
                        match or_cancel(token, self.session.file_download(&item.file_id)).await {
                            None => return Exit::Cancelled,
                            Some(r) => r,
                        };
                    if self.note_api(&res) {
                        return Exit::Requeue;
                    }
                    match res {
                        Ok(d) => {
                            let wait =
                                Duration::from_secs(d.delay).min(self.tuning.max_download_delay);
                            if !wait.is_zero()
                                && or_cancel(token, tokio::time::sleep(wait)).await.is_none()
                            {
                                return Exit::Cancelled;
                            }
                            url = Some(d.download_url.clone());
                            d.download_url
                        }
                        Err(e) => return Exit::Failed(e.details),
                    }
                }
            };
            let segs = tri!(
                self.prepare_segments(&item, &part, reset, run, settings.connections_per_file)
                    .await
            );
            reset = false;
            self.set_state(id, run, ItemState::Downloading);
            let before = run.rt.committed();
            let params = TransferParams {
                http: self.http.clone(),
                limiter: self.limiter.clone(),
                url: u,
                part: part.clone(),
                segs: segs.clone(),
                received: run.rt.received.clone(),
                expected_size: item.size,
                cancel: token.clone(),
                checkpoint_every: self.tuning.checkpoint_interval,
            };
            let end = run_transfer(params, || self.persist(id, run)).await;
            self.persist(id, run);
            if run.rt.committed() > before {
                stalls = 0;
                url_refreshes = 0;
            }
            match end {
                TransferEnd::Done => break,
                TransferEnd::Cancelled => return Exit::Cancelled,
                TransferEnd::NoRange => {
                    restarts += 1;
                    if restarts > 3 {
                        return Exit::Failed(
                            "The server does not support resuming this download".into(),
                        );
                    }
                    item.single_conn = true;
                    let _ = self.db.set_single_conn(id, true);
                    reset = true;
                }
                TransferEnd::SizeChanged(t) => {
                    restarts += 1;
                    if restarts > 3 {
                        return Exit::Failed("The remote file keeps changing size".into());
                    }
                    if t > 0 {
                        item.size = t;
                        let _ = self.db.set_size(id, t);
                    }
                    // The file was replaced: the cached MD5 is stale. Refresh it
                    // (one call); if that fails, skip verification.
                    item.hash.clear();
                    if self.hold_blocks() {
                        let _ = self.db.reset_info(id);
                        return Exit::Requeue;
                    }
                    let res = match or_cancel(token, self.session.file_info(&item.file_id)).await {
                        None => return Exit::Cancelled,
                        Some(r) => r,
                    };
                    if matches!(&res, Err(e) if e.retryable()) {
                        if let Err(e) = &res {
                            self.api_failed(e);
                        }
                        // Ask again once the API is back; do not verify
                        // against the old file's hash.
                        let _ = self.db.reset_info(id);
                        return Exit::Requeue;
                    }
                    match res {
                        Ok(info) => {
                            let size = if info.size > 0 { info.size } else { item.size };
                            let name = if info.name.is_empty() {
                                item.name.clone()
                            } else {
                                info.name
                            };
                            item.hash = info.hash.trim().to_ascii_lowercase();
                            item.size = size;
                            let _ = self.db.set_info(id, &name, size, &item.hash);
                        }
                        Err(e) if e.is_session_error() => return Exit::Failed(e.details),
                        Err(_) => {
                            let _ = self.db.set_info(id, &item.name, item.size, "");
                        }
                    }
                    reset = true;
                }
                TransferEnd::UrlRejected(code) => {
                    url_refreshes += 1;
                    if url_refreshes > 3 {
                        return Exit::Failed(format!(
                            "Rapidgator rejected the download link (HTTP {code})"
                        ));
                    }
                    url = None;
                }
                TransferEnd::Retry(msg) => {
                    stalls += 1;
                    if stalls > max_stalls {
                        return Exit::Failed(msg);
                    }
                    if !self.backoff(token, stalls).await {
                        return Exit::Cancelled;
                    }
                }
                TransferEnd::Fatal(msg) => return Exit::Failed(msg),
            }
        }

        // ---- 4. join segments, verify, finalize
        if item.size == 0 {
            let total: u64 = run
                .rt
                .segs
                .lock()
                .unwrap()
                .iter()
                .map(|s| s.pos.load(Ordering::Relaxed))
                .sum();
            item.size = total;
            let _ = self.db.set_size(id, total);
        }
        self.set_state(id, run, ItemState::Verifying);
        let rows = self.segment_rows(run);
        if rows.len() > 1 {
            let flag = Arc::new(AtomicBool::new(false));
            let (db, p2, f2) = (self.db.clone(), part.clone(), flag.clone());
            let mut h = tokio::task::spawn_blocking(move || join_segments(&db, id, &p2, rows, &f2));
            let res = tokio::select! {
                _ = token.cancelled() => { flag.store(true, Ordering::Relaxed); let _ = h.await; self.reload_segments(id, run); return Exit::Cancelled; }
                r = &mut h => r,
            };
            self.reload_segments(id, run);
            match res {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => return Exit::Cancelled,
                Ok(Err(e)) => {
                    return Exit::Failed(format!("Cannot join the downloaded parts: {e}"))
                }
                Err(e) => return Exit::Failed(format!("Internal error: {e}")),
            }
        }
        let mut verified = false;
        if settings.verify_md5 && is_md5(&item.hash) {
            let flag = Arc::new(AtomicBool::new(false));
            let (p2, f2) = (part.clone(), flag.clone());
            let mut h = tokio::task::spawn_blocking(move || md5_file(&p2, &f2));
            let res = tokio::select! {
                _ = token.cancelled() => { flag.store(true, Ordering::Relaxed); let _ = h.await; return Exit::Cancelled; }
                r = &mut h => r,
            };
            let got = match res {
                Ok(Ok(Some(s))) => s,
                Ok(Ok(None)) => return Exit::Cancelled,
                Ok(Err(e)) => return Exit::Failed(format!("Cannot read downloaded file: {e}")),
                Err(e) => return Exit::Failed(format!("Internal error: {e}")),
            };
            if !got.eq_ignore_ascii_case(&item.hash) {
                let _ = std::fs::remove_file(&part);
                run.rt.segs.lock().unwrap().clear();
                let _ = self.db.clear_segments(id);
                let _ = self.db.set_downloaded(id, 0);
                run.rt.base_downloaded.store(0, Ordering::Relaxed);
                return Exit::Failed(format!(
                    "MD5 mismatch: expected {}, got {}. The corrupted file was deleted.",
                    item.hash.to_ascii_lowercase(),
                    got
                ));
            }
            verified = true;
        }
        let mut target = final_path.clone();
        if target.exists() {
            let _g = self.path_lock.lock().unwrap();
            target = self.unique_path(id, &final_path);
            let _ = self.db.set_final_path(id, Some(&target.to_string_lossy()));
        }
        if let Err(e) = tokio::fs::rename(&part, &target).await {
            return Exit::Failed(format!("Cannot move the finished file into place: {e}"));
        }
        run.rt.segs.lock().unwrap().clear();
        run.rt.base_downloaded.store(item.size, Ordering::Relaxed);
        let _ = self.db.clear_segments(id);
        let _ = self.db.set_downloaded(id, item.size);
        if verified {
            let _ = self.db.set_verified(id);
        }
        // Leftovers of an interrupted join.
        let (dir, name) = (part.parent().map(Path::to_path_buf), part.file_name());
        if let (Some(dir), Some(name)) = (dir, name) {
            let prefix = format!("{}.", name.to_string_lossy());
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.strip_prefix(&prefix)
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                    {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        let _ = self.db.set_state(id, ItemState::Completed, None);
        Exit::Completed
    }

    /// After a join the database holds the merged segments: make the runtime
    /// state match, or the next checkpoint would write the old ones back.
    fn reload_segments(&self, id: i64, run: &Running) {
        if let Ok(rows) = self.db.load_segments(id) {
            *run.rt.segs.lock().unwrap() = rows
                .iter()
                .map(|r| Arc::new(SegState::new(r.start, r.end, r.pos)))
                .collect();
        }
    }

    fn segment_rows(&self, run: &Running) -> Vec<SegRow> {
        run.rt
            .segs
            .lock()
            .unwrap()
            .iter()
            .map(|s| SegRow {
                start: s.start,
                end: s.end.load(Ordering::Relaxed),
                pos: s.pos.load(Ordering::Relaxed),
            })
            .collect()
    }

    async fn backoff(&self, token: &CancellationToken, attempt: u32) -> bool {
        let d = (self.tuning.net_backoff * 2u32.saturating_pow(attempt.saturating_sub(1)))
            .min(Duration::from_secs(30));
        or_cancel(token, tokio::time::sleep(d)).await.is_some()
    }

    async fn prepare_segments(
        &self,
        item: &ItemRow,
        part: &Path,
        reset: bool,
        run: &Running,
        conns: u32,
    ) -> Result<Vec<Arc<SegState>>> {
        let mut rows = if reset {
            vec![]
        } else {
            self.db.load_segments(item.id)?
        };
        let mut valid = !rows.is_empty() && segments_valid(&rows, item.size);
        if valid {
            for r in rows.iter().filter(|r| r.pos > 0) {
                let len = tokio::fs::metadata(seg_path(part, r.start))
                    .await
                    .map(|m| m.len())
                    .unwrap_or(0);
                if len < r.pos {
                    valid = false;
                }
            }
        }
        if !valid {
            rows = plan_segments(
                item.size,
                if item.single_conn { 1 } else { conns },
                self.tuning.min_segment_size,
            );
            // No full-size preallocation: every segment writes its own file
            // from offset 0 (see `seg_path`).
            remove_part_files(part);
            tokio::fs::File::create(part).await?;
            self.db.save_segments(item.id, &rows, 0)?;
        }
        let segs: Vec<Arc<SegState>> = rows
            .iter()
            .map(|r| Arc::new(SegState::new(r.start, r.end, r.pos)))
            .collect();
        *run.rt.segs.lock().unwrap() = segs.clone();
        Ok(segs)
    }

    // ----------------------------------------------------- progress

    async fn ticker(self: Arc<Self>) {
        let mut iv = tokio::time::interval(self.tuning.progress_interval);
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_t = Instant::now();
        let mut last_sent: HashMap<i64, (u64, u64, ItemState)> = HashMap::new();
        loop {
            tokio::select! {
                _ = self.root.cancelled() => break,
                _ = iv.tick() => {}
            }
            let now = Instant::now();
            let dt = now.duration_since(last_t).as_secs_f64().max(0.001);
            last_t = now;
            let snapshot: Vec<(i64, Arc<Running>)> = self
                .running
                .lock()
                .unwrap()
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect();
            let dirty: Vec<i64> = self.dirty.lock().unwrap().drain().collect();
            let mut items = Vec::new();
            let mut total = 0u64;
            let live: HashSet<i64> = snapshot.iter().map(|(k, _)| *k).collect();
            for (id, run) in &snapshot {
                let st = *run.rt.state.lock().unwrap();
                let speed = run.rt.update_speed(dt, st == ItemState::Downloading);
                total += speed;
                let cur = (run.rt.downloaded(), speed, st);
                if last_sent.get(id) != Some(&cur) {
                    last_sent.insert(*id, cur);
                    items.push(ProgressItem {
                        id: *id,
                        downloaded: cur.0,
                        speed: cur.1,
                        state: cur.2,
                    });
                }
            }
            for id in dirty {
                if live.contains(&id) {
                    continue;
                }
                match self.db.get_item(id) {
                    Ok(Some(row)) => {
                        let cur = (row.downloaded, 0, row.state);
                        if last_sent.get(&id) != Some(&cur) {
                            last_sent.insert(id, cur);
                            items.push(ProgressItem {
                                id,
                                downloaded: cur.0,
                                speed: 0,
                                state: cur.2,
                            });
                        }
                    }
                    _ => {
                        last_sent.remove(&id);
                    }
                }
            }
            if !items.is_empty() {
                self.events
                    .emit(CoreEvent::DownloadsProgress(ProgressEvent {
                        items,
                        total_speed: total,
                    }));
            }
        }
    }

    // ------------------------------------------------------ queries

    pub fn list_packages(&self) -> Result<Vec<DownloadPackage>> {
        let running: HashMap<i64, Arc<Running>> = self.running.lock().unwrap().clone();
        let mut by_pkg: HashMap<i64, Vec<DownloadItem>> = HashMap::new();
        for r in self.db.all_items()? {
            let (downloaded, speed) = match running.get(&r.id) {
                Some(run) => (run.rt.downloaded(), run.rt.current_speed()),
                None => (r.downloaded, 0),
            };
            by_pkg.entry(r.package_id).or_default().push(DownloadItem {
                id: r.id,
                package_id: r.package_id,
                file_id: r.file_id,
                url: r.url,
                name: r.name,
                relative_dir: r.relative_dir,
                size: r.size,
                downloaded,
                state: r.state,
                error: r.error,
                speed,
                verified: r.verified,
            });
        }
        Ok(self
            .db
            .list_packages()?
            .into_iter()
            .map(|p| DownloadPackage {
                id: p.id,
                name: p.name,
                dest_dir: p.dest_dir,
                created_at: p.created_at,
                has_password: p
                    .password
                    .as_deref()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false),
                extract_state: p.extract_state,
                extract_progress: p.extract_progress,
                extract_error: p.extract_error,
                items: by_pkg.remove(&p.id).unwrap_or_default(),
            })
            .collect())
    }

    // ------------------------------------------------------ commands

    fn running_of(&self, id: i64) -> Option<Arc<Running>> {
        self.running.lock().unwrap().get(&id).cloned()
    }

    async fn stop(&self, run: &Arc<Running>, reason: u8) {
        run.cancel(reason);
        if let Some(h) = run.take_handle() {
            let _ = h.await;
        }
    }

    pub async fn pause(self: &Arc<Self>, ids: &[i64]) -> Result<()> {
        // Queued items first, in one statement: when the running ones stop
        // and free their slots, the scheduler must find nothing of ours
        // left to start.
        self.db.pause_queued(ids)?;
        for _ in 0..3 {
            let runs: Vec<Arc<Running>> =
                ids.iter().filter_map(|id| self.running_of(*id)).collect();
            if runs.is_empty() {
                break;
            }
            for run in runs {
                self.stop(&run, REASON_PAUSE).await;
            }
            // A stopped worker may have put its item back in the queue.
            self.db.pause_queued(ids)?;
        }
        self.changed();
        Ok(())
    }

    pub async fn pause_all(self: &Arc<Self>) -> Result<()> {
        let ids: Vec<i64> = self
            .db
            .all_items()?
            .into_iter()
            .filter(|i| i.state.is_active() || i.state == ItemState::Queued)
            .map(|i| i.id)
            .collect();
        self.pause(&ids).await
    }

    /// Queues the items of `ids` that are in one of the `from` states.
    pub fn start_items(&self, ids: &[i64], from: &[ItemState]) -> Result<()> {
        self.db.transition_many(ids, from, ItemState::Queued)?;
        self.changed();
        self.schedule();
        Ok(())
    }

    /// Queues every paused and failed item and lifts an API hold.
    pub fn start_all(&self) -> Result<()> {
        let ids: Vec<i64> = self.db.all_items()?.into_iter().map(|i| i.id).collect();
        self.start_items(&ids, &[ItemState::Paused, ItemState::Failed])?;
        self.resume_api();
        Ok(())
    }

    pub async fn remove_items(self: &Arc<Self>, ids: &[i64], delete_files: bool) -> Result<()> {
        // Stop the queue from starting any of them while the running ones
        // are being stopped.
        self.db.pause_queued(ids)?;
        let mut pkgs = HashSet::new();
        for &id in ids {
            if let Some(run) = self.running_of(id) {
                self.stop(&run, REASON_REMOVE).await;
            }
            let Some(item) = self.db.get_item(id)? else {
                continue;
            };
            self.delete_item_files(&item, delete_files);
            self.db.delete_item(id)?;
            self.dirty.lock().unwrap().insert(id);
            pkgs.insert(item.package_id);
        }
        for pid in pkgs {
            let (total, _) = self.db.package_item_count(pid)?;
            if total == 0 {
                self.db.delete_package(pid)?;
            }
        }
        self.changed();
        self.schedule();
        Ok(())
    }

    pub async fn remove_packages(self: &Arc<Self>, ids: &[i64], delete_files: bool) -> Result<()> {
        let mut item_ids: Vec<i64> = vec![];
        for &pid in ids {
            item_ids.extend(self.db.items_of_package(pid)?.into_iter().map(|i| i.id));
        }
        // All items of all packages at once, so none is started on the way.
        self.remove_items(&item_ids, delete_files).await?;
        for &pid in ids {
            self.db.delete_package(pid)?;
        }
        self.changed();
        Ok(())
    }

    pub fn clear_completed(&self) -> Result<()> {
        for p in self.db.list_packages()? {
            let (total, done) = self.db.package_item_count(p.id)?;
            if total > 0 && total == done {
                self.db.delete_package(p.id)?;
            }
        }
        self.changed();
        Ok(())
    }

    /// The `.part` data of an unfinished item always goes; the finished
    /// file only when `delete_finished` is set.
    fn delete_item_files(&self, item: &ItemRow, delete_finished: bool) {
        let Some(fp) = &item.final_path else { return };
        let fp = PathBuf::from(fp);
        let dest = self
            .db
            .get_package(item.package_id)
            .ok()
            .flatten()
            .map(|p| PathBuf::from(p.dest_dir));
        let Some(dest) = dest else { return };
        if !is_within(&fp, &dest) {
            return;
        }
        remove_part_files(&part_path(&fp));
        if delete_finished && item.state == ItemState::Completed {
            let _ = std::fs::remove_file(&fp);
        }
    }

    pub async fn shutdown(&self) {
        self.extract_cancel.store(true, Ordering::Relaxed);
        self.root.cancel();
        let runs: Vec<Arc<Running>> = self.running.lock().unwrap().values().cloned().collect();
        for r in runs {
            if let Some(h) = r.take_handle() {
                let _ = h.await;
            }
        }
    }

    // --------------------------------------------------- extraction

    /// Detects archives among the package's downloaded files and extracts
    /// them in the background. Returns an error when nothing can be done.
    pub async fn start_extraction(self: &Arc<Self>, pid: i64) -> Result<()> {
        let Some(pkg) = self.db.get_package(pid)? else {
            return Err("Package not found".into());
        };
        let files: Vec<PathBuf> = self
            .db
            .items_of_package(pid)?
            .into_iter()
            .filter(|i| i.state == ItemState::Completed)
            .filter_map(|i| i.final_path.map(PathBuf::from))
            .filter(|p| p.exists())
            .collect();
        if files.is_empty() {
            return Err("This package has no downloaded files".into());
        }
        if !self.extracting.lock().unwrap().insert(pid) {
            return Err("Extraction is already running for this package".into());
        }
        let ex = self.extractor.clone();
        let sets = tokio::task::spawn_blocking(move || ex.find_sets(&files))
            .await
            .map_err(|e| CoreError(format!("Internal error: {e}")))?;
        if sets.is_empty() {
            self.extracting.lock().unwrap().remove(&pid);
            return Err("No archives found in this package".into());
        }
        let _ = self
            .db
            .set_extract(pid, ExtractState::Extracting, 0.0, None);
        self.emit_extract(pid, ExtractState::Extracting, 0.0, None, None);
        self.changed();

        let settings = self.settings();
        let mut passwords: Vec<String> = vec![];
        for p in pkg.password.iter().chain(settings.extract_passwords.iter()) {
            if !p.is_empty() && !passwords.contains(p) {
                passwords.push(p.clone());
            }
        }
        let opts = ExtractOptions {
            passwords,
            to_subfolder: settings.extract_to_subfolder,
            delete_archives: settings.delete_archives_after_extract,
        };
        let eng = self.clone();
        tokio::spawn(async move {
            let ex = eng.extractor.clone();
            let cancel = eng.extract_cancel.clone();
            let e2 = eng.clone();
            let res = tokio::task::spawn_blocking(move || {
                let total = sets.len();
                let mut errors: Vec<String> = vec![];
                let mut last_emit = Instant::now() - Duration::from_secs(1);
                for (i, set) in sets.iter().enumerate() {
                    let dest = set.volumes[0]
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    let name = set.volumes[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let mut cb = |p: crate::extract::ExtractProgress| {
                        if last_emit.elapsed() < Duration::from_millis(250) {
                            return;
                        }
                        last_emit = Instant::now();
                        let frac = (i as f64 + p.fraction.clamp(0.0, 1.0) as f64) / total as f64;
                        let _ = e2.db.set_extract(pid, ExtractState::Extracting, frac, None);
                        e2.emit_extract(
                            pid,
                            ExtractState::Extracting,
                            frac,
                            Some(p.current_file),
                            None,
                        );
                    };
                    if let Err(e) = ex.extract(set, &dest, &opts, &mut cb, &cancel) {
                        errors.push(format!("{name}: {e}"));
                    }
                }
                errors
            })
            .await;
            let errors = res.unwrap_or_else(|e| vec![format!("Internal error: {e}")]);
            if errors.is_empty() {
                let _ = eng.db.set_extract(pid, ExtractState::Done, 1.0, None);
                eng.emit_extract(pid, ExtractState::Done, 1.0, None, None);
            } else {
                let msg = errors.join("; ");
                let _ = eng
                    .db
                    .set_extract(pid, ExtractState::Failed, 0.0, Some(&msg));
                eng.emit_extract(pid, ExtractState::Failed, 0.0, None, Some(msg));
            }
            eng.extracting.lock().unwrap().remove(&pid);
            eng.changed();
        });
        Ok(())
    }

    fn emit_extract(
        &self,
        pid: i64,
        state: ExtractState,
        progress: f64,
        current: Option<String>,
        error: Option<String>,
    ) {
        self.events.emit(CoreEvent::ExtractProgress(ExtractEvent {
            package_id: pid,
            state,
            progress,
            current_file: current,
            error,
        }));
    }
}

/// Appends the segment files to the first one (the `.part` file), one at a
/// time, recording each merge in the database so an interrupted join resumes
/// where it stopped. `Ok(false)` when `stop` was raised.
fn join_segments(
    db: &Db,
    id: i64,
    part: &Path,
    mut rows: Vec<SegRow>,
    stop: &AtomicBool,
) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let bad = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
    if rows
        .iter()
        .any(|r| r.end == u64::MAX || r.pos < r.end - r.start)
    {
        return Err(bad("a segment is incomplete".into()));
    }
    let mut buf = vec![0u8; 1 << 20];
    while rows.len() > 1 {
        let head_len = rows[0].end - rows[0].start;
        let next = rows[1];
        let next_len = next.end - next.start;
        let src_path = seg_path(part, next.start);
        let mut src = std::fs::File::open(&src_path)?;
        if src.metadata()?.len() < next_len {
            return Err(bad(format!("{} is too short", src_path.display())));
        }
        let mut dst = std::fs::OpenOptions::new().write(true).open(part)?;
        // Drop whatever an interrupted join left behind.
        dst.set_len(head_len)?;
        dst.seek(SeekFrom::Start(head_len))?;
        let mut left = next_len;
        while left > 0 {
            if stop.load(Ordering::Relaxed) {
                dst.set_len(head_len)?;
                return Ok(false);
            }
            let want = left.min(buf.len() as u64) as usize;
            let n = src.read(&mut buf[..want])?;
            if n == 0 {
                return Err(bad(format!("{} ended early", src_path.display())));
            }
            dst.write_all(&buf[..n])?;
            left -= n as u64;
        }
        dst.sync_data()?;
        rows[0].end = next.end;
        rows[0].pos = rows[0].end - rows[0].start;
        rows.remove(1);
        let done: u64 = rows.iter().map(|r| r.pos).sum();
        db.save_segments(id, &rows, done)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        drop(src);
        let _ = std::fs::remove_file(&src_path);
    }
    let f = std::fs::OpenOptions::new().write(true).open(part)?;
    f.set_len(rows[0].end)?;
    Ok(true)
}

/// MD5 of a file; `None` when `stop` was raised.
fn md5_file(path: &Path, stop: &AtomicBool) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(Some(
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::NewItem;

    fn setup(dir: &Path, lens: &[u64]) -> (Db, i64, PathBuf, Vec<SegRow>, Vec<u8>) {
        let db = Db::open_memory().unwrap();
        let pid = db
            .insert_package(
                "p",
                "/x",
                None,
                0,
                &[NewItem {
                    file_id: "1".into(),
                    url: "u".into(),
                    name: "n".into(),
                    relative_dir: String::new(),
                    size: lens.iter().sum(),
                    hash: String::new(),
                }],
                ItemState::Queued,
            )
            .unwrap();
        let id = db.items_of_package(pid).unwrap()[0].id;
        let part = dir.join("n.part");
        let (mut rows, mut all, mut at) = (vec![], vec![], 0u64);
        for (i, l) in lens.iter().enumerate() {
            let bytes: Vec<u8> = (0..*l).map(|j| (i as u64 * 7 + j) as u8).collect();
            std::fs::write(seg_path(&part, at), &bytes).unwrap();
            all.extend(bytes);
            rows.push(SegRow {
                start: at,
                end: at + l,
                pos: *l,
            });
            at += l;
        }
        db.save_segments(id, &rows, at).unwrap();
        (db, id, part, rows, all)
    }

    #[test]
    fn join_concatenates_and_records_each_merge() {
        let d = tempfile::tempdir().unwrap();
        let (db, id, part, rows, all) = setup(d.path(), &[3_000_000, 2_000_000, 1_000_001]);
        let stop = AtomicBool::new(false);
        assert!(join_segments(&db, id, &part, rows, &stop).unwrap());
        assert_eq!(std::fs::read(&part).unwrap(), all);
        let mut names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["n.part"]);
        let saved = db.load_segments(id).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(
            (saved[0].start, saved[0].end, saved[0].pos),
            (0, 6_000_001, 6_000_001)
        );
    }

    #[test]
    fn interrupted_join_can_be_resumed() {
        let d = tempfile::tempdir().unwrap();
        let (db, id, part, rows, all) = setup(d.path(), &[1000, 1000, 1000]);
        // Stopped before anything is merged: nothing changes.
        let stop = AtomicBool::new(true);
        assert!(!join_segments(&db, id, &part, rows.clone(), &stop).unwrap());
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 1000);
        assert_eq!(db.load_segments(id).unwrap().len(), 3);
        // Garbage left by an interrupted append is dropped, then the join finishes.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&part)
            .unwrap();
        std::io::Write::write_all(&mut f, b"garbage-from-a-crash").unwrap();
        drop(f);
        let stop = AtomicBool::new(false);
        assert!(join_segments(&db, id, &part, rows, &stop).unwrap());
        assert_eq!(std::fs::read(&part).unwrap(), all);
        // A missing segment file is an error, not silent corruption.
        let (db, id, part, rows, _) = setup(d.path(), &[10, 10]);
        std::fs::remove_file(seg_path(&part, 10)).unwrap();
        assert!(join_segments(&db, id, &part, rows, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn collision_names_keep_archive_suffixes() {
        assert_eq!(split_name("x.part1.rar"), ("x".into(), ".part1.rar".into()));
        assert_eq!(
            split_name("X.PART12.RAR"),
            ("X".into(), ".PART12.RAR".into())
        );
        assert_eq!(split_name("x.7z.001"), ("x".into(), ".7z.001".into()));
        assert_eq!(split_name("a.b.tar.gz"), ("a.b".into(), ".tar.gz".into()));
        assert_eq!(split_name("photo.jpg"), ("photo".into(), ".jpg".into()));
        assert_eq!(split_name("noext"), ("noext".into(), String::new()));
        assert_eq!(
            split_name("日本語.zip.001"),
            ("日本語".into(), ".zip.001".into())
        );
        assert_eq!(counter_of("x (2).part1.rar", "x", ".part1.rar"), Some(2));
        assert_eq!(counter_of("x.part1.rar", "x", ".part1.rar"), None);
        assert!(is_volume_suffix(".part3.rar") && is_volume_suffix(".7z.002"));
        assert!(!is_volume_suffix(".tar.gz") && !is_volume_suffix(".rar"));
    }
}
