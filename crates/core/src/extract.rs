//! Thin seam over `mydownloader-extract` so the orchestration can be tested
//! with a fake.

use mydownloader_extract as ex;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use ex::{
    ArchiveKind, ArchiveSet, CoverImage, ExtractError, ExtractOptions, ExtractProgress,
    ExtractReport,
};

/// Blocking archive operations (always called from a blocking thread).
pub trait Extractor: Send + Sync + 'static {
    fn find_sets(&self, files: &[PathBuf]) -> Vec<ArchiveSet>;
    fn extract(
        &self,
        set: &ArchiveSet,
        dest_dir: &Path,
        options: &ExtractOptions,
        progress: &mut dyn FnMut(ExtractProgress),
        cancel: &AtomicBool,
    ) -> Result<ExtractReport, ExtractError>;
    /// The first page image of an archive of images, without extracting it.
    fn read_cover(
        &self,
        set: &ArchiveSet,
        passwords: &[String],
        max_bytes: u64,
    ) -> Result<Option<CoverImage>, ExtractError>;
}

/// Delegates to the real `mydownloader-extract` crate.
pub struct RealExtractor;

impl Extractor for RealExtractor {
    fn find_sets(&self, files: &[PathBuf]) -> Vec<ArchiveSet> {
        ex::find_archive_sets(files)
    }
    fn extract(
        &self,
        set: &ArchiveSet,
        dest_dir: &Path,
        options: &ExtractOptions,
        progress: &mut dyn FnMut(ExtractProgress),
        cancel: &AtomicBool,
    ) -> Result<ExtractReport, ExtractError> {
        ex::extract_set(set, dest_dir, options, progress, cancel)
    }
    fn read_cover(
        &self,
        set: &ArchiveSet,
        passwords: &[String],
        max_bytes: u64,
    ) -> Result<Option<CoverImage>, ExtractError> {
        ex::read_cover(set, passwords, max_bytes)
    }
}
