//! Page watches: link-list pages re-read on a schedule; new Rapidgator links
//! are checked through the API and queued as one package per check.

use crate::api::ApiError;
use crate::core::{Core, ExistIndex, Inner};
use crate::db::{SkippedRow, WatchRow};
use crate::links::ParsedLink;
use crate::pages::{fetch_page_as, PageContent, PageOutcome, Validators};
use crate::types::*;
use crate::util::now_secs;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

type R<T> = Result<T, String>;

/// Smallest check interval.
pub const MIN_INTERVAL_MINUTES: u32 = 15;
/// An offline link is looked at again after this long, not sooner.
const OFFLINE_RECHECK_SECS: i64 = 24 * 3600;
/// New links asked about in one check; the rest wait for the next checks.
pub const MAX_CANDIDATES_PER_CHECK: usize = 200;
/// A page with more Rapidgator links than this is reported, not checked.
pub const MAX_LINKS_PER_PAGE: usize = 2000;
/// Links per `check_link` request.
const BATCH: usize = 25;

/// Longest check interval: 366 days.
pub const MAX_INTERVAL_MINUTES: u32 = 527_040;
/// Links of a page that `add_watch` takes as already dealt with.
pub const MAX_SEEN_LINKS: usize = 5000;

/// The most a check is moved at random: a tenth of the interval, at most 30
/// minutes (a 366-day watch is not a month late).
const MAX_JITTER_SECS: i64 = 30 * 60;

fn next_time(now: i64, interval_minutes: u32) -> i64 {
    // (i64 throughout: even 527040 minutes are only 3.2e7 seconds)
    let span = interval_minutes.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES) as i64 * 60;
    now.saturating_add(span)
        .saturating_add(fastrand::i64(0..=(span / 10).min(MAX_JITTER_SECS)))
}

/// When the check after this one is due. A check that runs about when it was
/// scheduled goes on from the scheduled time, so the schedule keeps its
/// pace (no jitter is added again: it would add up over the years); an early
/// one (a manual check) leaves the schedule as it is; after a gap (the app was
/// off) the time is measured from now, with the small random shift.
fn next_after_check(now: i64, interval_minutes: u32, scheduled: i64) -> i64 {
    let span = interval_minutes.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES) as i64 * 60;
    let slack = (span / 2).min(6 * 3600);
    if scheduled > now {
        scheduled
    } else if scheduled > 0 && now - scheduled <= slack {
        scheduled.saturating_add(span)
    } else {
        next_time(now, interval_minutes)
    }
}

fn check_interval(minutes: u32) -> R<()> {
    if minutes < MIN_INTERVAL_MINUTES {
        return Err(format!(
            "The check interval must be at least {MIN_INTERVAL_MINUTES} minutes"
        ));
    }
    if minutes > MAX_INTERVAL_MINUTES {
        return Err(format!(
            "The check interval must be at most {MAX_INTERVAL_MINUTES} minutes (366 days)"
        ));
    }
    Ok(())
}

/// A name for the packages of a watch: trimmed, empty is none.
fn clean_package_name(name: Option<String>) -> Option<String> {
    name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
}

fn clean_password(p: Option<String>) -> Option<String> {
    p.map(|p| p.trim().to_string()).filter(|p| !p.is_empty())
}

fn parse_page_url(url: &str) -> R<String> {
    let u =
        url::Url::parse(url.trim()).map_err(|_| "This is not a valid web address".to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err("Only http and https addresses can be watched".into());
    }
    Ok(u.to_string())
}

/// Starts the scheduler. It holds the core only weakly, so dropping the
/// last handle stops it.
pub(crate) fn start(inner: &Arc<Inner>, tick: Duration) {
    // After a restart overdue watches do not all fire at once.
    let now = now_secs();
    if let Ok(rows) = inner.db.list_watches() {
        for w in rows
            .into_iter()
            .filter(|w| w.enabled && w.next_check_at < now)
        {
            let _ = inner.db.update_watch_settings(
                w.id,
                &w.dest_dir,
                w.interval_minutes,
                true,
                now + fastrand::i64(10..=120),
            );
        }
    }
    let weak = Arc::downgrade(inner);
    let token = inner.engine.root.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tokio::time::sleep(tick) => {}
            }
            let Some(inner) = weak.upgrade() else { break };
            let core = Core { inner };
            core.watch_tick().await;
        }
    });
}

struct Processed {
    /// Every candidate got an answer; the page's validators may be kept.
    complete: bool,
}

