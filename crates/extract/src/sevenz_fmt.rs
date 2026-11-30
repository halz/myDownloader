//! 7z extraction (single file or concatenated `.7z.001` volumes).

use crate::common::{CopyError, Ctx};
use crate::concat::open_stream;
use crate::detect::next_volume_path;
use crate::names::entry_rel_path;
use crate::{ArchiveSet, ExtractError};
use sevenz_rust2::{ArchiveReader, Error as SzError, Password};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::time::SystemTime;

fn missing_next(set: &ArchiveSet) -> Option<ExtractError> {
    let next = set.volumes.last().and_then(|l| next_volume_path(l))?;
    Some(ExtractError::MissingVolume(
        next.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    ))
}

/// The signature header names where the end header lives; if that is beyond the
/// data we have, the trailing volume(s) are missing.
pub(crate) fn check_truncated(set: &ArchiveSet) -> Result<(), ExtractError> {
    if set.volumes.len() < 2 {
        return Ok(());
    }
    let mut total = 0u64;
    for v in &set.volumes {
        total += std::fs::metadata(v)?.len();
    }
    let mut head = [0u8; 32];
    let mut f = File::open(&set.volumes[0])?;
    f.seek(SeekFrom::Start(0))?;
    if f.read_exact(&mut head).is_err() || &head[..6] != b"7z\xBC\xAF\x27\x1C" {
        return Ok(()); // let the decoder report it
    }
    let off = u64::from_le_bytes(head[12..20].try_into().unwrap());
    let len = u64::from_le_bytes(head[20..28].try_into().unwrap());
    if len > 0 && 32u64.saturating_add(off).saturating_add(len) > total {
        if let Some(e) = missing_next(set) {
            return Err(e);
        }
    }
    Ok(())
}

pub(crate) fn map_err(e: SzError) -> ExtractError {
    match e {
        SzError::PasswordRequired | SzError::MaybeBadPassword(_) => ExtractError::WrongPassword,
        SzError::Io(e, ctx) if !matches!(e.kind(), std::io::ErrorKind::InvalidData) => {
            let _ = ctx;
            ExtractError::Io(e)
        }
        SzError::FileOpen(e, _) => ExtractError::Io(e),
        SzError::UnsupportedCompressionMethod(m) => ExtractError::Unsupported(m),
        SzError::Unsupported(m) => ExtractError::Unsupported(m.into_owned()),
        other => ExtractError::Corrupt(format!("{other:?}")),
    }
}

pub(crate) fn extract(
    set: &ArchiveSet,
    ctx: &mut Ctx<'_>,
    password: Option<&str>,
) -> Result<(), ExtractError> {
    check_truncated(set)?;
    let stream = open_stream(&set.volumes)?;
    let pw = password.map(Password::new).unwrap_or_else(Password::empty);
    let mut reader = ArchiveReader::new(stream, pw).map_err(map_err)?;

    let any_encrypted = {
        let a = reader.archive();
        (0..a.files.len()).any(|i| a.is_file_encrypted(i))
    };
    // Validate names and compute the total before writing anything.
    for e in &reader.archive().files {
        entry_rel_path(e.name())?;
        if e.has_stream() && !e.is_directory() && !is_symlink(e.windows_attributes()) {
            ctx.total += e.size();
        }
    }

    let mut failure: Option<ExtractError> = None;
    let mut encrypted_ok = false;
    let result = reader.for_each_entries(|entry, data| {
        let step = (|| -> Result<(), ExtractError> {
            ctx.check_cancel()?;
            if entry.is_anti_item() || is_symlink(entry.windows_attributes()) {
                return Ok(());
            }
            let Some(rel) = entry_rel_path(entry.name())? else {
                return Ok(());
            };
            if entry.is_directory() {
                return ctx.make_dir(&rel, mtime(entry));
            }
            ctx.start_entry(entry.name());
            match ctx.write_file(&rel, data, mtime(entry)) {
                Ok(n) => {
                    if n > 0 {
                        encrypted_ok = true;
                    }
                    Ok(())
                }
                Err(CopyError::Fail(e)) => Err(e),
                Err(CopyError::Read(e)) => {
                    if any_encrypted && !encrypted_ok {
                        Err(ExtractError::WrongPassword)
                    } else {
                        Err(ExtractError::Corrupt(format!("{}: {e}", entry.name())))
                    }
                }
            }
        })();
        match step {
            Ok(()) => Ok(true),
            Err(e) => {
                failure = Some(e);
                Err(SzError::Other("aborted".into()))
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(map_err)
}

/// Unix mode is kept in the high 16 bits when bit 15 is set; 0x400 is the
/// Windows reparse-point attribute.
pub(crate) fn is_symlink(attr: u32) -> bool {
    (attr & 0x8000 != 0 && (attr >> 16) & 0o170000 == 0o120000) || attr & 0x400 != 0
}

/// 7z stores UTC FILETIME values.
fn mtime(e: &sevenz_rust2::ArchiveEntry) -> Option<SystemTime> {
    if e.has_last_modified_date {
        Some(e.last_modified_date().into())
    } else {
        None
    }
}
