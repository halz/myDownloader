//! rar extraction through the UnRAR library (RAR4 and RAR5).

use crate::common::Ctx;
use crate::detect::next_volume_path;
use crate::names::entry_rel_path;
use crate::{ArchiveSet, ExtractError};
use std::time::SystemTime;
use unrar::error::{Code, UnrarError};
use unrar::Archive;

fn missing_next(set: &ArchiveSet) -> ExtractError {
    match set.volumes.last().and_then(|l| next_volume_path(l)) {
        Some(next) => ExtractError::MissingVolume(
            next.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ),
        None => ExtractError::Corrupt("could not open next volume".into()),
    }
}

pub(crate) fn map_err(
    e: UnrarError,
    set: &ArchiveSet,
    entry_encrypted: bool,
    encrypted_ok: bool,
) -> ExtractError {
    match e.code {
        Code::MissingPassword | Code::BadPassword => ExtractError::WrongPassword,
        // RAR4 cannot verify a password up front: wrong passwords surface as bad data.
        Code::BadData if entry_encrypted && !encrypted_ok => ExtractError::WrongPassword,
        Code::EOpen => missing_next(set),
        Code::ECreate | Code::EWrite | Code::EClose => {
            ExtractError::Io(std::io::Error::other(e.to_string()))
        }
        Code::NoMemory => ExtractError::Io(std::io::Error::other("out of memory")),
        Code::UnknownFormat => ExtractError::Unsupported(e.to_string()),
        _ => ExtractError::Corrupt(e.to_string()),
    }
}

/// An attribute value that marks a unix symbolic link (mode `S_IFLNK`).
pub(crate) fn is_symlink(attr: u32, is_dir: bool) -> bool {
    !is_dir && attr & 0xF000 == 0xA000 && attr & 0x10 == 0
}

pub(crate) fn extract(
    set: &ArchiveSet,
    ctx: &mut Ctx<'_>,
    password: Option<&str>,
) -> Result<(), ExtractError> {
    let path = &set.volumes[0];
    let open = || match password {
        Some(pw) => Archive::with_password(path, pw),
        None => Archive::new(path),
    };

    // Pass 1: headers only. Validates names, sums sizes, detects missing
    // volumes and encrypted headers before anything is written.
    let listing = open()
        .open_for_listing()
        .map_err(|e| map_err(e, set, false, false))?;
    for header in listing {
        let h = header.map_err(|e| map_err(e, set, false, false))?;
        let name = h.filename.to_string_lossy();
        entry_rel_path(&name)?;
        if h.is_file() && !is_symlink(h.file_attr, h.is_directory()) {
            ctx.total += h.unpacked_size;
        }
    }

    // Pass 2: extract entry by entry.
    let mut archive = open()
        .open_for_processing()
        .map_err(|e| map_err(e, set, false, false))?;
    let mut encrypted_ok = false;
    loop {
        ctx.check_cancel()?;
        let Some(entry) = archive
            .read_header()
            .map_err(|e| map_err(e, set, false, false))?
        else {
            break;
        };
        let h = entry.entry();
        let name = h.filename.to_string_lossy().into_owned();
        let size = h.unpacked_size;
        let encrypted = h.is_encrypted();
        let is_dir = h.is_directory();
        let skip = is_symlink(h.file_attr, is_dir);
        let mtime = dos_time(h.file_time);
        let rel = entry_rel_path(&name)?;
        let Some(rel) = rel.filter(|_| !skip) else {
            archive = entry
                .skip()
                .map_err(|e| map_err(e, set, encrypted, encrypted_ok))?;
            continue;
        };
        if is_dir {
            ctx.make_dir(&rel, mtime)?;
            archive = entry
                .skip()
                .map_err(|e| map_err(e, set, encrypted, encrypted_ok))?;
            continue;
        }
        ctx.start_entry(&name);
        let (tmp, dest) = ctx.begin_file(&rel)?;
        match entry.extract_to(&tmp) {
            Ok(next) => {
                archive = next;
                ctx.commit_file(&tmp, &dest, size, mtime)?;
                ctx.tick(size);
                if encrypted && size > 0 {
                    encrypted_ok = true;
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(map_err(e, set, encrypted, encrypted_ok));
            }
        }
    }
    Ok(())
}

/// UnRAR reports modification times as DOS date/time (local time, 2 s steps).
fn dos_time(t: u32) -> Option<SystemTime> {
    if t == 0 {
        return None;
    }
    let (date, time) = (t >> 16, t & 0xFFFF);
    crate::common::dos_local_to_system_time(
        1980 + (date >> 9) as i32,
        (date >> 5) & 0xF,
        date & 0x1F,
        time >> 11,
        (time >> 5) & 0x3F,
        (time & 0x1F) * 2,
    )
}
