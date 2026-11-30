//! Archive detection and extraction (zip / 7z / rar), including split volumes
//! and password-protected archives.
//!
//! The API is blocking: call it from a blocking thread (e.g. `spawn_blocking`).
//! The public types and function signatures in this file are a fixed contract
//! used by `mydownloader-core`; implementations may be moved into submodules.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

mod common;
mod concat;
mod cover;
mod detect;
mod names;
mod rar_fmt;
mod sevenz_fmt;
mod zip_fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZ,
    Rar,
}

/// One logical archive: a single file, or all volumes of a split archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSet {
    pub kind: ArchiveKind,
    /// Volume files in order. `volumes[0]` is the first volume.
    pub volumes: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractOptions {
    /// Candidate passwords, tried in order after trying without a password.
    pub passwords: Vec<String>,
    /// Extract into `<dest_dir>/<archive base name>/` instead of `dest_dir`.
    pub to_subfolder: bool,
    /// Delete every volume of the set after a fully successful extraction.
    pub delete_archives: bool,
}

#[derive(Debug, Clone)]
pub struct ExtractProgress {
    /// File name of the first volume.
    pub archive: String,
    /// Entry currently being written (path inside the archive).
    pub current_file: String,
    /// Overall progress of this set, 0.0..=1.0.
    pub fraction: f32,
}

#[derive(Debug, Clone)]
pub struct ExtractReport {
    pub output_dir: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("archive is password protected and no candidate password worked")]
    WrongPassword,
    #[error("missing archive volume: {0}")]
    MissingVolume(String),
    #[error("archive is corrupt: {0}")]
    Corrupt(String),
    #[error("archive entry would be written outside the destination: {0}")]
    UnsafePath(String),
    #[error("extraction was cancelled")]
    Cancelled,
    #[error("unsupported archive: {0}")]
    Unsupported(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The first page image of an archive, used as the book's cover.
#[derive(Debug, Clone)]
pub struct CoverImage {
    /// Path of the entry inside the archive.
    pub entry_name: String,
    /// The image file's bytes exactly as stored (JPEG, PNG, WebP, ...).
    pub bytes: Vec<u8>,
}

/// Reads the cover of an archive of page images without extracting it.
///
/// The cover is the first image entry (`.jpg` `.jpeg` `.png` `.webp` `.gif`
/// `.bmp` `.avif`, case-insensitive) in natural order. Entry paths are
/// compared component by component; at every directory level the files come
/// before the sub-directories, and within each group names are ordered
/// naturally (digit runs by value, `2.jpg` before `10.jpg`) and
/// case-insensitively. So a root-level `cover.jpg` wins over `a/001.jpg`, and
/// `a/2.jpg` comes before `a/10.jpg` and before anything in `a/b/`.
///
/// macOS junk (`__MACOSX/`, `._*`, `.DS_Store`, `Thumbs.db`) is never a cover.
/// Entries larger than `max_bytes` are skipped; at most `max_bytes` of one
/// entry are ever held in memory. Returns `Ok(None)` when the archive holds no
/// (small enough) image. Nothing is written to disk. Passwords are tried as in
/// [`extract_set`]; [`ExtractError::WrongPassword`] when none fits,
/// [`ExtractError::MissingVolume`] / [`ExtractError::Corrupt`] as there.
///
/// Only the cover entry is decompressed, except that solid 7z / rar archives
/// must decode everything stored before it.
pub fn read_cover(
    set: &ArchiveSet,
    passwords: &[String],
    max_bytes: u64,
) -> Result<Option<CoverImage>, ExtractError> {
    if set.volumes.is_empty() {
        return Err(ExtractError::Corrupt("archive set has no volumes".into()));
    }
    check_volumes(set)?;
    for pw in password_candidates(passwords.iter().map(String::as_str)) {
        let result = match set.kind {
            ArchiveKind::Zip => cover::zip(set, pw, max_bytes),
            ArchiveKind::SevenZ => cover::sevenz(set, pw, max_bytes),
            ArchiveKind::Rar => cover::rar(set, pw, max_bytes),
        };
        match result {
            Err(ExtractError::WrongPassword) => {}
            other => return other,
        }
    }
    Err(ExtractError::WrongPassword)
}

/// No password first, then each distinct non-empty candidate in order.
fn password_candidates<'a>(passwords: impl Iterator<Item = &'a str>) -> Vec<Option<&'a str>> {
    let mut candidates: Vec<Option<&str>> = vec![None];
    for p in passwords {
        if !p.is_empty() && !candidates.contains(&Some(p)) {
            candidates.push(Some(p));
        }
    }
    candidates
}

