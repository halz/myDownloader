//! Batch find-and-replace on the names of download items.
//!
//! Only the base name is searched: the extension and a split-archive suffix
//! (`.zip`, `.part1.rar`, `.r00`, `.7z.001`) stay as they are. A finished file
//! is renamed on disk, its recorded name and path changing together (a
//! journal column makes an interrupted rename finish or undo itself at the
//! next start); an item that has not started only gets the new name; items
//! that are downloading, partly downloaded or in the AI step are left alone.
//! Nothing is ever overwritten.

use crate::ai::mover;
use crate::db::ItemRow;
use crate::engine::{split_name, Engine};
use crate::error::{CoreError, Result};
use crate::types::{ItemState, RenameOptions, RenameRow, RenameStatus};
use crate::util::{safe_join, sanitize_component};
use regex::{NoExpand, Regex, RegexBuilder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a row that can be renamed will do.
#[derive(Debug, Clone)]
pub(crate) enum Act {
    /// Not started: only the name for later.
    Name,
    /// Finished: the file moves. `case_only`: the target is another spelling
    /// of the file's own name (the same file on a case-insensitive volume):
    /// a plain rename of that one file.
    Disk {
        from: PathBuf,
        to: PathBuf,
        case_only: bool,
    },
}

fn matcher(o: &RenameOptions) -> std::result::Result<Regex, String> {
    if o.find.is_empty() {
        return Err("Enter the text to look for".into());
    }
    let pat = if o.regex {
        o.find.clone()
    } else {
        regex::escape(&o.find)
    };
    RegexBuilder::new(&pat)
        .case_insensitive(!o.case_sensitive)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| format!("The pattern is not valid: {}", e.to_string().trim()))
}

/// The new name of `name` (base name replaced, suffix kept, result made safe
/// as a file name); `None` when nothing usable is left.
fn replaced(name: &str, re: &Regex, o: &RenameOptions) -> Option<String> {
    let (base, suffix) = split_name(name);
    let new_base = if o.regex {
        re.replace_all(&base, o.replace.as_str()).into_owned()
    } else {
        re.replace_all(&base, NoExpand(&o.replace)).into_owned()
    };
    if new_base.trim().is_empty() || new_base.trim_matches(['.', ' ']).is_empty() {
        return None;
    }
    Some(sanitize_component(&format!("{new_base}{suffix}")))
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Are the two paths one and the same file? By identity (device and inode);
/// where that cannot be read, by the resolved path, and last by equality
/// ignoring letter case (what a case-insensitive volume does).
fn same_file(a: &Path, b: &Path) -> bool {
    if !exists(a) || !exists(b) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return x.dev() == y.dev() && x.ino() == y.ino();
        }
    }
    // identity could not be read
    if cfg!(unix) {
        lower(a) == lower(b)
    } else {
        same_by_resolution(
            std::fs::canonicalize(a).ok().as_deref(),
            std::fs::canonicalize(b).ok().as_deref(),
            a,
            b,
        )
    }
}

/// The decision of [`same_file`] where file identity cannot be read, from
/// what resolving the two paths gave (`None`: it failed). When both resolve,
/// the answer is whether the resolved paths are equal, nothing else: on a
/// directory with per-directory case sensitivity `Book.zip` and `book.zip` can
/// be two files. Only when resolving fails is the spelling compared ignoring
/// case.
fn same_by_resolution(ra: Option<&Path>, rb: Option<&Path>, a: &Path, b: &Path) -> bool {
    match (ra, rb) {
        (Some(x), Some(y)) => x == y,
        _ => lower(a) == lower(b),
    }
}

impl Engine {
    fn dest_of(&self, item: &ItemRow, pkg_dests: &HashMap<i64, String>) -> PathBuf {
        let base = if item.dest_dir.is_empty() {
            pkg_dests.get(&item.package_id).cloned().unwrap_or_default()
        } else {
            item.dest_dir.clone()
        };
        PathBuf::from(base)
    }

    /// The path an item has or will have (as far as it is known).
    fn item_path(&self, item: &ItemRow, pkg_dests: &HashMap<i64, String>) -> PathBuf {
        match &item.final_path {
            Some(p) => PathBuf::from(p),
            None => safe_join(
                &self.dest_of(item, pkg_dests),
                &item.relative_dir,
                &item.name,
            ),
        }
    }

