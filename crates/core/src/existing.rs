//! "Do I already have this?": a name-only check of a destination tree.
//!
//! Only names that can say which book a file is count: a name whose title is
//! empty, digits only or generic (`001.zip`, `scan_0017`) never does, and a
//! folder named after a work counts for a volume-less name only when it is
//! not a grouping folder that holds the volumes of that work.

use crate::titlekey::{fold, insert_key, is_meaningful, loose_parts, title_key, KeyId};
use crate::types::TitleKey;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How deep below the destination folder is looked.
pub const MAX_DEPTH: usize = 6;
/// How many directory entries are looked at in total.
pub const MAX_ENTRIES: usize = 50_000;

/// Is this file the app's own duplicate of a file next to it? The engine
/// names a download that finds its name taken `name (1).ext` (the counter in
/// front of the whole archive suffix); when the file without the counter is
/// right there, the numbered one is that duplicate, not volume 1.
pub fn is_app_duplicate(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return false;
    };
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| {
        regex::Regex::new(r"^(.*\S) \(\d{1,4}\)((?:\.[^.\s()]{1,12}){0,3})$").expect("valid")
    });
    let Some(c) = r.captures(&name) else {
        return false;
    };
    path.with_file_name(format!("{}{}", &c[1], &c[2])).exists()
}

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
    key: Option<TitleKey>,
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
                dirs.insert(
                    e.path(),
                    DirInfo {
                        title_fold: key.as_ref().map(|k| fold(&k.title)).unwrap_or_default(),
                        key,
                        grouping: false,
                        scanned: descend,
                    },
                );
                if descend {
                    stack.push((e.path(), depth + 1));
                }
            } else if let Some(k) = key {
                // The app's own `name (1)` duplicate adds nothing: the file
                // it duplicates is what says which book this is.
                if !is_app_duplicate(&e.path()) {
                    let size = e.metadata().map(|m| m.len()).ok();
                    insert_key(&mut keys, &k, size);
                }
            }
        }
    }
    if !capped {
        for info in dirs.values() {
            let Some(k) = &info.key else { continue };
            // A folder with a volume is that volume; one without is the work
            // itself only when it does not hold volumes of it.
            if !k.volume.is_empty() || (info.scanned && !info.grouping) {
                insert_key(&mut keys, k, None);
            }
        }
    } else {
        // Partial walk: only what is certain.
        for info in dirs.values() {
            if let Some(k) = &info.key {
                if !k.volume.is_empty() {
                    insert_key(&mut keys, k, None);
                }
            }
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::titlekey::contains_key;

    fn find_existing(dir: &Path, keys: &[TitleKey]) -> Vec<bool> {
        let have = collect_keys(dir);
        keys.iter().map(|k| contains_key(&have, k, None)).collect()
    }

    fn key(t: &str, v: &str) -> TitleKey {
        TitleKey {
            title: t.into(),
            volume: v.into(),
            ..Default::default()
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

    #[test]
    fn the_apps_own_duplicate_is_not_volume_one() {
        let d = tempfile::tempdir().unwrap();
        // a one-shot book and the copy the app made when it found the name
        // taken
        touch(d.path(), "Sample Tale.zip");
        touch(d.path(), "Sample Tale (1).zip");
        // a series that is numbered like that, with nothing beside it
        touch(d.path(), "Other Tale (1).zip");
        touch(d.path(), "Other Tale (2).zip");
        // the counter goes in front of a compound suffix
        touch(d.path(), "Third Tale 第2巻.part1.rar");
        touch(d.path(), "Third Tale 第2巻 (1).part1.rar");
        let r = find_existing(
            d.path(),
            &[
                key("Sample Tale", ""),
                key("Sample Tale", "1"),
                key("Other Tale", "1"),
                key("Other Tale", "2"),
                key("Third Tale", "1"),
                key("Third Tale", "2"),
            ],
        );
        assert_eq!(r, vec![true, false, true, true, false, false]);
        assert!(is_app_duplicate(&d.path().join("Sample Tale (1).zip")));
        assert!(is_app_duplicate(
            &d.path().join("Third Tale 第2巻 (1).part1.rar")
        ));
        assert!(!is_app_duplicate(&d.path().join("Other Tale (2).zip")));
        assert!(!is_app_duplicate(&d.path().join("Sample Tale.zip")));
    }

    #[test]
    fn short_and_generic_looking_titles_need_equal_sizes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Ab 3.zip"), vec![0u8; 120]).unwrap();
        std::fs::write(d.path().join("Sample Saga 3.zip"), vec![0u8; 120]).unwrap();
        let have = collect_keys(d.path());
        let weak = title_key("Ab 3.zip").unwrap();
        let strong = title_key("Sample Saga 3.zip").unwrap();
        use crate::titlekey::contains_key;
        assert!(contains_key(&have, &weak, Some(120)));
        assert!(!contains_key(&have, &weak, Some(121)));
        assert!(!contains_key(&have, &weak, None));
        assert!(contains_key(&have, &strong, Some(5)));
        assert!(contains_key(&have, &strong, None));
        // a folder of that name has no size to compare
        std::fs::create_dir_all(d.path().join("Cd 1")).unwrap();
        let folder = title_key("Cd 1").unwrap();
        assert!(!contains_key(&collect_keys(d.path()), &folder, Some(1)));
    }
}
