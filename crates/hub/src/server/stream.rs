//! What a connection may do to us: nothing for ever.

use axum::body::{Body, Bytes};
use http_body_util::BodyExt;
use hyper::body::{Frame, Incoming, SizeHint};
use parking_lot::Mutex;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{Sleep, sleep, timeout};

/// A connection that ends if the other side doesn't take what we send. Otherwise somebody who asks
/// for a lot and never reads it would keep it in our memory.
pub struct Patient {
    stream: TcpStream,
    patience: Duration,
    /// Runs while a write doesn't get on.
    stuck: Option<Pin<Box<Sleep>>>,
}

impl Patient {
    pub fn new(stream: TcpStream, patience: Duration) -> Patient {
        Patient { stream, patience, stuck: None }
    }

    fn unless_stuck<T>(&mut self, cx: &mut Context, write: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if write.is_ready() {
            self.stuck = None;
            return write;
        }
        let patience = self.patience;
        let stuck = self.stuck.get_or_insert_with(|| Box::pin(sleep(patience)));
        ready!(stuck.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncRead for Patient {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context, buf: &mut ReadBuf) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Patient {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context, data: &[u8]) -> Poll<io::Result<usize>> {
        let write = Pin::new(&mut self.stream).poll_write(cx, data);
        self.unless_stuck(cx, write)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context, data: &[io::IoSlice]) -> Poll<io::Result<usize>> {
        let write = Pin::new(&mut self.stream).poll_write_vectored(cx, data);
        self.unless_stuck(cx, write)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// How long somebody who has their answer may go on sending.
const LINGER: Duration = Duration::from_secs(2);

/// What comes in with a request, within a time if there is one.
#[derive(Clone)]
pub struct Coming(Arc<Mutex<(Incoming, Option<Pin<Box<Sleep>>>)>>);

impl Coming {
    pub fn new(body: Incoming, within: Option<Duration>) -> Coming {
        Coming(Arc::new(Mutex::new((body, within.map(|within| Box::pin(sleep(within)))))))
    }

    /// For whoever was answered before all of it was read. Closing the connection while they still send would take the
    /// answer from them.
    pub async fn read_on(mut self) {
        _ = timeout(LINGER, async { while let Some(Ok(_)) = self.frame().await {} }).await;
    }
}

impl hyper::body::Body for Coming {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let (body, until) = &mut *self.0.lock();
        if until.as_mut().is_some_and(|until| until.as_mut().poll(cx).is_ready()) {
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::from(io::ErrorKind::TimedOut)))));
        }
        Pin::new(body).poll_frame(cx).map_err(axum::Error::new)
    }

    fn is_end_stream(&self) -> bool {
        self.0.lock().0.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.0.lock().0.size_hint()
    }
}

/// A page of the site that stays open and gets news. It is over when the hub is, and
/// when somebody is signed out: whoever isn't comes back by itself.
pub struct UntilTheEnd {
    body: Body,
    end: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl UntilTheEnd {
    pub fn new(body: Body, mut ends: watch::Receiver<bool>, mut out: watch::Receiver<()>) -> UntilTheEnd {
        let end = async move {
            tokio::select! {
                _ = ends.wait_for(|ends| *ends) => {}
                _ = out.changed() => {}
            }
        };
        UntilTheEnd { body, end: Box::pin(end) }
    }
}

impl hyper::body::Body for UntilTheEnd {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        if self.end.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::Instant;

    #[tokio::test]
    async fn whoever_never_reads_is_let_go() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut other = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let mut ours = Patient::new(listener.accept().await.unwrap().0, Duration::from_millis(50));
        let begun = Instant::now();
        let error = ours.write_all(&vec![0; 50 << 20]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(begun.elapsed() < Duration::from_secs(300));
        // Somebody slow who does read gets everything.
        drop(ours);
        while other.read(&mut [0; 65536]).await.is_ok_and(|n| n > 0) {}
    }
}