impl Core {
    fn watch_dto(&self, w: &WatchRow) -> WatchPage {
        let known = self
            .inner
            .db
            .watch_links(w.id)
            .map(|m| m.len() as u32)
            .unwrap_or(0);
        WatchPage {
            id: w.id,
            url: w.url.clone(),
            title: w.title.clone(),
            interval_minutes: w.interval_minutes,
            dest_dir: w.dest_dir.clone(),
            enabled: w.enabled,
            last_checked_at: w.last_checked_at,
            last_added_at: w.last_added_at,
            last_error: w.last_error.clone(),
            known_links: known,
            added_links: w.added_links,
            skipped_links: self
                .inner
                .db
                .watch_count_status(w.id, "skipped")
                .unwrap_or(0),
            package_name: w.package_name.clone(),
            package_subfolder: w.package_subfolder,
            password: w.password.clone(),
        }
    }

    fn watch_event(&self) {
        self.emit(CoreEvent::WatchesChanged);
    }

    pub fn list_watches(&self) -> R<Vec<WatchPage>> {
        Ok(self
            .inner
            .db
            .list_watches()?
            .iter()
            .map(|w| self.watch_dto(w))
            .collect())
    }

    pub async fn add_watch(
        &self,
        url: &str,
        dest_dir: &str,
        interval_minutes: u32,
        download_existing: bool,
    ) -> R<WatchPage> {
        self.add_watch_for(
            url,
            dest_dir,
            interval_minutes,
            download_existing,
            WatchOptions::default(),
            false,
        )
        .await
    }

    /// `restricted`: for a remote controller. The watch is marked, and its
    /// page is read at public addresses only, now and on every later check.
    pub async fn add_watch_for(
        &self,
        url: &str,
        dest_dir: &str,
        interval_minutes: u32,
        download_existing: bool,
        opts: WatchOptions,
        restricted: bool,
    ) -> R<WatchPage> {
        let url = parse_page_url(url)?;
        check_interval(interval_minutes)?;
        // Cutting the list would make the watch download the rest later.
        if opts
            .seen_links
            .as_ref()
            .is_some_and(|s| s.len() > MAX_SEEN_LINKS)
        {
            return Err(format!(
                "Too many links to mark as seen (more than {MAX_SEEN_LINKS})"
            ));
        }
        let dest = crate::core::norm_dest(dest_dir)?;
        let _g = self.inner.watch_lock.lock().await;
        if self.inner.db.list_watches()?.iter().any(|w| w.url == url) {
            return Err("This page is already being watched".into());
        }
        let package_name = clean_package_name(opts.package_name.clone());
        let password = clean_password(opts.password.clone());
        let package_subfolder = opts
            .package_subfolder
            .unwrap_or_else(|| self.inner.engine.settings().package_subfolder);
        let page = match fetch_page_as(&self.inner.pages, &url, None, restricted).await {
            Ok(PageOutcome::Page(p)) => p,
            Ok(PageOutcome::NotModified) => return Err("The page could not be read".into()),
            Err(e) => return Err(format!("The page could not be read: {e}")),
        };
        let now = now_secs();
        // What the user dealt with in the add dialog is seen, whatever it
        // is: never queued, never held, never judged again. The watch and its
        // seen links are written together.
        let mut seen: Vec<(String, &str)> = vec![];
        for u in opts.seen_links.iter().flatten() {
            for l in crate::links::extract_links(u) {
                if let ParsedLink::File { id, .. } = l {
                    seen.push((format!("f:{id}"), "seen"));
                }
            }
        }
        let id = self.inner.db.insert_watch_with_seen(
            &url,
            &page.title,
            interval_minutes,
            &dest,
            next_time(now, interval_minutes),
            restricted,
            package_name.as_deref(),
            package_subfolder,
            password.as_deref(),
            &seen,
            now,
        )?;
        let row = self
            .inner
            .db
            .get_watch(id)?
            .ok_or("The watch could not be saved")?;
        match self
            .watch_process(
                &row,
                Some(&page),
                // (with the links the user dealt with, the rest is new)
                opts.seen_links.is_none() && !download_existing,
                false,
            )
            .await
        {
            Ok(done) => {
                let v = done
                    .complete
                    .then_some((page.etag.as_deref(), page.last_modified.as_deref()));
                self.inner.db.set_watch_checked(
                    id,
                    now,
                    Some(&page.title),
                    None,
                    v,
                    next_time(now, interval_minutes),
                )?;
            }
            Err(e) => {
                // Nothing was marked as seen: the next check tries again.
                self.inner.db.set_watch_checked(
                    id,
                    now,
                    Some(&page.title),
                    Some(&e),
                    None,
                    next_time(now, interval_minutes),
                )?;
            }
        }
        self.watch_event();
        let row = self.inner.db.get_watch(id)?.ok_or("The watch vanished")?;
        Ok(self.watch_dto(&row))
    }

