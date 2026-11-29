//! zip extraction (single file or concatenated `.zip.001` volumes).

use crate::common::{CopyError, Ctx};
use crate::concat::open_stream;
use crate::detect::next_volume_path;
use crate::names::{decode_zip_name, entry_rel_path};
use crate::{ArchiveSet, ExtractError};
use std::path::PathBuf;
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
}

fn map_open_err(e: ZipError, set: &ArchiveSet) -> ExtractError {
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
            encrypted: e.encrypted(),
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
            ctx.make_dir(&rel)?;
            continue;
        }
        ctx.start_entry(&p.name);
        let opened = match password {
            Some(pw) => zip.by_index_decrypt(p.index, pw.as_bytes()),
            None => zip.by_index(p.index),
        };
        let mut file = match opened {
            Ok(f) => f,
            Err(ZipError::InvalidPassword) => return Err(ExtractError::WrongPassword),
            Err(ZipError::UnsupportedArchive(m)) if m == ZipError::PASSWORD_REQUIRED => {
                return Err(ExtractError::WrongPassword)
            }
            Err(ZipError::UnsupportedArchive(m)) => {
                return Err(ExtractError::Unsupported(format!("{}: {m}", p.name)))
            }
            Err(ZipError::Io(e)) => return Err(ExtractError::Io(e)),
            Err(e) => return Err(ExtractError::Corrupt(format!("{}: {e}", p.name))),
        };
        match ctx.write_file(&rel, &mut file) {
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
