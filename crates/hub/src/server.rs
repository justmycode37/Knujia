//! The hub as a process: one for each data directory, reached over HTTP, until it is told to stop.
//!
//! The connections are served by hyper directly. A connection costs a few kilobytes and no thread,
//! also while a command waits. Commands use the disk, so they run on threads of their own.

mod access;
mod api;

use crate::hub::{Caller, Hub};
use access::Access;
use axum::Router;
use axum::body::Body;
use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use knujia_core::time::now;
use knujia_core::{Error, Result, err};
use rustix::fs::{FlockOperation, flock};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::collections::BTreeMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Semaphore, watch};

/// How many commands run at the same time. The others wait for their turn.
const AT_ONCE: usize = 64;
/// Calls that the keeper answers. Each has a thread for as long as it takes, and asks the hub itself
/// meanwhile. So they have threads of their own, or they would wait for each other for ever.
const HERE: usize = 400;
/// How long somebody may take to say what they want, and how long an idle connection stays open.
const PATIENCE: Duration = Duration::from_secs(60);
/// How often the projects are looked after.
const TICK: Duration = Duration::from_secs(3);
/// How long what is running gets to finish when the hub ends.
const LAST_CALL: Duration = Duration::from_secs(10);

pub struct Server {
    pub hub: Arc<Hub>,
    access: Access,
    turns: Arc<Semaphore>,
    here: Arc<Semaphore>,
    /// Memory for what is on its way in, in kilobytes.
    room: Semaphore,
    ends: watch::Sender<bool>,
    pid: Pid,
}

/// Does `POST /api/here/<command>`: the command, the caller's token, the id of the call, the body.
pub type Here = Box<dyn Fn(&str, &str, &str, &[u8]) -> Result<Vec<u8>> + Send + Sync>;

/// What others have to offer under the same address.
#[derive(Default)]
pub struct With {
    /// Gets every request outside of /api, with a [`Person`] as an extension.
    pub site: Router,
    /// Works with the directories on this computer.
    pub here: Option<Here>,
}

/// Who is signed in to the site, if anyone is. Nobody is if the request comes from another website.
#[derive(Clone, Debug)]
pub struct Person(pub Option<Caller>);

/// The caller hangs up without an answer. The client asks again then, and finds the next hub.
#[derive(Debug)]
struct NoAnswer;

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the hub ends")
    }
}

impl std::error::Error for NoAnswer {}

impl Server {
    /// Takes possession of the data in a home directory. Fails if another hub has it.
    pub fn open(home: &Path) -> Result<Server> {
        let dir = home.join("hub");
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let pid = Pid::take(dir.join("hub.pid"))?;
        Ok(Server {
            hub: Arc::new(Hub::open(home)?),
            access: Access::open(&dir.join("hub.db"))?,
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            here: Arc::new(Semaphore::new(HERE)),
            room: Semaphore::new(api::ROOM_KB),
            ends: watch::Sender::new(false),
            pid,
        })
    }

    /// A token for a person who may do everything. The one they have stays if it is still good.
    pub fn person(&self, name: &str, known: Option<&str>) -> Result<String> {
        match known {
            Some(token) if self.access.who(token).is_some_and(|id| id.who.person) => Ok(token.into()),
            _ => self.access.let_in(None, &Caller { name: name.into(), person: true, ..Caller::default() }),
        }
    }

    /// Ends [`Server::run`], as a signal does.
    pub fn end(&self) {
        self.ends.send_replace(true);
    }

    /// Serves until it is told to stop. Then what is running comes to its end, and whoever waits is
    /// sent away without an answer: they ask the next hub.
    pub fn run(self: Arc<Self>, listener: TcpListener, with: With) -> Result<()> {
        let most = more_files();
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(AT_ONCE + HERE).enable_all().build()?;
        let beside = self.clone().beside();
        log(&format!("hub {} begins, process {}", knujia_core::VERSION, std::process::id()));
        let result = runtime.block_on(self.clone().serve(listener, Arc::new(with), most));
        self.end();
        runtime.shutdown_timeout(LAST_CALL);
        _ = beside.join();
        self.pid.clear();
        log("hub ends");
        result
    }