    pub async fn update_watch(
        &self,
        id: i64,
        dest_dir: &str,
        interval_minutes: u32,
        enabled: bool,
    ) -> R<WatchPage> {
        self.update_watch_for(
            id,
            dest_dir,
            interval_minutes,
            enabled,
            WatchPackageUpdate::default(),
            false,
        )
        .await
    }

    /// `restricted`: for a remote controller; the watch is marked from now on
    /// (a mark is never taken off by a later change of the owner).
    pub async fn update_watch_for(
        &self,
        id: i64,
        dest_dir: &str,
        interval_minutes: u32,
        enabled: bool,
        upd: WatchPackageUpdate,
        restricted: bool,
    ) -> R<WatchPage> {
        check_interval(interval_minutes)?;
        let dest = crate::core::norm_dest(dest_dir)?;
        let _g = self.inner.watch_lock.lock().await;
        let w = self
            .inner
            .db
            .get_watch(id)?
            .ok_or("This watch no longer exists")?;
        let now = now_secs();
        let earliest = w
            .last_checked_at
            .map(|t| t + interval_minutes as i64 * 60)
            .unwrap_or(now)
            .max(now);
        let next = if enabled && (!w.enabled || interval_minutes != w.interval_minutes) {
            earliest + fastrand::i64(0..=60)
        } else {
            w.next_check_at
        };
        self.inner
            .db
            .update_watch_settings(id, &dest, interval_minutes, enabled, next)?;
        if upd.package_name.is_some() || upd.package_subfolder.is_some() || upd.password.is_some() {
            let name = match upd.package_name {
                Some(n) => clean_package_name(n),
                None => w.package_name.clone(),
            };
            let password = match upd.password {
                Some(p) => clean_password(p),
                None => w.password.clone(),
            };
            self.inner.db.set_watch_package(
                id,
                name.as_deref(),
                upd.package_subfolder.unwrap_or(w.package_subfolder),
                password.as_deref(),
            )?;
        }
        if restricted {
            self.inner.db.set_watch_restricted(id)?;
        }
        self.watch_event();
        let w = self.inner.db.get_watch(id)?.ok_or("The watch vanished")?;
        Ok(self.watch_dto(&w))
    }

    pub async fn remove_watch(&self, id: i64) -> R<()> {
        let _g = self.inner.watch_lock.lock().await;
        self.inner.db.delete_watch(id)?;
        self.watch_event();
        Ok(())
    }

    /// Reads the page now. A page that cannot be read is reported in the
    /// returned watch's `lastError`.
    pub async fn check_watch_now(&self, id: i64) -> R<WatchPage> {
        self.watch_check(id).await?;
        let w = self
            .inner
            .db
            .get_watch(id)?
            .ok_or("This watch no longer exists")?;
        Ok(self.watch_dto(&w))
    }

    /// Test hook: makes a watch due at the next scheduler tick.
    #[doc(hidden)]
    pub fn debug_make_watch_due(&self, id: i64) -> R<()> {
        let w = self.inner.db.get_watch(id)?.ok_or("no such watch")?;
        self.inner
            .db
            .update_watch_settings(id, &w.dest_dir, w.interval_minutes, w.enabled, 0)?;
        Ok(())
    }

