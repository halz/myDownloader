//! "Do I already have this?": a name-only check of a destination tree.

use crate::titlekey::{key_id, title_key};
use crate::types::TitleKey;
use std::collections::HashSet;
use std::path::Path;

/// How deep below the destination folder is looked.
pub const MAX_DEPTH: usize = 6;
/// How many directory entries are looked at in total.
pub const MAX_ENTRIES: usize = 50_000;

/// The keys of every file and folder name below `dir` (bounded in depth and
/// entry count; symbolic links are not followed).
pub fn collect_keys(dir: &Path) -> HashSet<(String, String)> {
    let mut keys = HashSet::new();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return keys;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(k) = title_key(&name) {
                keys.insert(key_id(&k));
            }
            if depth + 1 < MAX_DEPTH && e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push((e.path(), depth + 1));
            }
        }
    }
    keys
}

/// For each key: does `dir` (or below) hold a file or folder with that key?
pub fn find_existing(dir: &Path, keys: &[TitleKey]) -> Vec<bool> {
    let have = collect_keys(dir);
    keys.iter().map(|k| have.contains(&key_id(k))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t: &str, v: &str) -> TitleKey {
        TitleKey {
            title: t.into(),
            volume: v.into(),
        }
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
        assert_eq!(find_existing(d.path(), &[key("Deep Book", "1")]), vec![false]);
        assert_eq!(
            find_existing(&d.path().join("nope"), &[key("a", "1")]),
            vec![false]
        );
    }
}
