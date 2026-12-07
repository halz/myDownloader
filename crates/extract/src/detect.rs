//! File-name based detection of archives and split volumes.

use crate::{ArchiveKind, ArchiveSet};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Scheme {
    /// `name.partN.rar`
    PartRar,
    /// `name.rar` + `name.r00`, `name.r01`, ...
    LegacyRar,
    /// `name.7z.001`, ...
    Numbered7z,
    /// `name.zip.001`, ...
    NumberedZip,
    /// A stand-alone `.zip` / `.7z`.
    Single,
}

/// What we learned about one file name.
#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub kind: ArchiveKind,
    pub scheme: Scheme,
    /// Name without any archive / volume suffix, original case.
    pub stem: String,
    /// Position of this volume, 0-based for legacy rar, 1-based otherwise.
    pub index: u64,
    first_index: u64,
    prefix: String,
    suffix: String,
    width: usize,
    offset: i64,
}

impl Parsed {
    pub(crate) fn is_first(&self) -> bool {
        self.index == self.first_index
    }

    /// File name of the volume with the given index in the same series.
    pub(crate) fn render(&self, index: u64) -> String {
        if self.scheme == Scheme::LegacyRar && index == 0 {
            return format!("{}{}", self.stem, self.rar_ext());
        }
        let number = (index as i64 + self.offset).max(0);
        format!(
            "{}{:0width$}{}",
            self.prefix,
            number,
            self.suffix,
            width = self.width
        )
    }

    fn rar_ext(&self) -> String {
        // Used only for the first volume of the legacy scheme; recover the
        // original case of the extension from the prefix ("stem.r" / "stem.R").
        let upper = self.prefix.ends_with('R');
        if upper { ".RAR" } else { ".rar" }.to_string()
    }
}

fn strip_suffix_ci<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let n = suffix.len();
    if name.len() < n || !name.is_char_boundary(name.len() - n) {
        return None;
    }
    let (head, tail) = name.split_at(name.len() - n);
    tail.eq_ignore_ascii_case(suffix).then_some(head)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn parse_name(name: &str) -> Option<Parsed> {
    // Comic book archives are plain zip / rar / 7z files under another name.
    for (sfx, kind) in [
        (".cbz", ArchiveKind::Zip),
        (".cbr", ArchiveKind::Rar),
        (".cb7", ArchiveKind::SevenZ),
    ] {
        if let Some(stem) = strip_suffix_ci(name, sfx) {
            if stem.is_empty() {
                return None;
            }
            return Some(Parsed {
                kind,
                scheme: Scheme::Single,
                stem: stem.to_string(),
                index: 1,
                first_index: 1,
                prefix: String::new(),
                suffix: String::new(),
                width: 0,
                offset: 0,
            });
        }
    }
    // name.partN.rar
    if let Some(head) = strip_suffix_ci(name, ".rar") {
        let lower = head.to_ascii_lowercase();
        if let Some(pos) = lower.rfind(".part") {
            let digits = &head[pos + 5..];
            if all_digits(digits) && pos > 0 {
                let n: u64 = digits.parse().ok()?;
                return Some(Parsed {
                    kind: ArchiveKind::Rar,
                    scheme: Scheme::PartRar,
                    stem: head[..pos].to_string(),
                    index: n,
                    first_index: 1,
                    prefix: head[..pos + 5].to_string(),
                    suffix: name[head.len()..].to_string(),
                    width: digits.len(),
                    offset: 0,
                });
            }
        }
        if head.is_empty() {
            return None;
        }
        let r = if name.ends_with("RAR") { "R" } else { "r" };
        return Some(Parsed {
            kind: ArchiveKind::Rar,
            scheme: Scheme::LegacyRar,
            stem: head.to_string(),
            index: 0,
            first_index: 0,
            prefix: format!("{head}.{r}"),
            suffix: String::new(),
            width: 2,
            offset: -1,
        });
    }
    // name.rNN
    if let Some(dot) = name.rfind('.') {
        let ext = &name[dot + 1..];
        if dot > 0 && ext.len() >= 3 && matches!(ext.as_bytes()[0], b'r' | b'R') {
            let digits = &ext[1..];
            if all_digits(digits) {
                let n: u64 = digits.parse().ok()?;
                return Some(Parsed {
                    kind: ArchiveKind::Rar,
                    scheme: Scheme::LegacyRar,
                    stem: name[..dot].to_string(),
                    index: n + 1,
                    first_index: 0,
                    prefix: name[..dot + 2].to_string(),
                    suffix: String::new(),
                    width: digits.len(),
                    offset: -1,
                });
            }
        }
        // name.7z.001 / name.zip.001
        if dot > 0 && all_digits(ext) {
            let head = &name[..dot];
            for (sfx, kind, scheme) in [
                (".7z", ArchiveKind::SevenZ, Scheme::Numbered7z),
                (".zip", ArchiveKind::Zip, Scheme::NumberedZip),
            ] {
                if let Some(stem) = strip_suffix_ci(head, sfx) {
                    if stem.is_empty() {
                        return None;
                    }
                    return Some(Parsed {
                        kind,
                        scheme,
                        stem: stem.to_string(),
                        index: ext.parse().ok()?,
                        first_index: 1,
                        prefix: name[..dot + 1].to_string(),
                        suffix: String::new(),
                        width: ext.len(),
                        offset: 0,
                    });
                }
            }
            return None;
        }
    }
    for (sfx, kind) in [(".zip", ArchiveKind::Zip), (".7z", ArchiveKind::SevenZ)] {
        if let Some(stem) = strip_suffix_ci(name, sfx) {
            if stem.is_empty() {
                return None;
            }
            return Some(Parsed {
                kind,
                scheme: Scheme::Single,
                stem: stem.to_string(),
                index: 1,
                first_index: 1,
                prefix: String::new(),
                suffix: String::new(),
                width: 0,
                offset: 0,
            });
        }
    }
    None
}

