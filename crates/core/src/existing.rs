//! "Do I already have this?": a name-only check of a destination tree.
//!
//! Only names that can say which book a file is count: a name whose title is
//! empty, digits only or generic (`001.zip`, `scan_0017`) never does, and a
//! folder named after a work counts for a volume-less name only when it is
//! not a grouping folder that holds the volumes of that work.

use crate::titlekey::{fold, is_meaningful, key_id, loose_parts, title_key, KeyId};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How deep below the destination folder is looked.
pub const MAX_DEPTH: usize = 6;
/// How many directory entries are looked at in total.
pub const MAX_ENTRIES: usize = 50_000;

/// Names of unfinished files: they are not "the book".
fn is_incomplete(name: &str) -> bool {
    let l = name.to_lowercase();
    [
        ".part",
        ".crdownload",
        ".tmp",
        ".aitmp",
        ".download",
        ".!ut",
        ".opdownload",
    ]
    .iter()
    .any(|s| l.ends_with(s))
}

struct DirInfo {
    key: Option<KeyId>,
    title_fold: String,
    /// A child shows that the folder groups volumes of its title.
    grouping: bool,
    /// All its entries were looked at.
    scanned: bool,
}

/// The keys of every file and folder name below `dir` (bounded in depth and
/// entry count; symbolic links are not followed).
pub fn collect_keys(dir: &Path) -> HashSet<KeyId> {
    let mut keys = HashSet::new();
    let mut dirs: HashMap<PathBuf, DirInfo> = HashMap::new();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    let mut capped = false;
    'walk: while let Some((d, depth)) = stack.pop() {
        let parent_fold = dirs.get(&d).map(|i| i.title_fold.clone());
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                capped = true;
                break 'walk;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !is_dir && is_incomplete(&name) {
                continue;
            }
            // Evidence that the parent folder groups volumes: a child that
            // is a volume of the same title, or just a volume marker.
            if let Some(pf) = &parent_fold {
                let (t, v, _) = loose_parts(&name);
                if !v.is_empty() && (t.is_empty() || fold(&t) == *pf) {
                    if let Some(info) = dirs.get_mut(&d) {
                        info.grouping = true;
                    }
                }
            }
            let key = title_key(&name).filter(is_meaningful);
            if is_dir {
                let descend = depth + 1 < MAX_DEPTH;
                let id = key.as_ref().map(key_id);
                dirs.insert(
                    e.path(),
                    DirInfo {
                        title_fold: key.as_ref().map(|k| fold(&k.title)).unwrap_or_default(),
                        key: id,
                        grouping: false,
                        scanned: descend,
                    },
                );
                if descend {
                    stack.push((e.path(), depth + 1));
                }
            } else if let Some(k) = key {
                keys.insert(key_id(&k));
            }
        }
    }
    if !capped {
        for info in dirs.values() {
            let Some(id) = &info.key else { continue };
            // A folder with a volume is that volume; one without is the work
            // itself only when it does not hold volumes of it.
            if !id.1.is_empty() || (info.scanned && !info.grouping) {
                keys.insert(id.clone());
            }
        }
    } else {
        // Partial walk: only what is certain.
        for info in dirs.values() {
            if let Some(id) = &info.key {
                if !id.1.is_empty() {
                    keys.insert(id.clone());
                }
            }
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::titlekey::is_meaningful;
    use crate::types::TitleKey;

    fn find_existing(dir: &Path, keys: &[TitleKey]) -> Vec<bool> {
        let have = collect_keys(dir);
        keys.iter()
            .map(|k| is_meaningful(k) && have.contains(&key_id(k)))
            .collect()
    }

    fn key(t: &str, v: &str) -> TitleKey {
        TitleKey {
            title: t.into(),
            volume: v.into(),
            part: String::new(),
        }
    }

    fn touch(dir: &Path, rel: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn finds_files_and_folders_in_subfolders() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("Manga/Sample Saga 第02巻")).unwrap();
        std::fs::write(d.path().join("Manga/Sample Saga v03 [Raw].zip"), b"x").unwrap();
        std::fs::write(d.path().join("notes.txt"), b"x").unwrap();
        let r = find_existing(
            d.path(),
            &[
                key("Sample Saga", "3"),
                key("sample saga", "2"),
                key("Sample Saga", "4"),
                key("Sample Saga Gaiden", "3"),
                key("Sample", "3"),
            ],
        );
        assert_eq!(r, vec![true, true, false, false, false]);
    }

    #[test]
    fn depth_is_bounded_and_missing_dir_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let mut p = d.path().to_path_buf();
        for i in 0..8 {
            p = p.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("Deep Book 1.zip"), b"x").unwrap();
        assert_eq!(
            find_existing(d.path(), &[key("Deep Book", "1")]),
            vec![false]
        );
        assert_eq!(
            find_existing(&d.path().join("nope"), &[key("a", "1")]),
            vec![false]
        );
    }

    #[test]
    fn a_grouping_folder_is_not_the_work() {
        let d = tempfile::tempdir().unwrap();
        // a folder named after the work that holds its volumes
        touch(d.path(), "Sample Saga/Sample Saga 第01巻.zip");
        touch(d.path(), "Sample Saga/Sample Saga 第02巻.zip");
        // one that holds volume folders, named by number only
        touch(d.path(), "Other Epic/第1巻/001.jpg");
        // a folder with the unpacked pages of a one-volume work
        touch(d.path(), "Single Tale/001.jpg");
        touch(d.path(), "Single Tale/002.jpg");
        let r = find_existing(
            d.path(),
            &[
                key("Sample Saga", ""),
                key("Sample Saga", "1"),
                key("Sample Saga", "3"),
                key("Other Epic", ""),
                key("Other Epic", "1"),
                key("Single Tale", ""),
            ],
        );
        assert_eq!(r, vec![false, true, false, false, false, true]);
    }

    #[test]
    fn generic_names_and_unfinished_files_do_not_count() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "001.zip");
        touch(d.path(), "scan_0017.part1.rar");
        touch(d.path(), "IMG_1234.zip");
        touch(d.path(), "Sample Saga 第3巻.zip.part");
        touch(d.path(), ".Sample Saga 第4巻.zip.aitmp");
        touch(d.path(), "Sample Saga 第5巻.zip.crdownload");
        let r = find_existing(
            d.path(),
            &[
                key("001", ""),
                key("scan_0017", ""),
                key("scan", "17"),
                key("IMG_1234", ""),
                key("Sample Saga", "3"),
                key("Sample Saga", "4"),
                key("Sample Saga", "5"),
            ],
        );
        assert_eq!(r, vec![false; 7]);
    }

    #[test]
    fn split_parts_are_told_apart() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "Sample Saga 第5巻.part1.rar");
        let mut p1 = key("Sample Saga", "5");
        p1.part = "1".into();
        let mut p2 = p1.clone();
        p2.part = "2".into();
        let whole = key("Sample Saga", "5");
        assert_eq!(
            find_existing(d.path(), &[p1, p2, whole]),
            vec![true, false, false]
        );
    }
}
