//! Reading the cover (first page image) of an archive without extracting it.

use crate::concat::open_stream;
use crate::names::decode_zip_name;
use crate::{rar_fmt, sevenz_fmt, zip_fmt};
use crate::{ArchiveSet, CoverImage, ExtractError};
use sevenz_rust2::{ArchiveReader, EntryDecision, Error as SzError, Password};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Read;
use unrar::Archive;
use zip::ZipArchive;

const IMAGE_EXTENSIONS: [&str; 7] = ["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif"];

/// An archive entry as listed from the headers.
struct Raw {
    /// Position in the archive's own entry list.
    index: usize,
    name: String,
    size: u64,
}

/// A usable cover candidate with its sort key.
struct Cand {
    index: usize,
    name: String,
    comps: Vec<Vec<char>>,
}

fn components(name: &str) -> Vec<&str> {
    name.split(['/', '\\'])
        .filter(|c| !c.is_empty() && *c != ".")
        .collect()
}

fn is_junk(comps: &[&str]) -> bool {
    if comps.iter().any(|c| c.eq_ignore_ascii_case("__MACOSX")) {
        return true;
    }
    match comps.last() {
        Some(last) => {
            last.starts_with("._")
                || last.eq_ignore_ascii_case(".DS_Store")
                || last.eq_ignore_ascii_case("Thumbs.db")
        }
        None => true,
    }
}

fn is_image(file_name: &str) -> bool {
    match file_name.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty() && IMAGE_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e))
        }
        None => false,
    }
}

