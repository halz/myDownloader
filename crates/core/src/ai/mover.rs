//! Moving a file without ever replacing another one.

use md5::{Digest, Md5};
use std::io::{self, Read, Write};
use std::path::Path;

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

/// Moves `src` to `dst`. Fails with `AlreadyExists` when `dst` exists (it is
/// never overwritten). On the same file system the file is hard-linked and
/// the old name removed; otherwise (or with `force_copy`) it is copied to a
/// newly created `dst`, verified by size and MD5, and only then deleted.
pub fn move_no_replace(src: &Path, dst: &Path, force_copy: bool) -> io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if !force_copy {
        match std::fs::hard_link(src, dst) {
            Ok(()) => {
                if let Err(e) = std::fs::remove_file(src) {
                    let _ = std::fs::remove_file(dst);
                    return Err(e);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {} // other file system, no hard links: copy
        }
    }
    let mut input = std::fs::File::open(src)?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    let result = (|| -> io::Result<()> {
        io::copy(&mut input, &mut out)?;
        out.flush()?;
        out.sync_all()?;
        drop(out);
        if md5_of(src)? != md5_of(dst)? {
            return Err(io::Error::other("the copy does not match the original"));
        }
        Ok(())
    })();
    match result {
        Ok(()) => std::fs::remove_file(src),
        Err(e) => {
            let _ = std::fs::remove_file(dst);
            Err(e)
        }
    }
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
}