    async fn serve(self: Arc<Self>, listener: TcpListener, with: Arc<With>, most: usize) -> Result<()> {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
        let mut ends = self.ends.subscribe();
        let open = Arc::new(Semaphore::new(most));
        loop {
            let accepted = tokio::select! {
                _ = term.recv() => break,
                _ = int.recv() => break,
                _ = ends.wait_for(|ends| *ends) => break,
                accepted = listener.accept() => accepted,
            };
            let stream = match accepted {
                Ok((stream, _)) => stream,
                // Such as too many open files. It gets better when others are done.
                Err(e) => {
                    log(&format!("can't take a connection: {e}"));
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            // One more than there is room for finds the door closed, and tries again.
            let Ok(place) = open.clone().try_acquire_owned() else { continue };
            _ = stream.set_nodelay(true);
            let (server, with) = (self.clone(), with.clone());
            tokio::spawn(async move {
                server.connection(stream, with).await;
                drop(place);
            });
        }
        drop(listener);
        self.end();
        // All places are free again when the last connection is gone.
        _ = tokio::time::timeout(LAST_CALL, open.acquire_many(most as u32)).await;
        Ok(())
    }

    async fn connection(self: Arc<Self>, stream: tokio::net::TcpStream, with: Arc<With>) {
        let mut ends = self.ends.subscribe();
        let service = service_fn(|request: Request<Incoming>| {
            let (server, with) = (self.clone(), with.clone());
            async move {
                let request = request.map(Body::new);
                if request.uri().path().strip_prefix("/api").is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) {
                    return server.api(request, &with).await;
                }
                Ok(server.site(request, &with).await)
            }
        });
        let connection = http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(PATIENCE).max_buf_size(64 << 10).serve_connection(TokioIo::new(stream), service);
        let mut connection = pin!(connection);
        tokio::select! {
            // What goes wrong here is on the other side: they hung up, or don't speak HTTP.
            _ = connection.as_mut() => return,
            _ = ends.wait_for(|ends| *ends) => {}
        }
        connection.as_mut().graceful_shutdown();
        _ = tokio::time::timeout(LAST_CALL, connection).await;
    }

    async fn site(&self, mut request: Request<Body>, with: &With) -> axum::response::Response {
        if let Some(answer) = self.sign_in(&request) {
            return answer;
        }
        let who = self.signed_in(request.headers()).filter(|_| access::is_from_us(request.method(), request.headers())).map(|id| id.who.clone());
        request.extensions_mut().insert(Person(who));
        TowerToHyperService::new(with.site.clone()).call(request).await.unwrap_or_else(|never| match never {})
    }

    /// Runs something that uses the disk. It comes to its end also if nobody waits for it any more.
    async fn work<T: Send + 'static>(&self, turns: &Arc<Semaphore>, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
        let turn = turns.clone().acquire_owned().await?;
        let work = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            f()
        });
        // The panic itself is in the log already.
        work.await.unwrap_or_else(|e| Err(err!("internal", "A command broke: {e}").status(500)))
    }

    /// Looks after all projects, on a thread of its own. They go on by themselves, also if nobody
    /// has asked for them since the hub started.
    fn beside(self: Arc<Self>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut trouble = BTreeMap::new();
            while !*self.ends.borrow() {
                let names = self.hub.projects().unwrap_or_default();
                let tick = |name: &String| self.hub.project(name)?.tick();
                let looked = names.into_iter().filter_map(|name| {
                    let done = catch_unwind(AssertUnwindSafe(|| tick(&name))).unwrap_or_else(|_| Err(err!("internal", "it broke")));
                    done.err().map(|e| (name, e.message.clone()))
                });
                let now: BTreeMap<String, String> = looked.collect();
                // Once is enough: this comes by every few seconds.
                now.iter().filter(|(name, text)| trouble.get(*name) != Some(*text)).for_each(|(name, text)| log(&format!("{name}: {text}")));
                trouble = now;
                self.pause(TICK);
            }
        })
    }

    /// Sleeps, but not when the hub ends.
    fn pause(&self, time: Duration) {
        let until = std::time::Instant::now() + time;
        while !*self.ends.borrow() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Every connection is an open file, and macOS begins with 256 of them. Says how many connections
/// there may be: what is left is for databases and checks.
fn more_files() -> usize {
    let now = getrlimit(Resource::Nofile);
    let want = now.maximum.unwrap_or(u64::MAX).min(20_000);
    if now.current.is_some_and(|current| current < want) {
        _ = setrlimit(Resource::Nofile, Rlimit { current: Some(want), maximum: now.maximum });
    }
    let got = getrlimit(Resource::Nofile).current.unwrap_or(want).min(20_000);
    (got.saturating_sub(200) as usize).max(50)
}

/// What the person who looks after the hub should know. Its output goes to `hub.log`.
pub fn log(text: &str) {
    eprintln!("{} {text}", now());
}

/// An error as it is told to others. What happened inside the hub stays there, because it can have
/// paths and more in it that are nobody's business.
fn tell(error: Error) -> Error {
    if !error.is("internal") {
        return error;
    }
    let number = now() % 1_000_000;
    log(&format!("error {number}: {}", error.message));
    if error.message.contains("disk is full") || error.message.contains("No space left") {
        return err!("disk_full", "The disk of the hub is full.").status(507).next("Make room there and try again. What was saved before is safe, and your files are where they were.");
    }
    err!("internal", "Something broke in the hub (error {number} in its log).").status(500).next("Try again. If it stays, tell the person.")
}

/// `hub.pid`: whoever has it locked is the hub. So a number that is left over after a crash, and
/// belongs to somebody else by now, means nothing.
struct Pid(File);

impl Pid {
    fn take(path: PathBuf) -> Result<Pid> {
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(path)?;
        // A program that the last hub was just starting holds it too, for some milliseconds.
        let mut taken = (0..20).map(|_| flock(&file, FlockOperation::NonBlockingLockExclusive).inspect_err(|_| std::thread::sleep(Duration::from_millis(10))));
        if !taken.any(|result| result.is_ok()) {
            let mut pid = String::new();
            file.read_to_string(&mut pid)?;
            return Err(err!("already_running", "Another hub has these data already (process {}).", pid.trim()).status(409).next("knujia stop ends it."));
        }
        file.set_len(0)?;
        file.write_all(format!("{}\n", std::process::id()).as_bytes())?;
        Ok(Pid(file))
    }

    fn clear(&self) {
        _ = self.0.set_len(0);
    }
}
