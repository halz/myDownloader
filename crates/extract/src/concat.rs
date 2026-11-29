//! Presents several volume files as one seekable byte stream.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;

pub(crate) trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

struct Part {
    file: File,
    start: u64,
    len: u64,
}

pub(crate) struct ConcatReader {
    parts: Vec<Part>,
    total: u64,
    pos: u64,
    /// (part index, position inside that part) the OS file cursor is at.
    cursor: Option<(usize, u64)>,
}

impl ConcatReader {
    pub(crate) fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut parts = Vec::with_capacity(paths.len());
        let mut total = 0u64;
        for p in paths {
            let file = File::open(p)?;
            let len = file.metadata()?.len();
            parts.push(Part {
                file,
                start: total,
                len,
            });
            total += len;
        }
        Ok(Self {
            parts,
            total,
            pos: 0,
            cursor: None,
        })
    }
}

impl Read for ConcatReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total {
            return Ok(0);
        }
        let idx = self
            .parts
            .partition_point(|p| p.start + p.len <= self.pos)
            .min(self.parts.len() - 1);
        let part = &mut self.parts[idx];
        let inner = self.pos - part.start;
        if self.cursor != Some((idx, inner)) {
            part.file.seek(SeekFrom::Start(inner))?;
        }
        let want = buf.len().min((part.len - inner) as usize);
        let n = part.file.read(&mut buf[..want])?;
        self.pos += n as u64;
        self.cursor = Some((idx, inner + n as u64));
        Ok(n)
    }
}

impl Seek for ConcatReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let new = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.total.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        match new {
            Some(n) => {
                self.pos = n;
                Ok(n)
            }
            None => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            )),
        }
    }
}

/// Opens the volumes of a set as one buffered seekable stream.
pub(crate) fn open_stream(volumes: &[PathBuf]) -> io::Result<Box<dyn ReadSeek>> {
    if volumes.len() == 1 {
        Ok(Box::new(BufReader::with_capacity(
            256 * 1024,
            File::open(&volumes[0])?,
        )))
    } else {
        Ok(Box::new(BufReader::with_capacity(
            256 * 1024,
            ConcatReader::open(volumes)?,
        )))
    }
}
