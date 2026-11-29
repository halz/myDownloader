//! Thin seam over `mydownloader-extract` so the orchestration can be tested
//! with a fake.

use mydownloader_extract as ex;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use ex::{
    ArchiveKind, ArchiveSet, ExtractError, ExtractOptions, ExtractProgress, ExtractReport,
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
}
