//! Moving a file without ever replacing another one, and without a
//! half-written file ever carrying its final name.

use md5::{Digest, Md5};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Test hook: lets a test stop the move at a named step, leaving the file
/// system exactly as a process that died there would. Production code never
/// sets it.
#[derive(Clone)]
pub struct Fault {
    at: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Copy chunk size (small, so a copy can be interrupted half-way).
    pub chunk: usize,
}

impl Fault {
    pub fn new(chunk: usize, at: impl Fn(&str) -> bool + Send + Sync + 'static) -> Fault {
        Fault {
            at: Arc::new(at),
            chunk: chunk.max(1),
        }
    }
    /// True when the process "dies" at `point`.
    pub fn crash_at(&self, point: &str) -> bool {
        (self.at)(point)
    }
}

impl std::fmt::Debug for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fault")
    }
}

#[derive(Debug)]
struct SimulatedCrash;

impl std::fmt::Display for SimulatedCrash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "simulated crash")
    }
}

impl std::error::Error for SimulatedCrash {}

/// Was this error a simulated crash (see [`Fault`])?
pub fn is_crash(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<SimulatedCrash>())
}

fn hit(fault: Option<&Fault>, point: &str) -> io::Result<()> {
    match fault {
        Some(f) if f.crash_at(point) => Err(io::Error::other(SimulatedCrash)),
        _ => Ok(()),
    }
}

fn md5_of(p: &Path) -> io::Result<(u64, [u8; 16])> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        h.update(&buf[..r]);
        n += r as u64;
    }
    Ok((n, h.finalize().into()))
}

/// `<size>:<md5>` of a file: what identifies the staged book across a crash.
pub fn signature(p: &Path) -> io::Result<String> {
    let (n, h) = md5_of(p)?;
    Ok(format!("{n}:{}", hex(&h)))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Makes a new directory entry durable (best effort: not every platform
/// can sync a directory).
pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Gives a verified temporary copy its real name (never replacing), makes
/// the name durable and drops the temporary name.
pub fn promote(tmp: &Path, dst: &Path) -> io::Result<()> {
    publish(tmp, dst)?;
    if let Some(dir) = dst.parent() {
        sync_dir(dir);
    }
    if tmp.exists() {
        std::fs::remove_file(tmp)?;
    }
    Ok(())
}

/// Do both files hold the same bytes?
pub fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    Ok(md5_of(a)? == md5_of(b)?)
}

/// Where the copy of `dst` is written before it is given its real name.
pub fn tmp_path(dst: &Path) -> PathBuf {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dst.with_file_name(format!(".{name}.aitmp"))
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Gives `tmp` the name `dst` without ever replacing something: a hard link
/// (fails when `dst` exists) where the file system has them, otherwise a
/// check followed by a rename.
fn publish(tmp: &Path, dst: &Path) -> io::Result<()> {
    match std::fs::hard_link(tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            if exists(dst) {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            std::fs::rename(tmp, dst)
        }
    }
}

/// Moves `src` to `dst`. Fails with `AlreadyExists` when `dst` exists (it is
/// never overwritten).
pub fn move_no_replace(src: &Path, dst: &Path, force_copy: bool) -> io::Result<()> {
    move_with(src, dst, force_copy, None)
}

/// [`move_no_replace`] with an optional [`Fault`].
///
/// On the same file system the file is hard-linked and the old name removed:
/// `dst` appears complete in one step. Otherwise (or with `force_copy`) it is
/// copied to a temporary name beside `dst`, verified by size and MD5, given
/// its real name without replacing anything and only then is the original
/// deleted. At no moment does a partial file carry the final name; a copy
/// that was interrupted leaves only the temporary file (`tmp_path`).
pub fn move_with(
    src: &Path,
    dst: &Path,
    force_copy: bool,
    fault: Option<&Fault>,
) -> io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if exists(dst) {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    if !force_copy {
        match std::fs::hard_link(src, dst) {
            Ok(()) => {
                hit(fault, "linked")?;
                if let Some(dir) = dst.parent() {
                    sync_dir(dir);
                }
                if let Err(e) = std::fs::remove_file(src) {
                    let _ = std::fs::remove_file(dst);
                    return Err(e);
                }
                hit(fault, "src_removed")?;
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {} // other file system, no hard links: copy
        }
    }
    let tmp = tmp_path(dst);
    let _ = std::fs::remove_file(&tmp);
    let result = (|| -> io::Result<()> {
        let mut input = std::fs::File::open(src)?;
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut buf = vec![0u8; fault.map(|f| f.chunk).unwrap_or(1 << 20)];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            out.flush()?;
            hit(fault, "chunk")?;
        }
        out.sync_all()?;
        drop(out);
        hit(fault, "copied")?;
        if md5_of(src)? != md5_of(&tmp)? {
            return Err(io::Error::other("the copy does not match the original"));
        }
        hit(fault, "verified")?;
        publish(&tmp, dst)?;
        // The new name must be durable before the original can go.
        if let Some(dir) = dst.parent() {
            sync_dir(dir);
        }
        hit(fault, "linked")?;
        // (after a rename fallback the temporary name is already gone)
        if tmp.exists() {
            std::fs::remove_file(&tmp)?;
        }
        hit(fault, "tmp_removed")?;
        Ok(())
    })();
    if let Err(e) = result {
        if !is_crash(&e) {
            let _ = std::fs::remove_file(&tmp);
        }
        return Err(e);
    }
    std::fs::remove_file(src)?;
    hit(fault, "src_removed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_by_link_and_by_copy_and_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        for force in [false, true] {
            let src = d.path().join(format!("src{force}.zip"));
            std::fs::write(&src, b"book data").unwrap();
            let dst = d.path().join("sub").join(format!("dst{force}.zip"));
            move_no_replace(&src, &dst, force).unwrap();
            assert!(!src.exists());
            assert_eq!(std::fs::read(&dst).unwrap(), b"book data");
            // collision: the existing file is untouched, the source stays
            let src2 = d.path().join(format!("src2{force}.zip"));
            std::fs::write(&src2, b"other").unwrap();
            let e = move_no_replace(&src2, &dst, force).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read(&dst).unwrap(), b"book data");
            assert!(src2.exists());
        }
    }

    #[test]
    fn a_checked_temp_copy_is_promoted_without_replacing_anything() {
        let d = tempfile::tempdir().unwrap();
        let dst = d.path().join("Book 03.zip");
        let tmp = tmp_path(&dst);
        std::fs::write(&tmp, b"book data").unwrap();
        assert_eq!(signature(&tmp).unwrap(), signature(&tmp).unwrap());
        promote(&tmp, &dst).unwrap();
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(&dst).unwrap(), b"book data");
        // something else is there: promoting fails and touches neither file
        let tmp2 = d.path().join(".other.aitmp");
        std::fs::write(&tmp2, b"copy").unwrap();
        let e = promote(&tmp2, &dst).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dst).unwrap(), b"book data");
        assert_eq!(std::fs::read(&tmp2).unwrap(), b"copy");
        // the signature tells files apart by size and content
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::write(&a, b"12345").unwrap();
        std::fs::write(&b, b"12346").unwrap();
        assert_ne!(signature(&a).unwrap(), signature(&b).unwrap());
        assert!(signature(&a).unwrap().starts_with("5:"));
        // syncing a directory that is not there is harmless
        sync_dir(&d.path().join("missing"));
        sync_dir(d.path());
    }
}