    async fn watch_tick(&self) {
        let now = now_secs();
        let due: Vec<i64> = self
            .inner
            .db
            .list_watches()
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.enabled && w.next_check_at <= now)
            .map(|w| w.id)
            .collect();
        for id in due {
            let _ = self.watch_check(id).await;
        }
    }

    /// One check of one enabled watch. `Err` only when the check could not
    /// even start; read errors land in `lastError`.
    async fn watch_check(&self, id: i64) -> R<()> {
        let _g = self.inner.watch_lock.lock().await;
        let w = self
            .inner
            .db
            .get_watch(id)?
            .ok_or("This watch no longer exists")?;
        if !w.enabled {
            return Err("This watch is switched off. Switch it on to check the page.".into());
        }
        let db = &self.inner.db;
        let now = now_secs();
        let next = next_after_check(now, w.interval_minutes, w.next_check_at);
        let validators = Validators {
            etag: w.etag.clone(),
            last_modified: w.last_modified.clone(),
        };
        let have = validators.etag.is_some() || validators.last_modified.is_some();
        let outcome = fetch_page_as(
            &self.inner.pages,
            &w.url,
            have.then_some(&validators),
            w.restricted,
        )
        .await;
        match outcome {
            Err(e) => db.set_watch_checked(id, now, None, Some(&e), None, next)?,
            Ok(PageOutcome::NotModified) => {
                // The page is the same, but "the book exists" can change:
                // held-back links are judged again.
                match self.watch_process(&w, None, false, true).await {
                    Ok(_) => db.set_watch_checked(id, now, None, None, None, next)?,
                    Err(e) => db.set_watch_checked(id, now, None, Some(&e), None, next)?,
                }
            }
            Ok(PageOutcome::Page(p)) => match self.watch_process(&w, Some(&p), false, true).await {
                Ok(done) => {
                    if done.complete {
                        db.set_watch_checked(
                            id,
                            now,
                            Some(&p.title),
                            None,
                            Some((p.etag.as_deref(), p.last_modified.as_deref())),
                            next,
                        )?;
                    } else {
                        // Some links could not be answered: read the page
                        // again next time instead of getting a 304.
                        db.set_watch_checked(id, now, Some(&p.title), None, None, next)?;
                        db.clear_watch_validators(id)?;
                    }
                }
                Err(e) => {
                    db.set_watch_checked(id, now, Some(&p.title), Some(&e), None, next)?;
                    db.clear_watch_validators(id)?;
                }
            },
        }
        self.watch_event();
        Ok(())
    }

    /// Finds the links not seen before and handles them. `record_only`
    /// remembers them without asking the API or queueing anything. Without
    /// `page` (the page did not change) only the held-back links are judged
    /// again.
    ///
    /// Every batch of answers is recorded and queued as soon as it arrived,
    /// so an outage part-way never throws away what was already answered.
    async fn watch_process(
        &self,
        w: &WatchRow,
        page: Option<&PageContent>,
        record_only: bool,
        announce: bool,
    ) -> R<Processed> {
        let mut progress = Progress::default();
        let res = self
            .watch_process_inner(w, page, record_only, &mut progress)
            .await;
        // (`add_watch` reports its first check in what it returns)
        if announce && progress.added > 0 {
            self.emit(CoreEvent::WatchesAdded(WatchesAddedEvent {
                watch_id: w.id,
                title: page
                    .map(|p| p.title.clone())
                    .unwrap_or_else(|| w.title.clone()),
                count: progress.added,
                skipped: progress.skipped,
            }));
        }
        res
    }

    async fn watch_process_inner(
        &self,
        w: &WatchRow,
        page: Option<&PageContent>,
        record_only: bool,
        progress: &mut Progress,
    ) -> R<Processed> {
        let now = now_secs();
        let db = &self.inner.db;
        let known = db.watch_links(w.id)?;
        let settings = self.inner.engine.settings();
        let mut seen_ids = HashSet::new();
        let mut files: Vec<(String, String, Option<String>)> = vec![];
        if let Some(page) = page {
            for l in &page.links {
                if let ParsedLink::File { id, url, name } = l {
                    if seen_ids.insert(id.clone()) {
                        files.push((id.clone(), url.clone(), name.clone()));
                    }
                }
            }
            if files.len() > MAX_LINKS_PER_PAGE {
                return Err(format!(
                    "This page lists {} Rapidgator links, more than the {MAX_LINKS_PER_PAGE} a watch handles. It is not checked; watch a page with fewer links.",
                    files.len()
                ));
            }
        }
        let mut idx = ExistIndex::default();

        // ---- 1. links held back earlier: is the book still there?
        if !record_only {
            self.rejudge_skipped(w, page, &seen_ids, &settings, &mut idx, progress, now)
                .await?;
        }

        // ---- 2. links not seen before
        let candidates: Vec<&(String, String, Option<String>)> = files
            .iter()
            .filter(|(id, _, _)| match known.get(&format!("f:{id}")) {
                None => true,
                Some((status, at)) => status == "offline" && now - at >= OFFLINE_RECHECK_SECS,
            })
            .collect();
        if candidates.is_empty() {
            return Ok(Processed { complete: true });
        }
        if record_only {
            let entries: Vec<(String, &str)> = candidates
                .iter()
                .map(|(id, _, _)| (format!("f:{id}"), "seen"))
                .collect();
            db.upsert_watch_links(w.id, &entries, now)?;
            return Ok(Processed { complete: true });
        }
        if self.inner.engine.hold_blocks() {
            return Err(
                "Rapidgator cannot be asked right now (the API is on hold); the new links are checked again at the next interval"
                    .into(),
            );
        }
        let carried = candidates.len() > MAX_CANDIDATES_PER_CHECK;
        let candidates = &candidates[..candidates.len().min(MAX_CANDIDATES_PER_CHECK)];
        let api_err = |e: ApiError| {
            if e.is_session_error() {
                format!("Not signed in to Rapidgator: {}", e.details)
            } else {
                format!("Rapidgator could not be asked: {}", e.details)
            }
        };
        let mut unanswered = false;
        for (n, chunk) in candidates.chunks(BATCH).enumerate() {
            if n > 0 {
                tokio::time::sleep(self.inner.engine.tuning.watch_batch_pause).await;
            }
            let urls: Vec<String> = chunk.iter().map(|(_, u, _)| u.clone()).collect();
            let entries = self
                .inner
                .session
                .check_link(&urls)
                .await
                .map_err(api_err)?;
            let mut online: Vec<CheckedLink> = vec![];
            let mut rec: Vec<(String, &str)> = vec![];
            for (i, (id, url, hint)) in chunk.iter().enumerate() {
                let hit = entries
                    .iter()
                    .find(|e| &e.url == url || e.url.contains(id.as_str()))
                    .or_else(|| (entries.len() == chunk.len()).then(|| &entries[i]));
                let status = hit.map(|e| match e.status.trim().to_ascii_uppercase().as_str() {
                    "ACCESS" => LinkStatus::Online,
                    "NO ACCESS" => LinkStatus::Offline,
                    _ => LinkStatus::Unknown,
                });
                match (hit, status) {
                    (Some(_), Some(LinkStatus::Offline)) => {
                        rec.push((format!("f:{id}"), "offline"));
                    }
                    (Some(e), Some(LinkStatus::Online)) => online.push(CheckedLink {
                        url: url.clone(),
                        file_id: id.clone(),
                        name: e.filename.clone().or_else(|| hint.clone()),
                        size: e.size.filter(|s| *s >= 0).map(|s| s as u64),
                        status: LinkStatus::Online,
                        relative_dir: String::new(),
                        error: None,
                        source_url: Some(w.url.clone()),
                        title_key: None,
                        exists_locally: false,
                        duplicate_of: None,
                    }),
                    _ => unanswered = true,
                }
            }
            self.annotate_with(&mut idx, &mut online, Some(&w.dest_dir))
                .await;
            let mut to_queue: Vec<NewLink> = vec![];
            let mut held: Vec<(SkippedRow, Option<Stand>)> = vec![];
            let pending = progress
                .pending
                .get_or_insert_with(|| self.pending_signatures())
                .clone();
            if progress.completed.is_none() {
                progress.completed = Some(self.completed_signatures().await);
            }
            let completed = progress.completed.clone().unwrap_or_default();
            for l in &online {
                let sig = self.link_signature(l, &settings);
                // the copy on its way that stands in for this link (a
                // duplicate), and, for what is held, any copy that does
                let way = sig
                    .as_ref()
                    .and_then(|s| stand_on_its_way(&progress.kept, &pending, s));
                let stand = way.clone().or_else(|| {
                    sig.as_ref()
                        .and_then(|s| completed.get(s).map(|i| Stand::Item(*i)))
                });
                let dup = l.duplicate_of.is_some() || way.is_some();
                if (settings.skip_existing && l.exists_locally) || dup {
                    progress.skipped += 1;
                    held.push((
                        SkippedRow {
                            file_id: l.file_id.clone(),
                            url: l.url.clone(),
                            name: l.name.clone(),
                            size: l.size,
                            stand_in: None,
                        },
                        stand,
                    ));
                } else {
                    if let Some(s) = sig {
                        progress.kept.insert(s, l.file_id.clone());
                    }
                    rec.push((format!("f:{}", l.file_id), "queued"));
                    to_queue.push(new_link(l, &w.url));
                }
            }
            // Queue first, record after: a crash in between asks again
            // (a duplicate at worst) instead of losing the link.
            self.queue_links(w, page, progress, to_queue).await?;
            db.upsert_watch_links(w.id, &rec, now)?;
            let held: Vec<SkippedRow> = held
                .into_iter()
                .map(|(mut r, st)| {
                    r.stand_in = self.resolve_stand(st);
                    r
                })
                .collect();
            db.watch_set_skipped(w.id, &held, now)?;
        }
        Ok(Processed {
            complete: !unanswered && !carried,
        })
    }

    /// Judges the held-back links again (a local test, no API call) and
    /// queues those whose book is no longer there. With the page at hand,
    /// links it no longer lists are forgotten.
    #[allow(clippy::too_many_arguments)]
    async fn rejudge_skipped(
        &self,
        w: &WatchRow,
        page: Option<&PageContent>,
        on_page: &HashSet<String>,
        settings: &Settings,
        idx: &mut ExistIndex,
        progress: &mut Progress,
        now: i64,
    ) -> R<()> {
        let db = &self.inner.db;
        let skipped = db.watch_skipped(w.id)?;
        if skipped.is_empty() {
            return Ok(());
        }
        let (keep, gone): (Vec<SkippedRow>, Vec<SkippedRow>) = skipped
            .into_iter()
            .partition(|r| page.is_none() || on_page.contains(&r.file_id));
        if !gone.is_empty() {
            let keys: Vec<String> = gone.iter().map(|r| format!("f:{}", r.file_id)).collect();
            db.watch_forget(w.id, &keys)?;
        }
        if keep.is_empty() {
            return Ok(());
        }
        // A duplicate is held as long as the copy that stands in for it is
        // there (queued, running, or finished with its file), whatever that
        // copy is called by now.
        let ids: Vec<i64> = keep.iter().filter_map(|r| r.stand_in).collect();
        let standing = self.standing_items(ids, settings.clone()).await;
        let keep: Vec<SkippedRow> = keep
            .into_iter()
            .filter(|r| !r.stand_in.is_some_and(|id| standing.contains(&id)))
            .collect();
        if keep.is_empty() {
            return Ok(());
        }
        let mut links: Vec<CheckedLink> = keep
            .iter()
            .map(|r| CheckedLink {
                url: r.url.clone(),
                file_id: r.file_id.clone(),
                name: r.name.clone(),
                size: r.size,
                status: LinkStatus::Online,
                relative_dir: String::new(),
                error: None,
                source_url: Some(w.url.clone()),
                title_key: None,
                exists_locally: false,
                duplicate_of: None,
            })
            .collect();
        self.annotate_with(idx, &mut links, Some(&w.dest_dir)).await;
        // Still held: the book is there, or another copy of it is already
        // queued (a held link is released only when nothing stands in for it).
        let pending = progress
            .pending
            .get_or_insert_with(|| self.pending_signatures())
            .clone();
        if progress.completed.is_none() {
            progress.completed = Some(self.completed_signatures().await);
        }
        let completed = progress.completed.clone().unwrap_or_default();
        let mut released: Vec<&CheckedLink> = vec![];
        // links that stay held, with the copy that stands in for each
        let mut reheld: Vec<(SkippedRow, Option<Stand>)> = vec![];
        let held_row = |l: &CheckedLink| SkippedRow {
            file_id: l.file_id.clone(),
            url: l.url.clone(),
            name: l.name.clone(),
            size: l.size,
            stand_in: None,
        };
        for l in &links {
            let sig = self.link_signature(l, settings);
            let way = sig
                .as_ref()
                .and_then(|s| stand_on_its_way(&progress.kept, &pending, s));
            let stand = way.clone().or_else(|| {
                sig.as_ref()
                    .and_then(|s| completed.get(s).map(|i| Stand::Item(*i)))
            });
            if settings.skip_existing && l.exists_locally {
                // (held because the volume is there: behind the finished
                // item that has it, when there is one)
                reheld.push((held_row(l), stand));
                continue;
            }
            if l.duplicate_of.is_some() || way.is_some() {
                reheld.push((held_row(l), stand));
                continue;
            }
            if let Some(s) = sig {
                progress.kept.insert(s, l.file_id.clone());
            }
            released.push(l);
        }
        if !released.is_empty() {
            let to_queue: Vec<NewLink> = released.iter().map(|l| new_link(l, &w.url)).collect();
            self.queue_links(w, page, progress, to_queue).await?;
            let rec: Vec<(String, &str)> = released
                .iter()
                .map(|l| (format!("f:{}", l.file_id), "queued"))
                .collect();
            db.upsert_watch_links(w.id, &rec, now)?;
        }
        // (after queueing: a link held behind a copy queued just now points
        // at that copy's item)
        let reheld: Vec<SkippedRow> = reheld
            .into_iter()
            .filter_map(|(mut r, st)| {
                r.stand_in = self.resolve_stand(st);
                r.stand_in.map(|_| r)
            })
            .collect();
        if !reheld.is_empty() {
            db.watch_set_skipped(w.id, &reheld, now)?;
        }
        Ok(())
    }

    /// The duplicate signature of a link (`None` with the setting off, or for
    /// a name that is not a clear volume of a clear title).
    pub(crate) fn link_signature(
        &self,
        l: &CheckedLink,
        settings: &Settings,
    ) -> Option<crate::titlekey::DupSig> {
        if !settings.skip_duplicate_volumes {
            return None;
        }
        l.title_key
            .as_ref()
            .and_then(crate::titlekey::duplicate_signature)
    }

    /// Signatures of the volumes in the download list that are still on their
    /// way (queued or running), with the item; a paused or failed one stands
    /// in for nothing.
    pub(crate) fn pending_signatures(&self) -> crate::titlekey::DupIndex<i64> {
        let mut out = crate::titlekey::DupIndex::default();
        for i in self.inner.db.all_items().unwrap_or_default() {
            // (a finished one whose file is there counts as existing)
            if !matches!(
                i.state,
                ItemState::Queued
                    | ItemState::Resolving
                    | ItemState::Downloading
                    | ItemState::Verifying
            ) {
                continue;
            }
            if let Some(sig) = crate::titlekey::title_key(&i.name)
                .and_then(|k| crate::titlekey::duplicate_signature(&k))
            {
                out.insert(sig, i.id);
            }
        }
        out
    }

    /// Signatures of the finished downloads whose file is still there, with
    /// the item. The existence checks run off the async threads (the files may
    /// be on a share that does not answer), all in one blocking call.
    pub(crate) async fn completed_signatures(&self) -> crate::titlekey::DupIndex<i64> {
        let db = self.inner.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = crate::titlekey::DupIndex::default();
            for i in db.all_items().unwrap_or_default() {
                if i.state != ItemState::Completed
                    || !i
                        .final_path
                        .as_deref()
                        .is_some_and(|p| std::path::Path::new(p).exists())
                {
                    continue;
                }
                if let Some(sig) = crate::titlekey::title_key(&i.name)
                    .and_then(|k| crate::titlekey::duplicate_signature(&k))
                {
                    out.insert(sig, i.id);
                }
            }
            out
        })
        .await
        .unwrap_or_default()
    }

    /// The item behind a stand-in, once the links of the batch are queued.
    fn resolve_stand(&self, st: Option<Stand>) -> Option<i64> {
        match st? {
            Stand::Item(id) => Some(id),
            Stand::File(f) => self.inner.db.item_id_by_file(&f).ok().flatten(),
        }
    }

    /// Which of these items still stand in for a held link (see
    /// [`stand_holds`]); one blocking call for all of them.
    async fn standing_items(&self, ids: Vec<i64>, settings: Settings) -> HashSet<i64> {
        if ids.is_empty() {
            return HashSet::new();
        }
        let db = self.inner.db.clone();
        tokio::task::spawn_blocking(move || {
            ids.into_iter()
                .filter(|id| {
                    let Ok(Some(it)) = db.get_item(*id) else {
                        return false;
                    };
                    let there = it.state == ItemState::Completed
                        && it
                            .final_path
                            .as_deref()
                            .is_some_and(|p| std::path::Path::new(p).exists());
                    stand_holds(it.state, there, &settings)
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Adds links to this check's package (created on first use).
    async fn queue_links(
        &self,
        w: &WatchRow,
        page: Option<&PageContent>,
        progress: &mut Progress,
        links: Vec<NewLink>,
    ) -> R<()> {
        if links.is_empty() {
            return Ok(());
        }
        let count = links.len() as u32;
        match progress.package {
            Some(pid) => self.append_package_links(pid, links)?,
            None => {
                let settings = self.inner.engine.settings();
                let host = url::Url::parse(&w.url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| "Page".into());
                let (title, clean) = match page {
                    Some(p) => (p.title.clone(), p.clean_title.clone()),
                    None => (w.title.clone(), crate::titlekey::clean_title(&w.title)),
                };
                // The watch's own name when it has one: every check's package
                // then has it, and with the folder on lands in the same folder.
                let name = if let Some(n) = &w.package_name {
                    n.clone()
                } else if settings.package_name_from_page_title && !clean.is_empty() {
                    clean
                } else if !title.is_empty() {
                    title
                } else {
                    host
                };
                let pid = self
                    .add_package(
                        name,
                        w.dest_dir.clone(),
                        w.password.clone(),
                        links,
                        true,
                        w.package_subfolder,
                    )
                    .await?;
                progress.package = Some(pid);
            }
        }
        progress.added += count;
        self.inner.db.add_watch_added(w.id, count, now_secs())?;
        Ok(())
    }
}

#[derive(Default)]
struct Progress {
    /// This check's package, once one was needed.
    package: Option<i64>,
    added: u32,
    /// Links held back in this check (existing, or a duplicate volume).
    skipped: u32,
    /// Duplicate signatures of the links queued in this check (with the
    /// link's file id): the first of a group is kept, the others are held.
    kept: crate::titlekey::DupIndex<String>,
    /// Duplicate signatures of what is in the download list already.
    pending: Option<crate::titlekey::DupIndex<i64>>,
    /// The same for finished downloads whose file is there.
    completed: Option<crate::titlekey::DupIndex<i64>>,
}

/// Does an item still stand in for a link held behind it? One that is queued
/// or running does while duplicates are skipped; a finished one with its file
/// there does while both existing files and duplicates are skipped. With the
/// setting that justifies the hold off, the link is judged by name as if it
/// had no stand-in (which, with the settings off, queues it).
fn stand_holds(state: ItemState, file_there: bool, s: &Settings) -> bool {
    match state {
        ItemState::Queued
        | ItemState::Resolving
        | ItemState::Downloading
        | ItemState::Verifying => s.skip_duplicate_volumes,
        ItemState::Completed => file_there && s.skip_duplicate_volumes && s.skip_existing,
        ItemState::Paused | ItemState::Failed => false,
    }
}

/// The copy of a volume that is on its way: queued in this check, or in the
/// list (queued or running).
pub(crate) fn stand_on_its_way(
    kept: &crate::titlekey::DupIndex<String>,
    pending: &crate::titlekey::DupIndex<i64>,
    sig: &crate::titlekey::DupSig,
) -> Option<Stand> {
    kept.get(sig)
        .map(|f| Stand::File(f.clone()))
        .or_else(|| pending.get(sig).map(|i| Stand::Item(*i)))
}

/// What stands in for a duplicate link: an item of the list, or the link of
/// this check that was just queued (its item exists after queueing).
#[derive(Clone)]
pub(crate) enum Stand {
    Item(i64),
    File(String),
}

pub(crate) fn new_link(l: &CheckedLink, source: &str) -> NewLink {
    NewLink {
        url: l.url.clone(),
        file_id: l.file_id.clone(),
        name: l.name.clone(),
        size: l.size,
        relative_dir: String::new(),
        source_url: Some(source.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_366_day_schedule_keeps_its_pace_and_does_not_drift() {
        let span = 527_040i64 * 60;
        let t0 = next_time(1_800_000_000, 527_040);
        assert!(t0 >= 1_800_000_000 + span && t0 <= 1_800_000_000 + span + MAX_JITTER_SECS);
        // Eight checks, each run some minutes after its time.
        let mut t = t0;
        for k in 1..=8i64 {
            let late = fastrand::i64(0..=600);
            t = next_after_check(t + late, 527_040, t);
            assert_eq!(t, t0 + k * span, "check {k}");
        }
        // A manual check long before its time leaves the schedule alone.
        assert_eq!(next_after_check(t - 86_400 * 30, 527_040, t), t);
        // After a long gap: from now, with at most the capped shift.
        let now = t + 86_400 * 100;
        let n = next_after_check(now, 527_040, t);
        assert!(n >= now + span && n <= now + span + MAX_JITTER_SECS);
        // A watch never scheduled (0) is measured from now.
        let n = next_after_check(1_000, 15, 0);
        assert!((1_900..=1_990).contains(&n));
        // Short intervals: jitter stays a tenth.
        for _ in 0..50 {
            let n = next_time(0, 60);
            assert!((3600..=3600 + 360).contains(&n));
        }
    }

    #[test]
    fn long_intervals_do_not_overflow() {
        for m in [15u32, 60, 527_040, 600_000, u32::MAX] {
            for _ in 0..50 {
                let t = next_time(1_800_000_000, m);
                let span = m.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES) as i64 * 60;
                assert!(
                    t >= 1_800_000_000 + span
                        && t <= 1_800_000_000 + span + (span / 10).min(MAX_JITTER_SECS)
                );
            }
        }
        assert_eq!(next_time(i64::MAX, 15), i64::MAX);
        assert!(check_interval(527_040).is_ok() && check_interval(527_041).is_err());
        assert!(check_interval(15).is_ok() && check_interval(14).is_err());
    }

    #[test]
    fn a_stand_in_holds_only_while_its_setting_is_on() {
        let mut s = Settings::with_defaults("/d".into());
        let all = [
            (ItemState::Queued, false),
            (ItemState::Downloading, false),
            (ItemState::Completed, true),
            (ItemState::Completed, false),
            (ItemState::Paused, true),
            (ItemState::Failed, true),
        ];
        let held = |s: &Settings| -> Vec<bool> {
            all.iter()
                .map(|(st, there)| stand_holds(*st, *there, s))
                .collect()
        };
        assert_eq!(held(&s), vec![true, true, true, false, false, false]);
        s.skip_duplicate_volumes = false;
        assert_eq!(held(&s), vec![false; 6]);
        s.skip_duplicate_volumes = true;
        s.skip_existing = false;
        // a queued or running keeper is a duplicate matter alone
        assert_eq!(held(&s), vec![true, true, false, false, false, false]);
    }
}
