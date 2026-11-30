//! `add_links_text`: the links found in pasted text (and on link-list pages
//! named in it) are checked and queued as one package, with the rules a watch
//! applies: existing files and duplicate volumes are held back.

use crate::core::{norm_dest, Core};
use crate::links::extract_links;
use crate::pages::page_urls;
use crate::types::*;
use crate::watch::{new_link, stand_on_its_way};

type R<T> = Result<T, String>;

/// A text of this size holds no useful list of links.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

impl Core {
    /// `dest_dir` `None`: the default destination. `package_name` `None`: the
    /// page title (as a watch names its packages) or the first file name.
    pub async fn add_links_text(
        &self,
        text: &str,
        dest_dir: Option<&str>,
        package_name: Option<&str>,
        source_url: Option<&str>,
    ) -> R<AddLinksResult> {
        self.add_links_text_for(text, dest_dir, package_name, source_url, false)
            .await
    }

    /// `restricted`: for a remote controller or the browser extension. Pages
    /// named in the text are then read only at public addresses.
    pub async fn add_links_text_for(
        &self,
        text: &str,
        dest_dir: Option<&str>,
        package_name: Option<&str>,
        source_url: Option<&str>,
        restricted: bool,
    ) -> R<AddLinksResult> {
        if text.len() > MAX_TEXT_BYTES {
            return Err("The text is too long".into());
        }
        if extract_links(text).is_empty() && page_urls(text).is_empty() {
            return Err("No Rapidgator link or link-list page found in the text".into());
        }
        let settings = self.inner.engine.settings();
        let dest = match dest_dir.map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => norm_dest(d)?,
            None => norm_dest(&settings.default_dest_dir)?,
        };
        let checked = self
            .check_links_for(text, Some(&dest), true, restricted)
            .await?;
        if checked.links.is_empty() {
            let why = checked
                .pages
                .iter()
                .find_map(|p| p.error.clone())
                .unwrap_or_else(|| "No downloadable link found".into());
            return Err(why);
        }
        // `check_links` annotated already; the signatures below are the
        // watch's own bookkeeping for volumes on their way.
        // From here to the package: one call at a time (a double tap).
        let _atomic = self.inner.links_lock.lock().await;
        let pending = self.pending_signatures();
        // Files that are in the list already (a double tap, a second send):
        // queued, running, paused, or finished with the file still there.
        let listed = self.listed_files().await;
        let mut kept = crate::titlekey::DupIndex::<String>::default();
        let mut queue: Vec<NewLink> = vec![];
        let mut skipped = 0u32;
        for l in &checked.links {
            if l.status != LinkStatus::Online || l.file_id.is_empty() {
                skipped += 1;
                continue;
            }
            if listed.contains(&l.file_id) {
                skipped += 1;
                continue;
            }
            let sig = self.link_signature(l, &settings);
            let way = sig
                .as_ref()
                .and_then(|s| stand_on_its_way(&kept, &pending, s));
            if (settings.skip_existing && l.exists_locally)
                || l.duplicate_of.is_some()
                || way.is_some()
            {
                skipped += 1;
                continue;
            }
            if let Some(s) = sig {
                kept.insert(s, l.file_id.clone());
            }
            let mut nl = new_link(l, "");
            nl.relative_dir = l.relative_dir.clone();
            nl.source_url = l
                .source_url
                .clone()
                .or_else(|| source_url.map(str::to_string))
                .filter(|u| !u.is_empty());
            queue.push(nl);
        }
        if queue.is_empty() {
            return Ok(AddLinksResult {
                queued: 0,
                skipped,
                deferred: false,
            });
        }
        let name = match package_name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => {
                let page = checked.pages.iter().find(|p| p.error.is_none());
                let from_page = page.and_then(|p| {
                    if settings.package_name_from_page_title && !p.clean_title.is_empty() {
                        Some(p.clean_title.clone())
                    } else if !p.title.is_empty() {
                        Some(p.title.clone())
                    } else {
                        None
                    }
                });
                from_page
                    .or_else(|| {
                        queue.iter().find_map(|l| {
                            l.name.as_deref().map(|n| {
                                let stem = n.rsplit_once('.').map(|(a, _)| a).unwrap_or(n);
                                crate::titlekey::clean_title(stem)
                            })
                        })
                    })
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| "Links".to_string())
            }
        };
        let queued = queue.len() as u32;
        self.add_package(name, dest, None, queue, true, settings.package_subfolder)
            .await?;
        Ok(AddLinksResult {
            queued,
            skipped,
            deferred: false,
        })
    }

    /// Rapidgator file ids that are items of the download list and count as
    /// "there": not failed, and a finished one only while its file exists.
    async fn listed_files(&self) -> std::collections::HashSet<String> {
        let db = self.inner.db.clone();
        tokio::task::spawn_blocking(move || {
            db.all_items()
                .unwrap_or_default()
                .into_iter()
                .filter(|i| match i.state {
                    ItemState::Failed => false,
                    ItemState::Completed => i
                        .final_path
                        .as_deref()
                        .is_some_and(|p| std::path::Path::new(p).exists()),
                    _ => true,
                })
                .map(|i| i.file_id)
                .collect()
        })
        .await
        .unwrap_or_default()
    }
}
