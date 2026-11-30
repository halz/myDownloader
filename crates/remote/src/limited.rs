//! A stream that refuses to read more than a fixed number of bytes while a
//! flag is set: the HTTP upgrade request of a socket that has not
//! authenticated yet cannot be made to buffer without bound.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub struct Limited<S> {
    inner: S,
    left: usize,
    active: Arc<AtomicBool>,
}

impl<S> Limited<S> {
    /// `active` is switched off once the upgrade is through.
    pub fn new(inner: S, limit: usize, active: Arc<AtomicBool>) -> Self {
        Limited {
            inner,
            left: limit,
            active,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Limited<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &r {
            if self.active.load(Ordering::SeqCst) {
                let n = buf.filled().len() - before;
                if n > self.left {
                    return Poll::Ready(Err(io::Error::other("request too large")));
                }
                self.left -= n;
            }
        }
        r
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Limited<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
