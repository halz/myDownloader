//! Page watches: link-list pages re-read on a schedule; new Rapidgator links
//! are checked through the API and queued as one package per check.

use crate::api::ApiError;
use crate::core::{Core, Inner};
use crate::db::WatchRow;
use crate::links::ParsedLink;
use crate::pages::{fetch_page, PageContent, PageOutcome, Validators};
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

fn next_time(now: i64, interval_minutes: u32) -> i64 {
    let span = interval_minutes.max(MIN_INTERVAL_MINUTES) as i64 * 60;
    now + span + fastrand::i64(0..=span / 10)
}

fn check_interval(minutes: u32) -> R<()> {
    if minutes < MIN_INTERVAL_MINUTES {
        return Err(format!(
            "The check interval must be at least {MIN_INTERVAL_MINUTES} minutes"
        ));
    }
    Ok(())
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
        let url = parse_page_url(url)?;
        check_interval(interval_minutes)?;
        let dest = crate::core::norm_dest(dest_dir)?;
        let _g = self.inner.watch_lock.lock().await;
        if self.inner.db.list_watches()?.iter().any(|w| w.url == url) {
            return Err("This page is already being watched".into());
        }
        let page = match fetch_page(&self.inner.pages, &url, None).await {
            Ok(PageOutcome::Page(p)) => p,
            Ok(PageOutcome::NotModified) => return Err("The page could not be read".into()),
            Err(e) => return Err(format!("The page could not be read: {e}")),
        };
        let now = now_secs();
        let id = self.inner.db.insert_watch(
            &url,
            &page.title,
            interval_minutes,
            &dest,
            next_time(now, interval_minutes),
        )?;
        let row = self
            .inner
            .db
            .get_watch(id)?
            .ok_or("The watch could not be saved")?;
        match self.watch_process(&row, &page, !download_existing).await {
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
            return Err("This watch is switched off".into());
        }
        let db = &self.inner.db;
        let now = now_secs();
        let next = next_time(now, w.interval_minutes);
        let validators = Validators {
            etag: w.etag.clone(),
            last_modified: w.last_modified.clone(),
        };
        let have = validators.etag.is_some() || validators.last_modified.is_some();
        let outcome = fetch_page(&self.inner.pages, &w.url, have.then_some(&validators)).await;
        match outcome {
            Err(e) => db.set_watch_checked(id, now, None, Some(&e), None, next)?,
            Ok(PageOutcome::NotModified) => {
                db.set_watch_checked(id, now, None, None, None, next)?
            }
            Ok(PageOutcome::Page(p)) => match self.watch_process(&w, &p, false).await {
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
    /// remembers them without asking the API or queueing anything.
    async fn watch_process(
        &self,
        w: &WatchRow,
        page: &PageContent,
        record_only: bool,
    ) -> R<Processed> {
        let now = now_secs();
        let known = self.inner.db.watch_links(w.id)?;
        let mut seen_ids = HashSet::new();
        let mut files: Vec<(String, String, Option<String>)> = vec![];
        for l in &page.links {
            if let ParsedLink::File { id, url, name } = l {
                if seen_ids.insert(id.clone()) {
                    files.push((id.clone(), url.clone(), name.clone()));
                }
            }
        }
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
            self.inner.db.upsert_watch_links(w.id, &entries, now)?;
            return Ok(Processed { complete: true });
        }
        if self.inner.engine.hold_blocks() {
            return Err(
                "Rapidgator cannot be asked right now (the API is on hold); the new links are checked again at the next interval"
                    .into(),
            );
        }
        let api_err = |e: ApiError| {
            if e.is_session_error() {
                format!("Not signed in to Rapidgator: {}", e.details)
            } else {
                format!("Rapidgator could not be asked: {}", e.details)
            }
        };
        let mut checked: Vec<CheckedLink> = vec![];
        let mut unanswered = false;
        for chunk in candidates.chunks(25) {
            let urls: Vec<String> = chunk.iter().map(|(_, u, _)| u.clone()).collect();
            let entries = self
                .inner
                .session
                .check_link(&urls)
                .await
                .map_err(api_err)?;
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
                match status {
                    Some(LinkStatus::Online | LinkStatus::Offline) => {
                        let e = hit.expect("hit");
                        checked.push(CheckedLink {
                            url: url.clone(),
                            file_id: id.clone(),
                            name: e.filename.clone().or_else(|| hint.clone()),
                            size: e.size.filter(|s| *s >= 0).map(|s| s as u64),
                            status: status.expect("status"),
                            relative_dir: String::new(),
                            error: None,
                            source_url: Some(w.url.clone()),
                            title_key: None,
                            exists_locally: false,
                        });
                    }
                    _ => unanswered = true,
                }
            }
        }
        let settings = self.inner.engine.settings();
        let mut online: Vec<CheckedLink> = checked
            .iter()
            .filter(|l| l.status == LinkStatus::Online)
            .cloned()
            .collect();
        self.annotate(&mut online, Some(&w.dest_dir)).await;
        let mut entries: Vec<(String, &str)> = checked
            .iter()
            .filter(|l| l.status == LinkStatus::Offline)
            .map(|l| (format!("f:{}", l.file_id), "offline"))
            .collect();
        let mut to_queue: Vec<NewLink> = vec![];
        for l in &online {
            if settings.skip_existing && l.exists_locally {
                entries.push((format!("f:{}", l.file_id), "existing"));
            } else {
                entries.push((format!("f:{}", l.file_id), "queued"));
                to_queue.push(NewLink {
                    url: l.url.clone(),
                    file_id: l.file_id.clone(),
                    name: l.name.clone(),
                    size: l.size,
                    relative_dir: String::new(),
                    source_url: Some(w.url.clone()),
                });
            }
        }
        let count = to_queue.len() as u32;
        if count > 0 {
            let host = url::Url::parse(&w.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| "Page".into());
            let name = if settings.package_name_from_page_title && !page.clean_title.is_empty() {
                page.clean_title.clone()
            } else if !page.title.is_empty() {
                page.title.clone()
            } else {
                host
            };
            self.add_package(name, w.dest_dir.clone(), None, to_queue, true)
                .await?;
        }
        self.inner.db.upsert_watch_links(w.id, &entries, now)?;
        if count > 0 {
            self.inner.db.add_watch_added(w.id, count, now)?;
            self.emit(CoreEvent::WatchesAdded(WatchesAddedEvent {
                watch_id: w.id,
                title: page.title.clone(),
                count,
            }));
        }
        Ok(Processed {
            complete: !unanswered,
        })
    }
}
