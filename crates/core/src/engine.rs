//! Download engine: scheduler, per-item workers, progress, extraction.

use crate::ai::AiHub;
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
    /// Base delay between tries of a failed AI request (doubles).
    pub ai_retry_base: Duration,
    /// Longest wait honoured from an AI provider's `retry-after`.
    pub ai_max_retry_wait: Duration,
    /// How often the watch scheduler looks for due watches.
    pub watch_tick: Duration,
    /// Move AI-renamed files by copy even on the same file system (tests).
    pub ai_force_copy: bool,
    /// Pause between two `check_link` batches of one watch check.
    pub watch_batch_pause: Duration,
    /// Test hook: simulated crashes inside the AI move.
    #[doc(hidden)]
    pub ai_fault: Option<crate::ai::mover::Fault>,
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
            ai_retry_base: Duration::from_secs(2),
            ai_max_retry_wait: Duration::from_secs(60),
            watch_tick: Duration::from_secs(30),
            ai_force_copy: false,
            watch_batch_pause: Duration::from_millis(500),
            ai_fault: None,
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
    /// Progress of the join / MD5 phase (`verifying`): bytes done of bytes
    /// to process. While it runs, `downloaded()` reports this fraction of
    /// the file size, so the UI shows a moving bar instead of a frozen one.
    verify_done: Arc<AtomicU64>,
    verify_total: AtomicU64,
    verify_size: AtomicU64,
}

