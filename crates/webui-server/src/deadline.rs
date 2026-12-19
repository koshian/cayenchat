// SPDX-License-Identifier: MPL-2.0
//! A socket whose writes must make progress: a peer that stops reading is
//! cut off, whatever the response above it is doing (#1572).

use std::{
    io::{self, IoSlice},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Sleep, sleep},
};

/// How long a write may stay blocked before the connection fails.
pub(crate) const WRITE_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(30)
};

pub(crate) struct WriteDeadline<S> {
    inner: S,
    /// Running while a write or flush is blocked.
    blocked: Option<Pin<Box<Sleep>>>,
}

impl<S> WriteDeadline<S> {
    pub(crate) fn new(inner: S) -> Self {
        Self {
            inner,
            blocked: None,
        }
    }

    /// Passes a write result on; a blocked one runs out the deadline.
    fn track<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if result.is_ready() {
            self.blocked = None;
            return result;
        }
        let sleep = self
            .blocked
            .get_or_insert_with(|| Box::pin(sleep(WRITE_TIMEOUT)));
        if sleep.as_mut().poll(cx).is_ready() {
            self.blocked = None;
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WriteDeadline<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WriteDeadline<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.track(cx, result)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.track(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_flush(cx);
        self.track(cx, result)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.track(cx, result)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    use super::*;

    #[tokio::test]
    async fn a_write_that_nobody_reads_fails_after_the_timeout() {
        // Nothing reads the other end, so the pipe fills and the write
        // blocks, as it does on a socket whose peer has stopped reading.
        let (stalled, _peer) = duplex(64);
        let mut stalled = WriteDeadline::new(stalled);
        let error = stalled.write_all(&[0; 1024]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn a_peer_that_keeps_reading_is_not_cut_off() {
        let (writer, mut reader) = duplex(64);
        let mut writer = WriteDeadline::new(writer);
        let drain = tokio::spawn(async move {
            let mut total = 0;
            let mut buf = [0; 16];
            while total < 4096 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                total += reader.read(&mut buf).await.unwrap();
            }
        });
        writer.write_all(&[0; 4096]).await.unwrap();
        drain.await.unwrap();
    }
}
