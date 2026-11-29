//! Archive detection and extraction (zip / 7z / rar), including split volumes
//! and password-protected archives.
//!
//! The API is blocking: call it from a blocking thread (e.g. `spawn_blocking`).
//! The public types and function signatures in this file are a fixed contract
//! used by `mydownloader-core`; implementations may be moved into submodules.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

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

/// Groups the given files into archive sets by file name.
///
/// Recognised: `.zip`, `.7z`, `.rar`, and split forms `.partN.rar` (any zero
/// padding), legacy `.rar` + `.r00`.., `.7z.001`.., `.zip.001`... Files that are
/// not archives are ignored. Only sets whose first volume is present are
/// returned; a gap in the middle is reported by [`extract_set`] as
/// [`ExtractError::MissingVolume`].
pub fn find_archive_sets(_files: &[PathBuf]) -> Vec<ArchiveSet> {
    Vec::new()
}

/// Extracts one archive set into `dest_dir` (or a subfolder, see options).
///
/// `progress` is called at most a few times per second. `cancel` is polled
/// between entries/blocks; when set, partially written output of the current
/// entry is removed and [`ExtractError::Cancelled`] is returned.
pub fn extract_set(
    _set: &ArchiveSet,
    _dest_dir: &Path,
    _options: &ExtractOptions,
    _progress: &mut dyn FnMut(ExtractProgress),
    _cancel: &AtomicBool,
) -> Result<ExtractReport, ExtractError> {
    Err(ExtractError::Unsupported("not implemented".into()))
}