    /// Is there partial download data of this item on disk?
    fn has_partial_data(&self, item: &ItemRow) -> bool {
        if item.downloaded > 0 {
            return true;
        }
        let Some(fp) = &item.final_path else {
            return false;
        };
        let fp = Path::new(fp);
        let (Some(dir), Some(name)) = (fp.parent(), fp.file_name()) else {
            return false;
        };
        let prefix = format!("{}.part", name.to_string_lossy());
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            })
            .unwrap_or(false)
    }

    /// Works out the rows of a rename and what each `ok` row will do. Used by
    /// both the preview and the rename, so they agree.
    pub(crate) fn rename_plan(
        &self,
        ids: &[i64],
        o: &RenameOptions,
    ) -> Result<Vec<(RenameRow, Option<Act>)>> {
        let re = matcher(o);
        let all = self.db.all_items()?;
        let pkg_dests: HashMap<i64, String> = self
            .db
            .list_packages()?
            .into_iter()
            .map(|p| (p.id, p.dest_dir))
            .collect();
        // paths of every item that is not renamed here
        let mut taken: HashMap<String, i64> = HashMap::new();
        for it in &all {
            for p in [
                Some(self.item_path(it, &pkg_dests)),
                (!it.ai_target.is_empty()).then(|| PathBuf::from(&it.ai_target)),
                (!it.rename_to.is_empty()).then(|| PathBuf::from(&it.rename_to)),
            ]
            .into_iter()
            .flatten()
            {
                taken.entry(lower(&p)).or_insert(it.id);
            }
        }
        let by_id: HashMap<i64, &ItemRow> = all.iter().map(|i| (i.id, i)).collect();
        let mut out: Vec<(RenameRow, Option<Act>, Option<PathBuf>)> = vec![];
        for &id in ids {
            let Some(it) = by_id.get(&id) else {
                out.push((
                    RenameRow {
                        id,
                        old_name: String::new(),
                        new_name: String::new(),
                        status: RenameStatus::Invalid,
                        error: Some("This item no longer exists".into()),
                    },
                    None,
                    None,
                ));
                continue;
            };
            let mut row = RenameRow {
                id,
                old_name: it.name.clone(),
                new_name: it.name.clone(),
                status: RenameStatus::Ok,
                error: None,
            };
            let fail = |mut row: RenameRow, st: RenameStatus, msg: &str| {
                row.status = st;
                row.error = Some(msg.to_string());
                (row, None, None)
            };
            let re = match &re {
                Ok(r) => r,
                Err(e) => {
                    out.push(fail(row, RenameStatus::Invalid, e));
                    continue;
                }
            };
            let Some(new_name) = replaced(&it.name, re, o) else {
                out.push(fail(
                    row,
                    RenameStatus::Invalid,
                    "The new name would be empty",
                ));
                continue;
            };
            row.new_name = new_name.clone();
            if new_name == it.name {
                row.status = RenameStatus::Unchanged;
                out.push((row, None, None));
                continue;
            }
            // what the item is doing
            let in_ai = matches!(
                it.ai_state,
                crate::types::AiState::Pending | crate::types::AiState::Processing
            ) || !it.ai_target.is_empty();
            if in_ai {
                out.push(fail(
                    row,
                    RenameStatus::Busy,
                    "It is waiting for or in the AI renaming step",
                ));
                continue;
            }
            if !it.rename_to.is_empty() {
                out.push(fail(row, RenameStatus::Busy, "It is being renamed"));
                continue;
            }
            if self.is_extracting(it.package_id) {
                out.push(fail(
                    row,
                    RenameStatus::Busy,
                    "Its package is being extracted",
                ));
                continue;
            }
            let (mut act, from, to) = match it.state {
                ItemState::Resolving | ItemState::Downloading | ItemState::Verifying => {
                    out.push(fail(
                        row,
                        RenameStatus::Busy,
                        "It is being downloaded; stop it first",
                    ));
                    continue;
                }
                ItemState::Completed => {
                    let Some(fp) = &it.final_path else {
                        out.push(fail(row, RenameStatus::Invalid, "The file is not known"));
                        continue;
                    };
                    let from = PathBuf::from(fp);
                    if !from.is_file() {
                        out.push(fail(
                            row,
                            RenameStatus::Invalid,
                            "The file is no longer where it was saved",
                        ));
                        continue;
                    }
                    let to = from
                        .parent()
                        .map(|d| d.join(&new_name))
                        .unwrap_or_else(|| PathBuf::from(&new_name));
                    (
                        Act::Disk {
                            from: from.clone(),
                            to: to.clone(),
                            case_only: false,
                        },
                        Some(from),
                        to,
                    )
                }
                ItemState::Queued | ItemState::Paused | ItemState::Failed => {
                    if self.has_partial_data(it) {
                        out.push(fail(
                            row,
                            RenameStatus::Busy,
                            "Part of it is already downloaded; let it finish first",
                        ));
                        continue;
                    }
                    let to = safe_join(&self.dest_of(it, &pkg_dests), &it.relative_dir, &new_name);
                    (Act::Name, None, to)
                }
            };
            // the new name is the item's own path (the recorded name only
            // differs in spelling): nothing to do
            if from.as_ref().is_some_and(|f| *f == to) {
                row.status = RenameStatus::Unchanged;
                out.push((row, None, None));
                continue;
            }
            // the new name is taken by another item or by a file on disk; a
            // name that is only another spelling of the file's own (the same
            // file on a case-insensitive volume) is not taken
            let own_spelling = from
                .as_ref()
                .is_some_and(|f| lower(f) == lower(&to) && same_file(f, &to));
            if own_spelling {
                if let Act::Disk { case_only, .. } = &mut act {
                    *case_only = true;
                }
            }
            let other_item = taken.get(&lower(&to)).is_some_and(|owner| *owner != id)
                // an item that is renamed in this call keeps its old path until
                // it has moved: a swap is a conflict
                ;
            if other_item || (!own_spelling && exists(&to)) {
                out.push(fail(
                    row,
                    RenameStatus::Conflict,
                    "That name is already taken by another file",
                ));
                continue;
            }
            out.push((row, Some(act), Some(to)));
        }
        // two rows that would get the same name: neither is renamed
        let mut count: HashMap<String, usize> = HashMap::new();
        for (_, act, to) in &out {
            if let (Some(_), Some(to)) = (act, to) {
                *count.entry(lower(to)).or_default() += 1;
            }
        }
        let mut res = vec![];
        for (mut row, act, to) in out {
            if let (Some(_), Some(to)) = (&act, &to) {
                if count.get(&lower(to)).copied().unwrap_or(0) > 1 {
                    row.status = RenameStatus::Conflict;
                    row.error = Some("Another item of this rename gets the same name".into());
                    res.push((row, None));
                    continue;
                }
            }
            res.push((row, act));
        }
        Ok(res)
    }

    pub(crate) fn preview_rename(&self, ids: &[i64], o: &RenameOptions) -> Result<Vec<RenameRow>> {
        Ok(self
            .rename_plan(ids, o)?
            .into_iter()
            .map(|(r, _)| r)
            .collect())
    }

    pub(crate) async fn rename_items(
        self: &Arc<Self>,
        ids: &[i64],
        o: &RenameOptions,
    ) -> Result<Vec<RenameRow>> {
        // (the plan looks at the disk: not on an async worker)
        let (e, ids2, o2) = (self.clone(), ids.to_vec(), o.clone());
        let plan = tokio::task::spawn_blocking(move || e.rename_plan(&ids2, &o2))
            .await
            .map_err(|e| CoreError(format!("Internal error: {e}")))??;
        // (test hook: a stall between planning and doing)
        let _ = self.fault_at("rename_planned");
        let mut rows = vec![];
        let mut any = false;
        for (mut row, act) in plan {
            match act {
                None => {}
                Some(Act::Name) => {
                    if self.db.rename_unstarted(row.id, &row.new_name)? {
                        any = true;
                    } else {
                        // it started (or was removed) since the plan was made
                        row.status = RenameStatus::Busy;
                        row.error = Some("It has just started downloading".into());
                    }
                }
                Some(Act::Disk {
                    from,
                    to,
                    case_only,
                }) => {
                    let to_s = to.to_string_lossy().into_owned();
                    self.db.rename_begin(row.id, &to_s)?;
                    let (f2, t2) = (from.clone(), to.clone());
                    let res = tokio::task::spawn_blocking(move || {
                        if case_only {
                            // one file, another spelling: a plain rename
                            std::fs::rename(&f2, &t2)
                        } else {
                            mover::move_with(&f2, &t2, false, None)
                        }
                    })
                    .await
                    .map_err(|e| CoreError(format!("Internal error: {e}")))?;
                    match res {
                        Ok(()) => {
                            if self.fault_at("rename_moved") {
                                return Err(CoreError("simulated crash".into()));
                            }
                            self.db.rename_finish(row.id, &row.new_name, &to_s)?;
                            any = true;
                        }
                        Err(e) => {
                            self.db.rename_clear(row.id)?;
                            if e.kind() == std::io::ErrorKind::AlreadyExists {
                                row.status = RenameStatus::Conflict;
                                row.error =
                                    Some("That name is already taken by another file".into());
                            } else {
                                row.status = RenameStatus::Failed;
                                row.error = Some(format!("Cannot rename the file: {e}"));
                            }
                        }
                    }
                }
            }
            rows.push(row);
        }
        if any {
            self.changed();
        }
        Ok(rows)
    }

    /// After a crash in the middle of a rename on disk: finish it when the
    /// file is at its new path, forget it when nothing happened.
    pub(crate) fn rename_reconcile(&self) {
        let Ok(items) = self.db.all_items() else {
            return;
        };
        for it in items.into_iter().filter(|i| !i.rename_to.is_empty()) {
            let to = PathBuf::from(&it.rename_to);
            let from = it.final_path.as_deref().map(PathBuf::from);
            let from_there = from.as_ref().is_some_and(|f| f.is_file());
            let to_there = to.is_file();
            let finish = |remove_old: bool| {
                if remove_old {
                    if let Some(f) = &from {
                        let _ = std::fs::remove_file(f);
                    }
                }
                let name = to
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| it.name.clone());
                let _ = self.db.rename_finish(it.id, &name, &it.rename_to);
            };
            match (from_there, to_there) {
                (false, true) => finish(false),
                (true, true) => {
                    let f = from.as_ref().expect("from is there");
                    if *f == to {
                        // the target is the file itself: nothing happened
                        let _ = self.db.rename_clear(it.id);
                    } else if same_file(f, &to) {
                        if lower(f) == lower(&to) {
                            // the same file under another spelling (a
                            // case-insensitive volume): make it the new one,
                            // never remove anything
                            let _ = std::fs::rename(f, &to);
                            finish(false);
                        } else {
                            // a second name of the same file (the hard link
                            // of a move whose old name was not removed yet):
                            // the data stays under the new name
                            finish(true);
                        }
                    } else if mover::same_content(f, &to).unwrap_or(false) {
                        finish(true);
                    } else {
                        let _ = self.db.rename_clear(it.id);
                    }
                }
                _ => {
                    let _ = self.db.rename_clear(it.id);
                }
            }
        }
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_by_resolution_never_trusts_the_spelling_when_both_resolve() {
        let p = |s: &str| PathBuf::from(s);
        // both resolve, equal: the same file
        assert!(same_by_resolution(
            Some(&p("/d/Book.zip")),
            Some(&p("/d/Book.zip")),
            &p("/d/book.zip"),
            &p("/d/Book.zip")
        ));
        // both resolve and differ only in case: two files (per-directory case
        // sensitivity)
        assert!(!same_by_resolution(
            Some(&p("/d/Book.zip")),
            Some(&p("/d/book.zip")),
            &p("/d/Book.zip"),
            &p("/d/book.zip")
        ));
        // one or both fail to resolve: the spelling decides, ignoring case
        assert!(same_by_resolution(
            None,
            Some(&p("/d/book.zip")),
            &p("/d/Book.zip"),
            &p("/d/book.zip")
        ));
        assert!(same_by_resolution(
            None,
            None,
            &p("/d/Book.zip"),
            &p("/d/BOOK.zip")
        ));
        assert!(!same_by_resolution(
            None,
            None,
            &p("/d/a.zip"),
            &p("/d/b.zip")
        ));
        assert!(!same_by_resolution(
            Some(&p("/d/a.zip")),
            None,
            &p("/d/a.zip"),
            &p("/d/b.zip")
        ));
        // both resolve to different files with different spelling
        assert!(!same_by_resolution(
            Some(&p("/d/a.zip")),
            Some(&p("/d/b.zip")),
            &p("/d/a.zip"),
            &p("/d/b.zip")
        ));
    }
}
