//! Byte transfer: token-bucket limiter and ranged segment downloads.

use futures_util::StreamExt;
use reqwest::header::{CONTENT_RANGE, RANGE};
use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

// ----------------------------------------------------------- limiter

struct LimSt {
    rate: Option<f64>,
    tokens: f64,
    last: Instant,
}

/// One token bucket shared by every connection. Adjustable at any time.
pub struct Limiter {
    st: Mutex<LimSt>,
}

impl Limiter {
    pub fn new() -> Limiter {
        Limiter {
            st: Mutex::new(LimSt {
                rate: None,
                tokens: 0.0,
                last: Instant::now(),
            }),
        }
    }

    pub fn set_rate(&self, bytes_per_sec: Option<u64>) {
        let mut s = self.st.lock().unwrap();
        s.rate = bytes_per_sec.filter(|r| *r > 0).map(|r| r as f64);
        s.tokens = 0.0;
        s.last = Instant::now();
    }

    pub async fn acquire(&self, n: usize) {
        let wait = {
            let mut s = self.st.lock().unwrap();
            match s.rate {
                None => return,
                Some(r) => {
                    let now = Instant::now();
                    let el = now.duration_since(s.last).as_secs_f64();
                    s.last = now;
                    // Burst capacity: a quarter second of traffic.
                    s.tokens = (s.tokens + el * r).min(r * 0.25) - n as f64;
                    if s.tokens < 0.0 {
                        Duration::from_secs_f64(-s.tokens / r)
                    } else {
                        Duration::ZERO
                    }
                }
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------- segments

pub struct SegState {
    pub start: u64,
    /// Exclusive end; `u64::MAX` while the total size is unknown.
    pub end: AtomicU64,
    /// Bytes written within this segment.
    pub pos: AtomicU64,
    /// Bytes flushed to the file (safe to persist).
    pub committed: AtomicU64,
}

impl SegState {
    pub fn new(start: u64, end: u64, pos: u64) -> SegState {
        SegState {
            start,
            end: AtomicU64::new(end),
            pos: AtomicU64::new(pos),
            committed: AtomicU64::new(pos),
        }
    }
    pub fn is_complete(&self) -> bool {
        let end = self.end.load(Ordering::Relaxed);
        end != u64::MAX && self.start + self.pos.load(Ordering::Relaxed) >= end
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TransferEnd {
    Done,
    Cancelled,
    /// Server answered 200 to a Range request.
    NoRange,
    /// Remote size differs from what we expected (0 = unknown).
    SizeChanged(u64),
    UrlRejected(u16),
    Retry(String),
    Fatal(String),
}

#[derive(Clone)]
pub struct TransferParams {
    pub http: reqwest::Client,
    pub limiter: Arc<Limiter>,
    pub url: String,
    pub part: PathBuf,
    pub segs: Vec<Arc<SegState>>,
    pub received: Arc<AtomicU64>,
    pub expected_size: u64,
    pub cancel: CancellationToken,
    pub checkpoint_every: Duration,
}

fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    // The request URL of a download is a temporary secret: never keep it.
    crate::util::redact_urls(&s)
}

/// File that holds the bytes of the segment starting at `start`. The first
/// segment is the `.part` file itself; every other one has its own file next
/// to it (`.part.<start>`). Writing every segment from offset 0 of its own
/// file avoids sparse, far-offset writes into one big file, which make
/// Windows (NTFS, exFAT) zero-fill everything before the write position
/// (minutes for a 20 GB file) and so would stall pause and shutdown.
/// The segments are joined into the `.part` file once all are complete.
pub fn seg_path(part: &std::path::Path, start: u64) -> PathBuf {
    if start == 0 {
        part.to_path_buf()
    } else {
        let mut s = part.as_os_str().to_owned();
        s.push(format!(".{start}"));
        PathBuf::from(s)
    }
}

/// Removes `<part>` and every `<part>.<digits>` segment file.
pub fn remove_part_files(part: &std::path::Path) {
    let _ = std::fs::remove_file(part);
    let (Some(dir), Some(name)) = (part.parent(), part.file_name()) else {
        return;
    };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if let Some(rest) = n.strip_prefix(&prefix) {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Parses `bytes a-b/total`.
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let v = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = v.split_once('/')?;
    let start = range.split('-').next()?.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

async fn run_segment(
    p: &TransferParams,
    seg: &Arc<SegState>,
    multi: bool,
    cancel: &CancellationToken,
) -> TransferEnd {
    let end = seg.end.load(Ordering::Relaxed);
    let from = seg.start + seg.pos.load(Ordering::Relaxed);
    if end != u64::MAX && from >= end {
        return TransferEnd::Done;
    }
    let mut req = p.http.get(&p.url);
    if !(end == u64::MAX && from == 0) {
        let hdr = if end == u64::MAX {
            format!("bytes={from}-")
        } else {
            format!("bytes={from}-{}", end - 1)
        };
        req = req.header(RANGE, hdr);
    }
    let resp = tokio::select! {
        _ = cancel.cancelled() => return TransferEnd::Cancelled,
        r = req.send() => r,
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => return TransferEnd::Retry(format!("Network error: {}", chain(&e))),
    };
    let status = resp.status().as_u16();
    match status {
        206 => {
            let cr = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if let Some((s, total)) = cr {
                if s != from {
                    return TransferEnd::Fatal("Server returned an unexpected byte range".into());
                }
                if let Some(t) = total {
                    if p.expected_size > 0 && t != p.expected_size {
                        return TransferEnd::SizeChanged(t);
                    }
                    if end == u64::MAX {
                        seg.end.store(t, Ordering::Relaxed);
                    }
                }
            }
        }
        200 => {
            if from > 0 || multi {
                return TransferEnd::NoRange;
            }
            if let Some(len) = resp.content_length() {
                if p.expected_size > 0 && len != p.expected_size {
                    return TransferEnd::SizeChanged(len);
                }
                if end == u64::MAX {
                    seg.end.store(len, Ordering::Relaxed);
                }
            }
        }
        416 => return TransferEnd::SizeChanged(0),
        401 | 403 | 404 | 410 => return TransferEnd::UrlRejected(status),
        429 | 500..=599 => return TransferEnd::Retry(format!("Server returned HTTP {status}")),
        s => return TransferEnd::Fatal(format!("Unexpected HTTP status {s}")),
    }

    let path = seg_path(&p.part, seg.start);
    let mut file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .await
    {
        Ok(f) => f,
        Err(e) => return TransferEnd::Fatal(format!("Cannot write {}: {e}", path.display())),
    };
    if let Err(e) = file.seek(SeekFrom::Start(from - seg.start)).await {
        return TransferEnd::Fatal(format!("Cannot seek in {}: {e}", path.display()));
    }
    macro_rules! commit {
        () => {{
            if let Err(e) = file.flush().await {
                return TransferEnd::Fatal(format!("Write error: {e}"));
            }
            seg.committed
                .store(seg.pos.load(Ordering::Relaxed), Ordering::Relaxed);
        }};
    }
    let mut stream = resp.bytes_stream();
    let mut unflushed = 0u64;
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => { commit!(); return TransferEnd::Cancelled; }
            n = stream.next() => n,
        };
        match next {
            None => break,
            Some(Err(e)) => {
                commit!();
                return TransferEnd::Retry(format!("Network error: {}", chain(&e)));
            }
            Some(Ok(bytes)) => {
                let mut chunk = &bytes[..];
                let end = seg.end.load(Ordering::Relaxed);
                if end != u64::MAX {
                    let at = seg.start + seg.pos.load(Ordering::Relaxed);
                    let remain = end.saturating_sub(at);
                    if remain == 0 {
                        break;
                    }
                    if chunk.len() as u64 > remain {
                        chunk = &chunk[..remain as usize];
                    }
                }
                tokio::select! {
                    _ = cancel.cancelled() => { commit!(); return TransferEnd::Cancelled; }
                    _ = p.limiter.acquire(chunk.len()) => {}
                }
                if let Err(e) = file.write_all(chunk).await {
                    return TransferEnd::Fatal(format!("Write error: {e}"));
                }
                let n = chunk.len() as u64;
                seg.pos.fetch_add(n, Ordering::Relaxed);
                p.received.fetch_add(n, Ordering::Relaxed);
                unflushed += n;
                if unflushed >= 512 * 1024 {
                    commit!();
                    unflushed = 0;
                }
            }
        }
    }
    commit!();
    let end = seg.end.load(Ordering::Relaxed);
    let pos = seg.pos.load(Ordering::Relaxed);
    if end == u64::MAX {
        seg.end.store(seg.start + pos, Ordering::Relaxed);
        TransferEnd::Done
    } else if seg.start + pos >= end {
        TransferEnd::Done
    } else {
        TransferEnd::Retry("Connection closed before the file was complete".into())
    }
}

fn priority(e: &TransferEnd) -> u8 {
    match e {
        TransferEnd::NoRange => 6,
        TransferEnd::SizeChanged(_) => 5,
        TransferEnd::UrlRejected(_) => 4,
        TransferEnd::Fatal(_) => 3,
        TransferEnd::Retry(_) => 2,
        TransferEnd::Cancelled => 1,
        TransferEnd::Done => 0,
    }
}

/// Runs every incomplete segment concurrently. `checkpoint` is called about
/// every `checkpoint_every` while running (persist offsets there).
pub async fn run_transfer(p: TransferParams, mut checkpoint: impl FnMut()) -> TransferEnd {
    let child = p.cancel.child_token();
    let multi = p.segs.len() > 1;
    let mut set = tokio::task::JoinSet::new();
    for seg in p.segs.iter().filter(|s| !s.is_complete()) {
        let p = p.clone();
        let seg = seg.clone();
        let child = child.clone();
        set.spawn(async move { run_segment(&p, &seg, multi, &child).await });
    }
    let mut best = TransferEnd::Done;
    let mut tick = tokio::time::interval(p.checkpoint_every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tokio::select! {
            r = set.join_next() => match r {
                None => break,
                Some(res) => {
                    let r = res.unwrap_or_else(|e| TransferEnd::Fatal(format!("Internal error: {e}")));
                    if r != TransferEnd::Done {
                        child.cancel();
                    }
                    if priority(&r) > priority(&best) {
                        best = r;
                    }
                }
            },
            _ = tick.tick() => checkpoint(),
        }
    }
    if p.cancel.is_cancelled() {
        return TransferEnd::Cancelled;
    }
    if best == TransferEnd::Cancelled {
        // A sibling cancelled us without a reason: treat as transient.
        return TransferEnd::Retry("Transfer interrupted".into());
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(
            parse_content_range("bytes 10-19/100"),
            Some((10, Some(100)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
        assert_eq!(parse_content_range("garbage"), None);
    }

    #[tokio::test]
    async fn limiter_delays() {
        let l = Limiter::new();
        l.set_rate(Some(100_000));
        let t = Instant::now();
        for _ in 0..5 {
            l.acquire(20_000).await;
        }
        // 100 kB at 100 kB/s with a 25 kB burst: well over half a second.
        assert!(
            t.elapsed() > Duration::from_millis(600),
            "{:?}",
            t.elapsed()
        );
        l.set_rate(None);
        let t = Instant::now();
        l.acquire(10_000_000).await;
        assert!(t.elapsed() < Duration::from_millis(50));
    }
}
