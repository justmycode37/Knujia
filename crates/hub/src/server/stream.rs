//! What a connection may do to us: nothing for ever.

use axum::body::{Body, Bytes};
use http_body_util::BodyExt;
use hyper::body::{Frame, Incoming, SizeHint};
use parking_lot::Mutex;
use std::fs::File;
use std::future::Future;
use std::io::{self, Read};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Sleep, sleep, timeout};

/// A connection that ends if the other side doesn't take what we send. Otherwise somebody who asks
/// for a lot and never reads it would keep it in our memory.
pub struct Patient {
    stream: TcpStream,
    patience: Duration,
    /// Runs while a write doesn't get on.
    stuck: Option<Pin<Box<Sleep>>>,
    /// Hears that a large answer is still on its way, and how much of it has gone.
    goes_on: Box<dyn Fn() + Send>,
    sent: usize,
}

/// What is smaller is gone in a moment.
const LARGE: usize = 256 << 10;

impl Patient {
    pub fn new(stream: TcpStream, patience: Duration, goes_on: Box<dyn Fn() + Send>) -> Patient {
        Patient { stream, patience, stuck: None, goes_on, sent: 0 }
    }

    fn unless_stuck(&mut self, cx: &mut Context, write: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        if let Poll::Ready(sent) = &write {
            self.stuck = None;
            self.sent += sent.as_ref().unwrap_or(&0);
            if self.sent > LARGE {
                (self.goes_on)();
            }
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
        let before = buf.filled().len();
        let read = Pin::new(&mut self.stream).poll_read(cx, buf);
        // Only what arrives begins something new: while an answer goes out, hyper looks all the time whether they are still there.
        if buf.filled().len() > before {
            self.sent = 0;
        }
        read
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
pub struct Coming(Arc<Mutex<Parts>>);

struct Parts {
    body: Incoming,
    until: Option<Pin<Box<Sleep>>>,
    came: u64,
}

impl Coming {
    pub fn new(body: Incoming, within: Option<Duration>) -> Coming {
        Coming(Arc::new(Mutex::new(Parts { body, until: within.map(|within| Box::pin(sleep(within))), came: 0 })))
    }

    /// For whoever was answered before all of it was read. Closing the connection while they still send would take the
    /// answer from them. Says how much came in all.
    pub async fn read_on(mut self) -> u64 {
        _ = timeout(LINGER, async { while let Some(Ok(_)) = self.frame().await {} }).await;
        self.0.lock().came
    }
}

impl hyper::body::Body for Coming {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let Parts { body, until, came } = &mut *self.0.lock();
        if until.as_mut().is_some_and(|until| until.as_mut().poll(cx).is_ready()) {
            return Poll::Ready(Some(Err(axum::Error::new(io::Error::from(io::ErrorKind::TimedOut)))));
        }
        let frame = ready!(Pin::new(body).poll_frame(cx));
        *came += frame.as_ref().and_then(|frame| frame.as_ref().ok()?.data_ref()).map_or(0, |data| data.len() as u64);
        Poll::Ready(frame.map(|frame| frame.map_err(axum::Error::new)))
    }

    fn is_end_stream(&self) -> bool {
        self.0.lock().body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.0.lock().body.size_hint()
    }
}

/// A file on its way out, a piece at a time. Nothing of the hub waits for whoever reads it slowly, except the
/// permit that says how many of these there are.
pub struct OnItsWay {
    left: u64,
    next: JoinHandle<io::Result<(File, Vec<u8>)>>,
    began: Instant,
    sent: u64,
    _permit: OwnedSemaphorePermit,
}

/// Whoever takes less than this in a second for longer than a minute only holds up others.
const SLOWEST: u64 = 10 << 10;
const PIECE: u64 = 64 << 10;

fn piece(mut file: File) -> JoinHandle<io::Result<(File, Vec<u8>)>> {
    spawn_blocking(move || {
        let mut data = Vec::with_capacity(PIECE as usize);
        (&mut file).take(PIECE).read_to_end(&mut data)?;
        Ok((file, data))
    })
}

impl OnItsWay {
    pub fn new(file: File, permit: OwnedSemaphorePermit) -> io::Result<OnItsWay> {
        Ok(OnItsWay { left: file.metadata()?.len(), next: piece(file), began: Instant::now(), sent: 0, _permit: permit })
    }
}

impl hyper::body::Body for OnItsWay {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let (file, data) = ready!(Pin::new(&mut self.next).poll(cx)).map_err(io::Error::other)??;
        let size = data.len() as u64;
        if size == 0 || size > self.left || self.sent < self.began.elapsed().as_secs().saturating_sub(60) * SLOWEST {
            return Poll::Ready(Some(Err(io::ErrorKind::TimedOut.into())));
        }
        (self.left, self.sent) = (self.left - size, self.sent + size);
        if self.left > 0 {
            self.next = piece(file);
        }
        Poll::Ready(Some(Ok(Frame::data(data.into()))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// A page of the site that stays open and gets news. It is over when the hub is, and when whoever looks at it
/// is out. That is asked whenever somebody is.
pub struct UntilTheEnd {
    body: Body,
    end: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl UntilTheEnd {
    pub fn new(body: Body, mut ends: watch::Receiver<bool>, mut out: watch::Receiver<()>, is_in: impl Fn() -> bool + Send + Sync + 'static) -> UntilTheEnd {
        let end = async move {
            let is_out = async { while out.changed().await.is_ok() && is_in() {} };
            tokio::select! {
                _ = ends.wait_for(|ends| *ends) => {}
                () = is_out => {}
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

/// A large file, of which only a little is in memory at once.
pub struct Contents {
    file: tokio::fs::File,
    left: u64,
}

impl Contents {
    pub fn new(file: tokio::fs::File, size: u64) -> Contents {
        Contents { file, left: size }
    }
}

impl hyper::body::Body for Contents {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let mut some = vec![0; self.left.min(64 << 10) as usize];
        let mut buf = ReadBuf::new(&mut some);
        ready!(Pin::new(&mut self.file).poll_read(cx, &mut buf))?;
        let size = buf.filled().len();
        if size == 0 {
            return Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())));
        }
        some.truncate(size);
        self.left -= size as u64;
        Poll::Ready(Some(Ok(Frame::data(some.into()))))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn whoever_never_reads_is_let_go() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut other = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let mut ours = Patient::new(listener.accept().await.unwrap().0, Duration::from_millis(50), Box::new(|| ()));
        let begun = Instant::now();
        let error = ours.write_all(&vec![0; 50 << 20]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(begun.elapsed() < Duration::from_secs(300));
        // Somebody slow who does read gets everything.
        drop(ours);
        while other.read(&mut [0; 65536]).await.is_ok_and(|n| n > 0) {}
    }

    #[tokio::test]
    async fn a_large_answer_goes_on_also_if_each_part_of_it_is_small() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut other = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (says, hears) = std::sync::mpsc::channel();
        let mut ours = Patient::new(listener.accept().await.unwrap().0, Duration::from_secs(60), Box::new(move || _ = says.send(())));
        let part = vec![0; LARGE / 4];
        for _ in 0..5 {
            assert!(hears.try_recv().is_err());
            ours.write_all(&part).await.unwrap();
            other.read_exact(&mut part.clone()).await.unwrap();
            // As hyper does before each part.
            assert!(std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut ours).poll_read(cx, &mut ReadBuf::new(&mut [0; 8])))).await.is_pending());
        }
        assert!(hears.try_recv().is_ok());
    }
}
