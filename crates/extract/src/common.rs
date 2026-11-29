//! Shared extraction state: progress, cancellation, safe file creation.

use crate::{ExtractError, ExtractProgress};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EMIT_INTERVAL: Duration = Duration::from_millis(250);
const BUF_SIZE: usize = 256 * 1024;

/// Failure while copying one entry: either reading the archive data or
/// something on our side (disk, cancel).
pub(crate) enum CopyError {
    Read(io::Error),
    Fail(ExtractError),
}

impl From<ExtractError> for CopyError {
    fn from(e: ExtractError) -> Self {
        CopyError::Fail(e)
    }
}

impl From<io::Error> for CopyError {
    fn from(e: io::Error) -> Self {
        CopyError::Fail(ExtractError::Io(e))
    }
}

pub(crate) struct Ctx<'a> {
    archive: String,
    progress: &'a mut dyn FnMut(ExtractProgress),
    cancel: &'a AtomicBool,
    out_root: PathBuf,
    pub total: u64,
    done: u64,
    pub current: String,
    last_emit: Option<Instant>,
    pub files: usize,
    pub bytes: u64,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    tmp_counter: u32,
    buf: Vec<u8>,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(
        archive: String,
        out_root: PathBuf,
        progress: &'a mut dyn FnMut(ExtractProgress),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            archive,
            progress,
            cancel,
            out_root,
            total: 0,
            done: 0,
            current: String::new(),
            last_emit: None,
            files: 0,
            bytes: 0,
            created_files: Vec::new(),
            created_dirs: Vec::new(),
            tmp_counter: 0,
            buf: Vec::new(),
        }
    }

    pub(crate) fn check_cancel(&self) -> Result<(), ExtractError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(ExtractError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.done as f64 / self.total as f64).min(1.0) as f32
        }
    }

    fn emit(&mut self, force: bool) {
        let now = Instant::now();
        if !force {
            if let Some(last) = self.last_emit {
                if now.duration_since(last) < EMIT_INTERVAL {
                    return;
                }
            }
        }
        self.last_emit = Some(now);
        let p = ExtractProgress {
            archive: self.archive.clone(),
            current_file: self.current.clone(),
            fraction: if force {
                1.0
            } else {
                self.fraction().min(0.999_999)
            },
        };
        (self.progress)(p);
    }

    /// Announces the entry about to be written (throttled).
    pub(crate) fn start_entry(&mut self, name: &str) {
        self.current.clear();
        self.current.push_str(name);
        self.emit(false);
    }

    pub(crate) fn tick(&mut self, n: u64) {
        self.done += n;
        self.emit(false);
    }

    /// Final progress call at 1.0.
    pub(crate) fn finish_progress(&mut self) {
        self.emit(true);
    }

    /// Called at the start of every password attempt.
    pub(crate) fn reset_attempt(&mut self) {
        self.total = 0;
        self.done = 0;
        self.files = 0;
        self.bytes = 0;
        self.created_files.clear();
        self.created_dirs.clear();
    }

    /// Removes everything the current attempt created.
    pub(crate) fn cleanup_attempt(&mut self) {
        for f in self.created_files.drain(..) {
            let _ = fs::remove_file(f);
        }
        for d in self.created_dirs.drain(..).rev() {
            let _ = fs::remove_dir(d);
        }
    }

    /// Creates `out_root` (and parents) if needed.
    pub(crate) fn create_root(&mut self) -> Result<(), ExtractError> {
        let mut missing = Vec::new();
        let mut cur = Some(self.out_root.as_path());
        while let Some(p) = cur {
            if p.as_os_str().is_empty() || p.exists() {
                break;
            }
            missing.push(p.to_path_buf());
            cur = p.parent();
        }
        fs::create_dir_all(&self.out_root)?;
        self.created_dirs.extend(missing.into_iter().rev());
        Ok(())
    }

    /// Makes sure `rel_dir` exists below the output root as real directories.
    pub(crate) fn ensure_dir(&mut self, rel_dir: &Path) -> Result<PathBuf, ExtractError> {
        let mut cur = self.out_root.clone();
        for comp in rel_dir.components() {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(md) if md.file_type().is_symlink() => {
                    return Err(ExtractError::UnsafePath(format!(
                        "{} (passes through a symbolic link)",
                        rel_dir.display()
                    )));
                }
                Ok(md) if md.is_dir() => {}
                Ok(_) => {
                    return Err(ExtractError::Io(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} exists and is not a directory", cur.display()),
                    )));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)?;
                    self.created_dirs.push(cur.clone());
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(cur)
    }

    pub(crate) fn make_dir(&mut self, rel: &Path) -> Result<(), ExtractError> {
        self.ensure_dir(rel).map(|_| ())
    }

    /// Reserves a temporary file next to the final destination of `rel`.
    pub(crate) fn begin_file(&mut self, rel: &Path) -> Result<(PathBuf, PathBuf), ExtractError> {
        let parent_rel = rel.parent().unwrap_or_else(|| Path::new(""));
        let parent = self.ensure_dir(parent_rel)?;
        let name = rel
            .file_name()
            .ok_or_else(|| ExtractError::UnsafePath(rel.display().to_string()))?;
        self.tmp_counter += 1;
        let tmp = parent.join(format!(".mdl-extract-{}.tmp", self.tmp_counter));
        Ok((tmp, parent.join(name)))
    }

    /// Moves a completely written temporary file onto its destination.
    pub(crate) fn commit_file(
        &mut self,
        tmp: &Path,
        dest: &Path,
        size: u64,
    ) -> Result<(), ExtractError> {
        // Whatever the decoder produced must be a plain file.
        if fs::symlink_metadata(tmp)?.file_type().is_symlink() {
            let _ = fs::remove_file(tmp);
            return Err(ExtractError::UnsafePath(format!(
                "{} (symbolic link)",
                dest.display()
            )));
        }
        match fs::symlink_metadata(dest) {
            Ok(md) if md.is_dir() => {
                let _ = fs::remove_file(tmp);
                return Err(ExtractError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is a directory", dest.display()),
                )));
            }
            Ok(_) => {
                // Existing file or symlink: replace it, never write through it.
                fs::remove_file(dest)?;
            }
            Err(_) => {}
        }
        if let Err(e) = fs::rename(tmp, dest) {
            let _ = fs::remove_file(tmp);
            return Err(e.into());
        }
        self.created_files.push(dest.to_path_buf());
        self.files += 1;
        self.bytes += size;
        Ok(())
    }

    /// Streams `reader` into the file for `rel`.
    pub(crate) fn write_file(
        &mut self,
        rel: &Path,
        reader: &mut dyn Read,
    ) -> Result<u64, CopyError> {
        let (tmp, dest) = self.begin_file(rel)?;
        match self.copy_into(&tmp, reader) {
            Ok(n) => {
                self.commit_file(&tmp, &dest, n)?;
                Ok(n)
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    fn copy_into(&mut self, tmp: &Path, reader: &mut dyn Read) -> Result<u64, CopyError> {
        let mut file = File::create(tmp)?;
        let mut buf = std::mem::take(&mut self.buf);
        buf.resize(BUF_SIZE, 0);
        let mut total = 0u64;
        let result = loop {
            if let Err(e) = self.check_cancel() {
                break Err(CopyError::Fail(e));
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break Ok(total),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(CopyError::Read(e)),
            };
            if let Err(e) = file.write_all(&buf[..n]) {
                break Err(e.into());
            }
            total += n as u64;
            self.tick(n as u64);
        };
        self.buf = buf;
        let result = result?;
        file.flush()?;
        Ok(result)
    }
}