pub(crate) fn parse_path(path: &Path) -> Option<Parsed> {
    parse_name(&path.file_name()?.to_string_lossy())
}

/// Name of the volume that follows `last` in its series, if `last` is a volume.
pub(crate) fn next_volume_path(last: &Path) -> Option<PathBuf> {
    let p = parse_path(last)?;
    if p.scheme == Scheme::Single {
        return None;
    }
    Some(last.with_file_name(p.render(p.index + 1)))
}

/// Archive name without archive / volume suffixes.
pub(crate) fn base_name(first: &Path) -> String {
    match parse_path(first) {
        Some(p) => p.stem,
        None => first
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

pub(crate) fn find_sets(files: &[PathBuf]) -> Vec<ArchiveSet> {
    type Key = (PathBuf, String, Scheme);
    let mut groups: BTreeMap<Key, Vec<(u64, PathBuf, Parsed)>> = BTreeMap::new();
    for f in files {
        let Some(p) = parse_path(f) else { continue };
        let dir = f.parent().map(Path::to_path_buf).unwrap_or_default();
        let key_name = if p.scheme == Scheme::Single {
            // Each stand-alone archive is its own set.
            f.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        } else {
            p.stem.to_lowercase()
        };
        groups
            .entry((dir, key_name, p.scheme))
            .or_default()
            .push((p.index, f.clone(), p));
    }
    let mut sets = Vec::new();
    for (_, mut vols) in groups {
        vols.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        vols.dedup_by_key(|v| v.0);
        let first = &vols[0];
        if !first.2.is_first() {
            continue;
        }
        sets.push(ArchiveSet {
            kind: first.2.kind,
            volumes: vols.into_iter().map(|v| v.1).collect(),
        });
    }
    sets.sort_by(|a, b| a.volumes[0].cmp(&b.volumes[0]));
    sets
}