fn fold(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn digit_run(s: &[char], mut i: usize) -> (usize, &[char]) {
    let start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    let run = &s[start..i];
    let zeros = run.iter().take_while(|c| **c == '0').count();
    (i, &run[zeros..])
}

/// Natural order on already case-folded text: digit runs compare by value
/// (any length), everything else by character.
fn natural_cmp(a: &[char], b: &[char]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (ni, da) = digit_run(a, i);
            let (nj, db) = digit_run(b, j);
            i = ni;
            j = nj;
            let o = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
            if o != Ordering::Equal {
                return o;
            }
        } else {
            let o = a[i].cmp(&b[j]);
            if o != Ordering::Equal {
                return o;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// Component by component; at the first level where the names differ a file
/// comes before a sub-directory, otherwise the natural order decides.
fn cover_cmp(a: &Cand, b: &Cand) -> Ordering {
    for (i, (x, y)) in a.comps.iter().zip(&b.comps).enumerate() {
        let o = natural_cmp(x, y);
        if o == Ordering::Equal {
            continue;
        }
        let a_file = i + 1 == a.comps.len();
        let b_file = i + 1 == b.comps.len();
        return match (a_file, b_file) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => o,
        };
    }
    a.comps
        .len()
        .cmp(&b.comps.len())
        .then_with(|| a.name.cmp(&b.name))
}

/// Image entries within the size limit, best cover first.
fn ordered(raws: Vec<Raw>, max_bytes: u64) -> Vec<Cand> {
    let mut out: Vec<Cand> = raws
        .into_iter()
        .filter(|r| r.size <= max_bytes)
        .filter_map(|r| {
            let comps = components(&r.name);
            let file_name = comps.last()?;
            if is_junk(&comps) || !is_image(file_name) {
                return None;
            }
            Some(Cand {
                index: r.index,
                comps: comps.iter().map(|c| fold(c)).collect(),
                name: r.name,
            })
        })
        .collect();
    out.sort_by(cover_cmp);
    out
}

/// Reads at most `max` bytes; `None` when the data turns out to be longer.
fn read_bounded(r: &mut dyn Read, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    r.take(max.saturating_add(1)).read_to_end(&mut buf)?;
    Ok(if buf.len() as u64 > max {
        None
    } else {
        Some(buf)
    })
}

pub(crate) fn zip(
    set: &ArchiveSet,
    password: Option<&str>,
    max_bytes: u64,
) -> Result<Option<CoverImage>, ExtractError> {
    let stream = open_stream(&set.volumes)?;
    let mut zip = ZipArchive::new(stream).map_err(|e| zip_fmt::map_open_err(e, set))?;

    let mut raws = Vec::new();
    for index in 0..zip.len() {
        let e = zip
            .by_index_raw(index)
            .map_err(|e| ExtractError::Corrupt(e.to_string()))?;
        let name = decode_zip_name(e.name_raw());
        if e.is_dir() || e.is_symlink() || name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        raws.push(Raw {
            index,
            name,
            size: e.size(),
        });
    }

    for cand in ordered(raws, max_bytes) {
        let opened = match password {
            Some(pw) => zip.by_index_decrypt(cand.index, pw.as_bytes()),
            None => zip.by_index(cand.index),
        };
        let mut file = opened.map_err(|e| zip_fmt::map_entry_err(e, &cand.name))?;
        let encrypted = file.encrypted();
        match read_bounded(&mut file, max_bytes) {
            Ok(Some(bytes)) => {
                return Ok(Some(CoverImage {
                    entry_name: cand.name,
                    bytes,
                }))
            }
            Ok(None) => {}
            // A wrong ZipCrypto password can slip past the header check and
            // only shows as garbage / CRC failure.
            Err(_) if encrypted => return Err(ExtractError::WrongPassword),
            Err(e) => return Err(ExtractError::Corrupt(format!("{}: {e}", cand.name))),
        }
    }
    Ok(None)
}

pub(crate) fn sevenz(
    set: &ArchiveSet,
    password: Option<&str>,
    max_bytes: u64,
) -> Result<Option<CoverImage>, ExtractError> {
    sevenz_fmt::check_truncated(set)?;
    let stream = open_stream(&set.volumes)?;
    let pw = password.map(Password::new).unwrap_or_else(Password::empty);
    let mut reader = ArchiveReader::new(stream, pw).map_err(sevenz_fmt::map_err)?;

    let mut raws = Vec::new();
    let mut block_of: HashMap<String, Option<usize>> = HashMap::new();
    let any_encrypted;
    {
        let a = reader.archive();
        any_encrypted = (0..a.files.len()).any(|i| a.is_file_encrypted(i));
        for (index, e) in a.files.iter().enumerate() {
            let block = a.stream_map.file_block_index.get(index).copied().flatten();
            block_of.entry(e.name().to_string()).or_insert(block);
            if e.is_directory()
                || e.is_anti_item()
                || !e.has_stream()
                || sevenz_fmt::is_symlink(e.windows_attributes())
            {
                continue;
            }
            raws.push(Raw {
                index,
                name: e.name().to_string(),
                size: e.size(),
            });
        }
    }

    for cand in ordered(raws, max_bytes) {
        let cover_block = block_of.get(&cand.name).copied().flatten();
        let mut found: Option<Option<Vec<u8>>> = None;
        let mut failure: Option<ExtractError> = None;
        let result = reader.for_each_entries_with_decision(|entry, data| {
            if entry.name() != cand.name {
                // Entries of the cover's own (solid) block must be decoded to
                // reach it; any other block is abandoned without decoding.
                let block = block_of.get(entry.name()).copied().flatten();
                return Ok(if block.is_some() && block == cover_block {
                    EntryDecision::Continue
                } else {
                    EntryDecision::SkipBlock
                });
            }
            match read_bounded(data, max_bytes) {
                Ok(v) => {
                    found = Some(v);
                    Ok(EntryDecision::Stop)
                }
                Err(e) => {
                    failure = Some(if any_encrypted {
                        ExtractError::WrongPassword
                    } else {
                        ExtractError::Corrupt(format!("{}: {e}", cand.name))
                    });
                    Err(SzError::Other("aborted".into()))
                }
            }
        });
        if let Some(e) = failure {
            return Err(e);
        }
        if let Err(e) = result {
            return Err(match sevenz_fmt::map_err(e) {
                ExtractError::Corrupt(_) if any_encrypted => ExtractError::WrongPassword,
                other => other,
            });
        }
        if let Some(Some(bytes)) = found {
            return Ok(Some(CoverImage {
                entry_name: cand.name,
                bytes,
            }));
        }
    }
    Ok(None)
}

pub(crate) fn rar(
    set: &ArchiveSet,
    password: Option<&str>,
    max_bytes: u64,
) -> Result<Option<CoverImage>, ExtractError> {
    let path = &set.volumes[0];
    let open = || match password {
        Some(pw) => Archive::with_password(path, pw),
        None => Archive::new(path),
    };
    let fail = |e| rar_fmt::map_err(e, set, false, false);

    // Headers only: finds missing volumes and encrypted headers, and lists
    // the sizes so that oversized entries are never read.
    let mut raws = Vec::new();
    for (index, header) in open().open_for_listing().map_err(fail)?.enumerate() {
        let h = header.map_err(fail)?;
        if h.is_file() && !rar_fmt::is_symlink(h.file_attr, h.is_directory()) {
            raws.push(Raw {
                index,
                name: h.filename.to_string_lossy().into_owned(),
                size: h.unpacked_size,
            });
        }
    }

    for cand in ordered(raws, max_bytes) {
        let mut archive = open().open_for_processing().map_err(fail)?;
        while let Some(entry) = archive.read_header().map_err(fail)? {
            let h = entry.entry();
            if h.filename.to_string_lossy() != cand.name.as_str() {
                let encrypted = h.is_encrypted();
                archive = entry
                    .skip()
                    .map_err(|e| rar_fmt::map_err(e, set, encrypted, false))?;
                continue;
            }
            let encrypted = h.is_encrypted();
            if h.unpacked_size > max_bytes {
                break;
            }
            // The whole entry is decoded into memory; the header check above
            // is the only bound (unrar offers no capped read).
            let (bytes, _) = entry
                .read()
                .map_err(|e| rar_fmt::map_err(e, set, encrypted, false))?;
            if bytes.len() as u64 > max_bytes {
                break;
            }
            return Ok(Some(CoverImage {
                entry_name: cand.name,
                bytes,
            }));
        }
    }
    Ok(None)
}