/// Groups the given files into archive sets by file name.
///
/// Recognised: `.zip`, `.7z`, `.rar`, and split forms `.partN.rar` (any zero
/// padding), legacy `.rar` + `.r00`.., `.7z.001`.., `.zip.001`... Files that are
/// not archives are ignored. Only sets whose first volume is present are
/// returned; a gap in the middle is reported by [`extract_set`] as
/// [`ExtractError::MissingVolume`].
pub fn find_archive_sets(files: &[PathBuf]) -> Vec<ArchiveSet> {
    detect::find_sets(files)
}

/// Verifies all volumes exist and their numbering has no gap.
fn check_volumes(set: &ArchiveSet) -> Result<(), ExtractError> {
    let file_name = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    if let Some(first) = set.volumes.first().and_then(|v| detect::parse_path(v)) {
        let mut expected = first.index;
        for v in &set.volumes {
            let Some(p) = detect::parse_path(v) else {
                break;
            };
            if expected < p.index {
                return Err(ExtractError::MissingVolume(first.render(expected)));
            }
            expected = p.index + 1;
        }
    }
    for v in &set.volumes {
        if !v.is_file() {
            return Err(ExtractError::MissingVolume(file_name(v)));
        }
    }
    Ok(())
}

/// Extracts one archive set into `dest_dir` (or a subfolder, see options).
///
/// `progress` is called at most a few times per second. `cancel` is polled
/// between entries/blocks; when set, partially written output of the current
/// entry is removed and [`ExtractError::Cancelled`] is returned.
pub fn extract_set(
    set: &ArchiveSet,
    dest_dir: &Path,
    options: &ExtractOptions,
    progress: &mut dyn FnMut(ExtractProgress),
    cancel: &AtomicBool,
) -> Result<ExtractReport, ExtractError> {
    let first = set
        .volumes
        .first()
        .ok_or_else(|| ExtractError::Corrupt("archive set has no volumes".into()))?;
    check_volumes(set)?;

    // With `to_subfolder` the real folder is chosen by `Ctx::create_root`
    // (`<base>`, or `<base> (1)`... when that exists and is not empty).
    let out_root = if options.to_subfolder {
        let base = names::entry_rel_path(&detect::base_name(first))
            .ok()
            .flatten()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".to_string());
        dest_dir.join(base)
    } else {
        dest_dir.to_path_buf()
    };
    let archive_name = first
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut ctx = common::Ctx::new(
        archive_name,
        out_root,
        options.to_subfolder,
        progress,
        cancel,
    );

    let candidates = password_candidates(options.passwords.iter().map(String::as_str));

    let mut done = false;
    for pw in candidates {
        if let Err(e) = ctx.check_cancel() {
            ctx.cleanup_attempt();
            return Err(e);
        }
        ctx.reset_attempt();
        let result = match ctx.create_root() {
            Ok(()) => match set.kind {
                ArchiveKind::Zip => zip_fmt::extract(set, &mut ctx, pw),
                ArchiveKind::SevenZ => sevenz_fmt::extract(set, &mut ctx, pw),
                ArchiveKind::Rar => rar_fmt::extract(set, &mut ctx, pw),
            },
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {
                done = true;
                break;
            }
            // Either way only what this run created is removed.
            Err(ExtractError::WrongPassword) => ctx.cleanup_attempt(),
            Err(e) => {
                ctx.cleanup_attempt();
                return Err(e);
            }
        }
    }
    if !done {
        return Err(ExtractError::WrongPassword);
    }
    ctx.apply_dir_times();
    ctx.finish_progress();

    if options.delete_archives {
        for v in &set.volumes {
            let _ = std::fs::remove_file(v);
        }
    }
    Ok(ExtractReport {
        output_dir: ctx.out_root().to_path_buf(),
        files: ctx.files,
        bytes: ctx.bytes,
    })
}
