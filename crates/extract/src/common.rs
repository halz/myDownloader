//! Shared extraction state: progress, cancellation, safe file creation.

use crate::{ExtractError, ExtractProgress};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Process-wide counter so temp names differ between concurrent extractions.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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
    /// Pick a fresh, empty-or-new directory for `out_root` (adds ` (n)`).
    unique_root: bool,
    pub total: u64,
    done: u64,
    pub current: String,
    last_emit: Option<Instant>,
    pub files: usize,
    pub bytes: u64,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    dir_times: Vec<(PathBuf, SystemTime)>,
    buf: Vec<u8>,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(
        archive: String,
        out_root: PathBuf,
        unique_root: bool,
        progress: &'a mut dyn FnMut(ExtractProgress),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            archive,
            progress,
            cancel,
            out_root,
            unique_root,
            total: 0,
            done: 0,
            current: String::new(),
            last_emit: None,
            files: 0,
            bytes: 0,
            created_files: Vec::new(),
            created_dirs: Vec::new(),
            dir_times: Vec::new(),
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
        self.dir_times.clear();
    }

    /// The directory the archive is extracted into (valid after `create_root`).
    pub(crate) fn out_root(&self) -> &Path {
        &self.out_root
    }

    /// Removes everything the current attempt created: only files this run
    /// moved into place and directories this run made (and only while they are
    /// empty, so nothing that appeared there meanwhile is touched).
    pub(crate) fn cleanup_attempt(&mut self) {
        for f in self.created_files.drain(..) {
            let _ = fs::remove_file(f);
        }
        for d in self.created_dirs.drain(..).rev() {
            let _ = fs::remove_dir(d);
        }
        self.dir_times.clear();
    }

    /// Restores the modification time of directories this run created.
    /// Best effort; deepest directories first.
    pub(crate) fn apply_dir_times(&mut self) {
        for (dir, t) in self.dir_times.drain(..).rev() {
            set_dir_mtime(&dir, t);
        }
    }

    /// Creates `path` and missing parents, remembering what was created.
    fn mkdirs_tracked(&mut self, path: &Path) -> io::Result<()> {
        let mut missing = Vec::new();
        let mut cur = Some(path);
        while let Some(p) = cur {
            if p.as_os_str().is_empty() || p.exists() {
                break;
            }
            missing.push(p.to_path_buf());
            cur = p.parent();
        }
        for p in missing.into_iter().rev() {
            match fs::create_dir(&p) {
                Ok(()) => self.created_dirs.push(p),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && p.is_dir() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Creates `out_root` (and parents) if needed. With `unique_root` an
    /// existing non-empty directory is never reused: `<name> (1)`, `(2)`... is
    /// used instead and `out_root` updated to it.
    pub(crate) fn create_root(&mut self) -> Result<(), ExtractError> {
        if !self.unique_root {
            let root = self.out_root.clone();
            self.mkdirs_tracked(&root)?;
            return Ok(());
        }
        let base = self.out_root.clone();
        if let Some(parent) = base.parent() {
            self.mkdirs_tracked(parent)?;
        }
        for n in 0..10_000u32 {
            let cand = if n == 0 {
                base.clone()
            } else {
                suffixed(&base, n)
            };
            match fs::create_dir(&cand) {
                Ok(()) => {
                    self.created_dirs.push(cand.clone());
                    self.out_root = cand;
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // An existing real directory with nothing in it is harmless to reuse.
                    let md = fs::symlink_metadata(&cand)?;
                    if md.is_dir() && fs::read_dir(&cand)?.next().is_none() {
                        self.out_root = cand;
                        return Ok(());
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(ExtractError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("no free folder name next to {}", base.display()),
        )))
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

    pub(crate) fn make_dir(
        &mut self,
        rel: &Path,
        mtime: Option<SystemTime>,
    ) -> Result<(), ExtractError> {
        let dir = self.ensure_dir(rel)?;
        if let Some(t) = mtime {
            // Only directories this run created get their time restored.
            if self.created_dirs.contains(&dir) {
                self.dir_times.push((dir, t));
            }
        }
        Ok(())
    }

    /// Reserves a uniquely named temporary file next to the final destination
    /// of `rel` (created with create-new semantics, so it is ours alone).
    /// Returns `(tmp, wanted destination)`.
    pub(crate) fn begin_file(&mut self, rel: &Path) -> Result<(PathBuf, PathBuf), ExtractError> {
        let parent_rel = rel.parent().unwrap_or_else(|| Path::new(""));
        let parent = self.ensure_dir(parent_rel)?;
        let name = rel
            .file_name()
            .ok_or_else(|| ExtractError::UnsafePath(rel.display().to_string()))?;
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..1000 {
            let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp = parent.join(format!(
                ".mdl-extract-{}-{:x}-{}.tmp",
                std::process::id(),
                nanos,
                n
            ));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
            {
                Ok(_) => return Ok((tmp, parent.join(name))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(ExtractError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not reserve a temporary file name",
        )))
    }

    /// Moves a completely written temporary file to `dest` without ever
    /// replacing something that already exists: if `dest` is taken (by a file
    /// from before this run, by another extraction racing us, or by an earlier
    /// entry of this archive) the file lands as `name (1).ext`, `name (2).ext`...
    pub(crate) fn commit_file(
        &mut self,
        tmp: &Path,
        dest: &Path,
        size: u64,
        mtime: Option<SystemTime>,
    ) -> Result<(), ExtractError> {
        // Whatever the decoder produced must be a plain file.
        match fs::symlink_metadata(tmp) {
            Ok(md) if md.file_type().is_symlink() => {
                let _ = fs::remove_file(tmp);
                return Err(ExtractError::UnsafePath(format!(
                    "{} (symbolic link)",
                    dest.display()
                )));
            }
            Ok(_) => {}
            Err(e) => {
                let _ = fs::remove_file(tmp);
                return Err(e.into());
            }
        }
        if let Some(t) = mtime {
            set_file_mtime(tmp, t);
        }
        let mut result = Err(io::Error::other("unreachable"));
        for n in 0..10_000u32 {
            let cand = if n == 0 {
                dest.to_path_buf()
            } else {
                suffixed(dest, n)
            };
            match place_no_replace(tmp, &cand) {
                Ok(()) => {
                    result = Ok(cand);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        let _ = fs::remove_file(tmp);
        match result {
            Ok(final_path) => {
                self.created_files.push(final_path);
                self.files += 1;
                self.bytes += size;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Streams `reader` into the file for `rel`.
    pub(crate) fn write_file(
        &mut self,
        rel: &Path,
        reader: &mut dyn Read,
        mtime: Option<SystemTime>,
    ) -> Result<u64, CopyError> {
        let (tmp, dest) = self.begin_file(rel)?;
        match self.copy_into(&tmp, reader) {
            Ok(n) => {
                self.commit_file(&tmp, &dest, n, mtime)?;
                Ok(n)
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    fn copy_into(&mut self, tmp: &Path, reader: &mut dyn Read) -> Result<u64, CopyError> {
        let mut file = File::create(tmp)?; // our own reserved temp file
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

/// `name (n).ext` next to `path`.
fn suffixed(path: &Path, n: u32) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(ext) => format!("{stem} ({n}).{}", ext.to_string_lossy()),
        None => format!("{stem} ({n})"),
    };
    path.with_file_name(name)
}

/// Gives `tmp` the name `dest` unless `dest` exists (`AlreadyExists`).
/// A hard link is atomic and never replaces; where links are unsupported
/// (exFAT, some network shares) the name is first claimed with create-new and
/// our own empty claim file is then replaced by the finished file.
fn place_no_replace(tmp: &Path, dest: &Path) -> io::Result<()> {
    match fs::hard_link(tmp, dest) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    if let Err(e) = fs::rename(tmp, dest) {
        let _ = fs::remove_file(dest); // remove only our own empty claim
        return Err(e);
    }
    Ok(())
}

/// Best effort: failures are ignored on purpose.
fn set_file_mtime(path: &Path, t: SystemTime) {
    if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(t);
    }
}

/// Best effort: failures are ignored on purpose.
fn set_dir_mtime(path: &Path, t: SystemTime) {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS is required to open a directory.
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(0x0200_0000)
            .open(path)
    };
    #[cfg(not(windows))]
    let f = File::open(path);
    if let Ok(f) = f {
        let _ = f.set_modified(t);
    }
}

/// DOS date/time (local time, no zone) to a `SystemTime`.
pub(crate) fn dos_local_to_system_time(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
) -> Option<SystemTime> {
    use chrono::{Local, NaiveDate, TimeZone};
    let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, min, sec)?;
    let local = Local.from_local_datetime(&naive).earliest()?;
    Some(local.into())
}
