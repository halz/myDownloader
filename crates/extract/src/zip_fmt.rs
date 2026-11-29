//! zip extraction (single file or concatenated `.zip.001` volumes).

use crate::common::{CopyError, Ctx};
use crate::concat::open_stream;
use crate::detect::next_volume_path;
use crate::names::{decode_zip_name, entry_rel_path};
use crate::{ArchiveSet, ExtractError};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::extra_fields::ExtraField;
use zip::result::ZipError;
use zip::ZipArchive;

struct Planned {
    index: usize,
    name: String,
    rel: Option<PathBuf>,
    is_dir: bool,
    skip: bool,
    size: u64,
    encrypted: bool,
    mtime: Option<SystemTime>,
}

/// Modification time of an entry. Prefers the UTC fields (NTFS, extended
/// timestamp); the plain DOS time has no zone and is read as local time.
fn entry_mtime<R: std::io::Read>(e: &zip::read::ZipFile<'_, R>) -> Option<SystemTime> {
    let mut ut = None;
    let mut ntfs = None;
    for f in e.extra_data_fields() {
        match f {
            ExtraField::ExtendedTimestamp(t) => {
                ut = ut.or(t
                    .mod_time()
                    .map(|s| UNIX_EPOCH + Duration::from_secs(s as u64)))
            }
            ExtraField::Ntfs(n) => {
                // FILETIME: 100 ns ticks since 1601-01-01.
                const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
                let m = n.mtime();
                if m >= EPOCH_DIFF_100NS {
                    ntfs = ntfs.or(Some(
                        UNIX_EPOCH + Duration::from_nanos((m - EPOCH_DIFF_100NS) * 100),
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(t) = ut.or(ntfs) {
        return Some(t);
    }
    let d = e.last_modified()?;
    crate::common::dos_local_to_system_time(
        d.year().into(),
        d.month().into(),
        d.day().into(),
        d.hour().into(),
        d.minute().into(),
        d.second().into(),
    )
}

pub(crate) fn map_open_err(e: ZipError, set: &ArchiveSet) -> ExtractError {
    match e {
        ZipError::Io(e) => ExtractError::Io(e),
        ZipError::InvalidArchive(msg) => {
            if set.volumes.len() > 1 {
                if let Some(next) = set.volumes.last().and_then(|l| next_volume_path(l)) {
                    // The end-of-archive records live in the last volume; if they
                    // cannot be found a trailing volume is most likely missing.
                    return ExtractError::MissingVolume(
                        next.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            ExtractError::Corrupt(msg.to_string())
        }
        ZipError::UnsupportedArchive(msg) => ExtractError::Unsupported(msg.to_string()),
        other => ExtractError::Corrupt(other.to_string()),
    }
}

/// Maps a failure to open one entry (wrong / missing password, unsupported
/// method, damage).
pub(crate) fn map_entry_err(e: ZipError, name: &str) -> ExtractError {
    match e {
        ZipError::InvalidPassword => ExtractError::WrongPassword,
        ZipError::UnsupportedArchive(m) if m == ZipError::PASSWORD_REQUIRED => {
            ExtractError::WrongPassword
        }
        ZipError::UnsupportedArchive(m) => ExtractError::Unsupported(format!("{name}: {m}")),
        ZipError::Io(e) => ExtractError::Io(e),
        e => ExtractError::Corrupt(format!("{name}: {e}")),
    }
}

pub(crate) fn extract(
    set: &ArchiveSet,
    ctx: &mut Ctx<'_>,
    password: Option<&str>,
) -> Result<(), ExtractError> {
    let stream = open_stream(&set.volumes)?;
    let mut zip = ZipArchive::new(stream).map_err(|e| map_open_err(e, set))?;

    // Validate every name first so an unsafe entry aborts before any write.
    let mut plan = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let e = zip
            .by_index_data(index)
            .map_err(|e| ExtractError::Corrupt(e.to_string()))?;
        let name = decode_zip_name(e.name_raw());
        let rel = entry_rel_path(&name)?;
        let is_dir = e.is_dir() || name.ends_with('/') || name.ends_with('\\');
        let skip = e.is_symlink();
        let size = e.size();
        let encrypted = e.encrypted();
        drop(e);
        let mtime = zip
            .by_index_raw(index)
            .ok()
            .and_then(|raw| entry_mtime(&raw));
        if !is_dir && !skip && rel.is_some() {
            ctx.total += size;
        }
        plan.push(Planned {
            index,
            name,
            rel,
            is_dir,
            skip,
            size,
            encrypted,
            mtime,
        });
    }

    let mut encrypted_ok = false;
    for p in plan {
        ctx.check_cancel()?;
        let Some(rel) = p.rel else { continue };
        if p.skip {
            continue;
        }
        if p.is_dir {
            ctx.make_dir(&rel, p.mtime)?;
            continue;
        }
        ctx.start_entry(&p.name);
        let opened = match password {
            Some(pw) => zip.by_index_decrypt(p.index, pw.as_bytes()),
            None => zip.by_index(p.index),
        };
        let mut file = match opened {
            Ok(f) => f,
            Err(e) => return Err(map_entry_err(e, &p.name)),
        };
        match ctx.write_file(&rel, &mut file, p.mtime) {
            Ok(_) => {
                if p.encrypted && p.size > 0 {
                    encrypted_ok = true;
                }
            }
            Err(CopyError::Fail(e)) => return Err(e),
            Err(CopyError::Read(e)) => {
                // A wrong ZipCrypto password can slip past the header check and
                // only shows up as garbage / CRC failure on the first encrypted entry.
                if p.encrypted && !encrypted_ok {
                    return Err(ExtractError::WrongPassword);
                }
                return Err(ExtractError::Corrupt(format!("{}: {e}", p.name)));
            }
        }
    }
    Ok(())
}