impl ItemRuntime {
    fn downloaded(&self) -> u64 {
        let total = self.verify_total.load(Ordering::Relaxed);
        if total > 0 && *self.state.lock().unwrap() == ItemState::Verifying {
            let done = self.verify_done.load(Ordering::Relaxed).min(total);
            let size = self.verify_size.load(Ordering::Relaxed);
            return (size as u128 * done as u128 / total as u128) as u64;
        }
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
    /// Test hook ([`Fault`](crate::ai::mover::Fault)): the process "died" here.
    /// Nothing more is written, as after a kill.
    Crashed,
}

/// What a retryable API failure means for the item that saw it.
#[derive(PartialEq, Eq, Debug)]
enum Verdict {
    Ok,
    /// The queue is on hold: put the item back.
    Hold,
    /// The API is up and answers for other files, but not for this one
    /// (again): the item fails.
    ItemFailed,
}

/// API health as the queue sees it. A failed request (after the client's own
/// three tries) puts the whole queue on hold; when the backoff is over a
/// single item probes the API (a different one each time, so one file the
/// API keeps failing on cannot block the rest), and only a success releases
/// the others.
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
    /// Items whose API call failed during the current hold. They are not
    /// probed again while other candidates remain.
    probe_failed: HashSet<i64>,
    /// Items that failed a probe and then saw the API answer for another
    /// item. Their next retryable failure is theirs, not the API's.
    suspects: HashSet<i64>,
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
    pub(crate) extractor: Arc<dyn Extractor>,
    pub(crate) ai: AiHub,
    running: Mutex<HashMap<i64, Arc<Running>>>,
    notify: Notify,
    dirty: Mutex<HashSet<i64>>,
    extracting: Mutex<HashSet<i64>>,
    pub(crate) path_lock: Mutex<()>,
    gate: Mutex<Gate>,
    /// The runtime everything runs on. Commands that are plain functions
    /// (the shell calls some of them from a thread with no runtime) spawn
    /// through this, never through `tokio::spawn`.
    pub(crate) rt: tokio::runtime::Handle,
    /// Archives auto-extraction has taken on, so none is extracted twice.
    auto_started: Mutex<HashSet<(i64, PathBuf)>>,
    /// Files whose auto-extraction waits for the one running now.
    extract_queue: Mutex<HashMap<i64, Vec<PathBuf>>>,
    /// A simulated crash happened (tests): nothing is written any more.
    halted: AtomicBool,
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
pub(crate) fn split_name(name: &str) -> (String, String) {
    crate::util::split_suffix(name)
}

/// Suffixes that belong to a multi-volume set (as opposed to `.tar.gz`).
fn is_volume_suffix(suffix: &str) -> bool {
    let l = suffix.to_ascii_lowercase();
    compound_suffix().is_match(&l) && !l.starts_with(".tar.")
}

/// The counter in `base (n)suffix`, if `name` has that shape.
pub(crate) fn counter_of(name: &str, base: &str, suffix: &str) -> Option<u32> {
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

/// The segments the download will really use: the stored ones while they
/// are valid, otherwise a fresh plan from the current settings.
fn effective_plan(
    stored: Vec<SegRow>,
    size: u64,
    single_conn: bool,
    conns: u32,
    min_seg: u64,
) -> Vec<SegRow> {
    if segments_valid(&stored, size) {
        stored
    } else {
        plan_segments(size, if single_conn { 1 } else { conns }, min_seg)
    }
}

/// Extra disk space the join of a segment plan needs at its peak: a segment
/// is copied onto the first one while its own file still exists, so the
/// largest segment other than the first is present twice. 0 for one segment.
fn join_extra(rows: &[SegRow]) -> u64 {
    rows.iter()
        .skip(1)
        .map(|r| r.end.saturating_sub(r.start))
        .max()
        .unwrap_or(0)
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
        ai: AiHub,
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
            ai,
            running: Mutex::new(HashMap::new()),
            notify: Notify::new(),
            dirty: Mutex::new(HashSet::new()),
            extracting: Mutex::new(HashSet::new()),
            path_lock: Mutex::new(()),
            rt: tokio::runtime::Handle::current(),
            auto_started: Mutex::new(HashSet::new()),
            extract_queue: Mutex::new(HashMap::new()),
            halted: AtomicBool::new(false),
            gate: Mutex::new(Gate {
                verified: false,
                held: false,
                until: Instant::now(),
                retry_at: 0,
                message: None,
                step: 0,
                probe: None,
                probe_failed: HashSet::new(),
                suspects: HashSet::new(),
            }),
        });
        e.apply_settings(settings);
        e
    }

    pub fn start(self: &Arc<Self>) {
        let a = self.clone();
        self.rt.spawn(async move { a.scheduler_loop().await });
        let b = self.clone();
        self.rt.spawn(async move { b.ticker().await });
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

    /// Nothing is queued or running: a hold has nothing to hold back.
    fn idle(&self) -> bool {
        self.running.lock().unwrap().is_empty()
            && self.db.queued_ids(1).map(|v| v.is_empty()).unwrap_or(false)
    }

    fn status_of(g: &Gate, idle: bool) -> ApiStatus {
        let held = g.held && !idle;
        let waiting = held && Instant::now() < g.until;
        ApiStatus {
            available: !held,
            message: if held { g.message.clone() } else { None },
            retry_at: waiting.then_some(g.retry_at),
        }
    }

    pub fn api_status(&self) -> ApiStatus {
        // Not under the gate lock: `idle` takes other locks.
        let idle = self.idle();
        let g = self.gate.lock().unwrap();
        Self::status_of(&g, idle)
    }

    fn emit_status(&self) {
        self.events.emit(CoreEvent::ApiStatus(self.api_status()));
    }

    /// No API request may be made right now.
    pub(crate) fn hold_blocks(&self) -> bool {
        let g = self.gate.lock().unwrap();
        g.held && Instant::now() < g.until
    }

    /// An API call of item `id` got an answer (a definitive error counts as
    /// an answer). The API is up: the hold ends, and the items that failed
    /// their probe meanwhile become suspects (see [`Gate::suspects`]).
    fn api_ok(&self, id: i64) {
        let was_held = {
            let mut g = self.gate.lock().unwrap();
            g.suspects.remove(&id);
            g.probe_failed.remove(&id);
            if g.verified && !g.held {
                return;
            }
            let was = g.held;
            g.verified = true;
            g.held = false;
            g.step = 0;
            g.probe = None;
            g.message = None;
            let failed: Vec<i64> = g.probe_failed.drain().collect();
            g.suspects.extend(failed);
            was
        };
        if was_held {
            self.emit_status();
        }
        self.schedule();
    }

    /// An API call of item `id` failed with a retryable error even after the
    /// client's three tries.
    fn api_failed(self: &Arc<Self>, id: i64, e: &ApiError) -> Verdict {
        let delay = {
            let mut g = self.gate.lock().unwrap();
            if g.verified && g.suspects.remove(&id) {
                return Verdict::ItemFailed;
            }
            g.probe_failed.insert(id);
            if g.held && Instant::now() < g.until {
                // Several workers saw the same outage: count it once.
                return Verdict::Hold;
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
        self.rt.spawn(async move {
            tokio::select! {
                _ = eng.root.cancelled() => {}
                _ = tokio::time::sleep(delay) => {
                    // Probing starts now: the retry time has passed.
                    eng.session.forget_login_failure();
                    eng.emit_status();
                    eng.schedule();
                }
            }
        });
        Verdict::Hold
    }

    /// Looks at the outcome of item `id`'s API call.
    fn note_api<T>(self: &Arc<Self>, id: i64, r: &std::result::Result<T, ApiError>) -> Verdict {
        match r {
            Err(e) if e.retryable() => self.api_failed(id, e),
            _ => {
                self.api_ok(id);
                Verdict::Ok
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
        self.session.forget_login_failure();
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
        // A hold with nothing queued or running holds nothing back (the
        // user paused or removed everything): drop it.
        if self.idle() {
            let cleared = {
                let mut g = self.gate.lock().unwrap();
                let was = g.held;
                if was {
                    g.held = false;
                    g.step = 0;
                    g.probe = None;
                    g.message = None;
                }
                g.probe_failed.clear();
                g.suspects.clear();
                was
            };
            if cleared {
                self.session.forget_login_failure();
                self.emit_status();
            }
            return;
        }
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
            let extra = if probe_only {
                self.gate.lock().unwrap().probe_failed.len()
            } else {
                0
            };
            let mut ids = match self.db.queued_ids(max + running.len() + extra) {
                Ok(i) => i,
                Err(_) => return,
            };
            if probe_only {
                // Probe with an item that has not failed a probe during this
                // hold; when every candidate has, start the round again.
                let mut g = self.gate.lock().unwrap();
                let fresh: Vec<i64> = ids
                    .iter()
                    .copied()
                    .filter(|i| !g.probe_failed.contains(i) && !running.contains_key(i))
                    .collect();
                if fresh.is_empty() {
                    g.probe_failed.clear();
                } else {
                    ids = fresh;
                }
            }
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
                        verify_done: Arc::new(AtomicU64::new(0)),
                        verify_total: AtomicU64::new(0),
                        verify_size: AtomicU64::new(0),
                    }),
                    handle: Mutex::new(None),
                });
                running.insert(id, run.clone());
                let eng = self.clone();
                let r2 = run.clone();
                let h = self.rt.spawn(async move {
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

    /// A test can make the process "die" at a named point of a download
    /// (`Tuning::ai_fault`, names `engine:...`); from then on nothing is
    /// written, as after a kill. Never true in production.
    fn crash_point(&self, point: &str) -> bool {
        let hit = self
            .tuning
            .ai_fault
            .as_ref()
            .is_some_and(|f| f.crash_at(point));
        if hit {
            self.halted.store(true, Ordering::SeqCst);
        }
        hit
    }

    #[doc(hidden)]
    pub fn debug_halted(&self) -> bool {
        self.halted.load(Ordering::SeqCst)
    }

    fn set_state(&self, id: i64, run: &Running, st: ItemState) {
        if self.halted.load(Ordering::SeqCst) {
            return;
        }
        *run.rt.state.lock().unwrap() = st;
        let _ = self.db.set_state(id, st, None);
        self.changed();
    }

    /// Persists the committed segment offsets of a running item.
    fn persist(&self, id: i64, run: &Running) {
        if self.halted.load(Ordering::SeqCst) {
            return;
        }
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
        if matches!(exit, Exit::Crashed) {
            return;
        }
        let item = self.db.get_item(id).ok().flatten();
        {
            let mut g = self.gate.lock().unwrap();
            if g.probe == Some(id) {
                g.probe = None;
            }
        }
        match exit {
            Exit::Completed | Exit::Crashed => {}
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
                let ai_pending = self
                    .db
                    .get_item(id)
                    .ok()
                    .flatten()
                    .map(|i| i.ai_state == AiState::Pending)
                    .unwrap_or(false);
                if ai_pending {
                    self.ai_kick(id);
                }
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
            let fut: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
                let _ = e.start_extraction_inner(pid, true, None).await;
            });
            self.rt.spawn(fut);
        }
    }

    /// Starts an automatic extraction of `files` on the runtime (a function
    /// of its own so the futures do not contain each other).
    fn extract_later(self: &Arc<Self>, pid: i64, files: Vec<PathBuf>) {
        let e = self.clone();
        let fut: std::pin::Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            let _ = e.start_extraction_inner(pid, true, Some(files)).await;
        });
        self.rt.spawn(fut);
    }

    /// Files that left the AI step as ordinary files (not a book of images,
    /// or the AI was switched off) are extracted like any other download of
    /// their package, once the package is complete.
    pub(crate) fn auto_extract_released(self: &Arc<Self>, pid: i64, files: Vec<PathBuf>) {
        if !self.settings().auto_extract {
            return;
        }
        let Ok((total, done)) = self.db.package_item_count(pid) else {
            return;
        };
        if total == 0 || total != done {
            // `after_completed` will take them with the rest.
            return;
        }
        self.extract_later(pid, files);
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
                let verdict = match &res {
                    Err(e) if e.retryable() => self.api_failed(id, e),
                    _ => Verdict::Ok,
                };
                match res {
                    Ok(info) => {
                        // (a name the user chose is kept)
                        let name = if info.name.is_empty() || item.name_locked {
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
                    Err(_) if verdict == Verdict::Hold => return Exit::Requeue,
                    Err(e) if verdict == Verdict::ItemFailed => return Exit::Failed(e.details),
                    // A definitive answer (e.g. unknown file): go on without a hash.
                    Err(_) => {}
                }
            }
            tri!(self.db.set_info_done(id));
            item.info_done = true;
        }

        // ---- 2. target path, disk space
        // The real name may differ from the hint the item was added with:
        // decide again, as long as nothing was written yet.
        if item.final_path.is_none() {
            let plan = crate::plan::plan_item(
                &self.settings(),
                &pkg.name,
                Path::new(&pkg.dest_dir),
                pkg.subfolder,
                &item.name,
                &item.relative_dir,
                item.source_url.as_deref(),
            );
            if plan.dest_dir != item.dest_dir
                || plan.ai_state != item.ai_state
                || plan.relative_dir != item.relative_dir
            {
                tri!(self
                    .db
                    .set_plan(id, &plan.dest_dir, &plan.relative_dir, plan.ai_state));
                item.dest_dir = plan.dest_dir;
                item.relative_dir = plan.relative_dir;
                item.ai_state = plan.ai_state;
            }
        }
        let dest = if item.dest_dir.is_empty() {
            PathBuf::from(&pkg.dest_dir)
        } else {
            PathBuf::from(&item.dest_dir)
        };
        let had_path = item.final_path.is_some();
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
        // The app stopped after the finished file was moved into place and
        // before the item was recorded as completed: the file is there and
        // whole (the database says every byte was here before the move), so
        // it is taken, not downloaded again next to itself as `name (1)`.
        // A file of another size is not taken: it is never overwritten (the
        // download goes to a numbered name, as for any file in the way).
        if had_path
            && item.size > 0
            && item.downloaded == item.size
            && !part.exists()
            && std::fs::metadata(&final_path)
                .map(|m| m.is_file() && m.len() == item.size)
                .unwrap_or(false)
        {
            // (pieces of an interrupted join, if any)
            remove_part_files(&part);
            run.rt.segs.lock().unwrap().clear();
            run.rt.base_downloaded.store(item.size, Ordering::Relaxed);
            let _ = self.db.clear_segments(id);
            self.forget_auto_started(item.package_id, Some(&final_path.to_string_lossy()));
            let _ = self.db.set_state(id, ItemState::Completed, None);
            return Exit::Completed;
        }
        let settings = self.settings();
        if item.size > 0 {
            let mut need = item.size.saturating_sub(item.downloaded.min(item.size));
            // The plan the download will really use: the stored segments if
            // they are still valid, else a fresh one from the current setting.
            let plan = effective_plan(
                self.db.load_segments(id).unwrap_or_default(),
                item.size,
                item.single_conn,
                settings.connections_per_file,
                self.tuning.min_segment_size,
            );
            let extra = join_extra(&plan);
            need += extra;
            if let Some(dir) = final_path.parent() {
                if let Ok(free) = fs4::available_space(dir) {
                    if free < need {
                        let join_note = if extra > 0 {
                            format!(
                                " This includes {} of extra room that joining the {} parts needs; with 1 connection per file (Settings) no extra space is needed.",
                                fmt_bytes(extra),
                                plan.len()
                            )
                        } else {
                            String::new()
                        };
                        return Exit::Failed(format!(
                            "Not enough free disk space: {} needed, {} available.{join_note}",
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
        // Everything is downloaded already (the item was paused or the app
        // stopped while joining or verifying): no new link, no transfer.
        let already_complete = self.segments_complete(id, item.size, &part);
        if already_complete {
            self.reload_segments(id, run);
        }
        loop {
            if token.is_cancelled() {
                return Exit::Cancelled;
            }
            if already_complete {
                break;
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
                    match (self.note_api(id, &res), &res) {
                        (Verdict::Hold, _) => return Exit::Requeue,
                        (Verdict::ItemFailed, Err(e)) => return Exit::Failed(e.details.clone()),
                        _ => {}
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
                    if let Err(e) = &res {
                        if e.retryable() {
                            // Ask again once the API is back; do not verify
                            // against the old file's hash.
                            let _ = self.db.reset_info(id);
                            return match self.api_failed(id, e) {
                                Verdict::ItemFailed => Exit::Failed(e.details.clone()),
                                _ => Exit::Requeue,
                            };
                        }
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
        let rows = self.segment_rows(run);
        let will_md5 = settings.verify_md5 && is_md5(&item.hash);
        let join_bytes: u64 = rows.iter().skip(1).map(|r| r.end - r.start).sum();
        run.rt.verify_done.store(0, Ordering::Relaxed);
        run.rt.verify_size.store(item.size, Ordering::Relaxed);
        run.rt.verify_total.store(
            join_bytes + if will_md5 { item.size } else { 0 },
            Ordering::Relaxed,
        );
        self.set_state(id, run, ItemState::Verifying);
        if rows.len() > 1 {
            let flag = Arc::new(AtomicBool::new(false));
            let (db, p2, f2, pr) = (
                self.db.clone(),
                part.clone(),
                flag.clone(),
                run.rt.verify_done.clone(),
            );
            let mut h =
                tokio::task::spawn_blocking(move || join_segments(&db, id, &p2, rows, &f2, &pr));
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
        // A file of the wrong length is never reported complete, whatever the
        // MD5 setting says.
        if item.size > 0 {
            let len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            if len != item.size {
                self.discard_download(id, run, &part);
                return Exit::Failed(format!(
                    "The downloaded file has the wrong size ({len} of {} bytes). It was deleted; start it again.",
                    item.size
                ));
            }
        }
        let mut verified = false;
        if will_md5 {
            let flag = Arc::new(AtomicBool::new(false));
            let (p2, f2, pr) = (part.clone(), flag.clone(), run.rt.verify_done.clone());
            let mut h = tokio::task::spawn_blocking(move || md5_file(&p2, &f2, &pr));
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
                self.discard_download(id, run, &part);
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
        // The database says "every byte is here, verified" before the file
        // moves: a stop right after the move is then recognised on restart.
        let _ = self.db.set_downloaded(id, item.size);
        if verified {
            let _ = self.db.set_verified(id);
        }
        if let Err(e) = tokio::fs::rename(&part, &target).await {
            return Exit::Failed(format!("Cannot move the finished file into place: {e}"));
        }
        if self.crash_point("engine:after_rename") {
            return Exit::Crashed;
        }
        run.rt.segs.lock().unwrap().clear();
        run.rt.base_downloaded.store(item.size, Ordering::Relaxed);
        let _ = self.db.clear_segments(id);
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
        // A new completion is a new file: whatever was extracted from an
        // earlier file of this name is not this one.
        if let Ok(Some(row)) = self.db.get_item(id) {
            self.forget_auto_started(row.package_id, row.final_path.as_deref());
        }
        if self.crash_point("engine:before_completed") {
            return Exit::Crashed;
        }
        let _ = self.db.set_state(id, ItemState::Completed, None);
        Exit::Completed
    }

    /// Is the package being extracted right now?
    pub(crate) fn is_extracting(&self, pid: i64) -> bool {
        self.extracting.lock().unwrap().contains(&pid)
    }

    /// Drops the "already extracted" memory of one archive path (or, with no
    /// path, of the whole package).
    fn forget_auto_started(&self, pid: i64, path: Option<&str>) {
        let mut set = self.auto_started.lock().unwrap();
        match path {
            Some(p) => {
                let p = PathBuf::from(p);
                set.retain(|(q, f)| !(*q == pid && *f == p));
            }
            None => set.retain(|(q, _)| *q != pid),
        }
    }

    /// Throws away a finished-but-wrong download so a retry starts clean.
    fn discard_download(&self, id: i64, run: &Running, part: &Path) {
        remove_part_files(part);
        run.rt.segs.lock().unwrap().clear();
        let _ = self.db.clear_segments(id);
        let _ = self.db.set_downloaded(id, 0);
        run.rt.base_downloaded.store(0, Ordering::Relaxed);
    }

    /// True when the stored segment plan is complete and its files are all
    /// there (also after a join that was cut short).
    fn segments_complete(&self, id: i64, size: u64, part: &Path) -> bool {
        if size == 0 {
            return false;
        }
        let Ok(rows) = self.db.load_segments(id) else {
            return false;
        };
        segments_valid(&rows, size)
            && rows.iter().all(|r| {
                r.pos == r.end - r.start
                    && std::fs::metadata(seg_path(part, r.start))
                        .map(|m| m.len() >= r.pos)
                        .unwrap_or(false)
            })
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
                ai_state: r.ai_state,
                ai_error: r.ai_error,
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
        self.schedule();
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
            self.forget_auto_started(item.package_id, item.final_path.as_deref());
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
            self.forget_auto_started(pid, None);
            self.db.delete_package(pid)?;
        }
        self.changed();
        Ok(())
    }

    /// Removes the finished packages. One that still has a file in the AI
    /// step (waiting, running or failed) stays: its file is in the AI folder
    /// and the list entry is the only way to retry or resolve it.
    pub fn clear_completed(&self) -> Result<()> {
        for p in self.db.list_packages()? {
            let (total, done) = self.db.package_item_count(p.id)?;
            if total > 0 && total == done && !self.db.package_ai_open(p.id)? {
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
        let dest = if item.dest_dir.is_empty() {
            self.db
                .get_package(item.package_id)
                .ok()
                .flatten()
                .map(|p| PathBuf::from(p.dest_dir))
        } else {
            Some(PathBuf::from(&item.dest_dir))
        };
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
        self.start_extraction_inner(pid, false, None).await
    }

    /// `auto`: files held for AI renaming are left alone, and an archive
    /// that automatic extraction already took on is not extracted again.
    /// `only` limits the files looked at.
    async fn start_extraction_inner(
        self: &Arc<Self>,
        pid: i64,
        auto: bool,
        only: Option<Vec<PathBuf>>,
    ) -> Result<()> {
        let Some(pkg) = self.db.get_package(pid)? else {
            return Err("Package not found".into());
        };
        let files: Vec<PathBuf> = match only {
            Some(f) => f.into_iter().filter(|p| p.exists()).collect(),
            None => self
                .db
                .items_of_package(pid)?
                .into_iter()
                .filter(|i| i.state == ItemState::Completed)
                .filter(|i| !auto || i.ai_state == AiState::None)
                .filter_map(|i| i.final_path.map(PathBuf::from))
                .filter(|p| p.exists())
                .collect(),
        };
        if files.is_empty() {
            return Err("This package has no downloaded files".into());
        }
        if !self.extracting.lock().unwrap().insert(pid) {
            if auto {
                // Taken up when the running extraction is over.
                self.extract_queue
                    .lock()
                    .unwrap()
                    .entry(pid)
                    .or_default()
                    .extend(files);
                return Ok(());
            }
            return Err("Extraction is already running for this package".into());
        }
        let ex = self.extractor.clone();
        let mut sets = tokio::task::spawn_blocking(move || ex.find_sets(&files))
            .await
            .map_err(|e| CoreError(format!("Internal error: {e}")))?;
        if auto {
            let mut started = self.auto_started.lock().unwrap();
            sets.retain(|s| started.insert((pid, s.volumes[0].clone())));
        }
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
        self.rt.spawn(async move {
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
            let queued = eng.extract_queue.lock().unwrap().remove(&pid);
            if let Some(files) = queued {
                eng.extract_later(pid, files);
            }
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
    progress: &AtomicU64,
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
        // `set_len` below would zero-extend a `.part` that is too short and
        // turn missing data into silent zeros.
        if dst.metadata()?.len() < head_len {
            return Err(bad(format!(
                "{} is shorter than the {head_len} bytes it must hold",
                part.display()
            )));
        }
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
            progress.fetch_add(n as u64, Ordering::Relaxed);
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
    if f.metadata()?.len() < rows[0].end {
        return Err(bad(format!(
            "{} is shorter than the {} bytes it must hold",
            part.display(),
            rows[0].end
        )));
    }
    f.set_len(rows[0].end)?;
    Ok(true)
}

/// MD5 of a file; `None` when `stop` was raised.
fn md5_file(
    path: &Path,
    stop: &AtomicBool,
    progress: &AtomicU64,
) -> std::io::Result<Option<String>> {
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
        progress.fetch_add(n as u64, Ordering::Relaxed);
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
                false,
                &[NewItem {
                    file_id: "1".into(),
                    url: "u".into(),
                    name: "n".into(),
                    relative_dir: String::new(),
                    size: lens.iter().sum(),
                    hash: String::new(),
                    source_url: None,
                    dest_dir: String::new(),
                    ai_state: AiState::None,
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
        assert!(join_segments(&db, id, &part, rows, &stop, &AtomicU64::new(0)).unwrap());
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
        assert!(!join_segments(&db, id, &part, rows.clone(), &stop, &AtomicU64::new(0)).unwrap());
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
        assert!(join_segments(&db, id, &part, rows, &stop, &AtomicU64::new(0)).unwrap());
        assert_eq!(std::fs::read(&part).unwrap(), all);
        // A missing segment file is an error, not silent corruption.
        let (db, id, part, rows, _) = setup(d.path(), &[10, 10]);
        std::fs::remove_file(seg_path(&part, 10)).unwrap();
        assert!(join_segments(
            &db,
            id,
            &part,
            rows,
            &AtomicBool::new(false),
            &AtomicU64::new(0)
        )
        .is_err());
    }

    #[test]
    fn free_space_estimate_follows_the_stored_plan() {
        let mb = 1 << 20;
        // Fresh plans: 1 connection needs nothing extra, n connections one segment.
        assert_eq!(join_extra(&plan_segments(100 * mb, 1, mb)), 0);
        assert_eq!(join_extra(&plan_segments(100 * mb, 2, mb)), 50 * mb);
        assert_eq!(join_extra(&plan_segments(100 * mb, 4, mb)), 25 * mb);
        // A stored 2-segment plan wins over a setting of 8 connections ...
        let stored = plan_segments(100 * mb, 2, mb);
        let plan = effective_plan(stored.clone(), 100 * mb, false, 8, mb);
        assert_eq!(plan, stored);
        assert_eq!(join_extra(&plan), 50 * mb);
        // ... and a stored single segment means no extra space, whatever the setting.
        let plan = effective_plan(plan_segments(100 * mb, 1, mb), 100 * mb, false, 8, mb);
        assert_eq!(join_extra(&plan), 0);
        // An invalid stored plan (wrong size) is replaced by the settings.
        let plan = effective_plan(plan_segments(10 * mb, 2, mb), 100 * mb, false, 4, mb);
        assert_eq!(join_extra(&plan), 25 * mb);
        assert_eq!(join_extra(&plan_segments(0, 4, mb)), 0);
    }

    #[test]
    fn join_refuses_a_part_that_is_too_short_and_never_zero_extends() {
        let d = tempfile::tempdir().unwrap();
        let (db, id, part, rows, _) = setup(d.path(), &[1000, 1000]);
        // The first segment lost its tail: the join must fail, not pad with zeros.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&part)
            .unwrap()
            .set_len(400)
            .unwrap();
        let stop = AtomicBool::new(false);
        let err = join_segments(&db, id, &part, rows, &stop, &AtomicU64::new(0)).unwrap_err();
        assert!(err.to_string().contains("shorter"), "{err}");
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 400);
        assert_eq!(db.load_segments(id).unwrap().len(), 2);
        // Already joined in the database but the file is short: also an error.
        let (db, id, part, _, _) = setup(d.path(), &[1000]);
        let rows = vec![SegRow {
            start: 0,
            end: 1000,
            pos: 1000,
        }];
        std::fs::OpenOptions::new()
            .write(true)
            .open(&part)
            .unwrap()
            .set_len(10)
            .unwrap();
        assert!(join_segments(&db, id, &part, rows, &stop, &AtomicU64::new(0)).is_err());
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 10);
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
