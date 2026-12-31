//! The hub as a process: one for each data directory, reached over HTTP, until it is told to stop.
//!
//! The connections are served by hyper directly. A connection costs a few kilobytes and no thread,
//! also while a command waits. Commands use the disk, so they run on threads of their own.

mod access;
mod api;
pub mod passkey;
mod stream;

use crate::hub::{Caller, Hub};
use crate::project::Project;
use crate::{Topic, care, db};
use access::Access;
use axum::Router;
use axum::body::Body;
use axum::response::Response;
use hyper::Request;
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HOST, HeaderMap, HeaderValue, STRICT_TRANSPORT_SECURITY};
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use knujia_checks::{Slots, Stop};
use knujia_core::reply::Reply;
use knujia_core::time::{ago, now};
use knujia_core::{Error, Hash, Result, err, reply};
use parking_lot::Mutex;
use rustix::fs::{FlockOperation, flock};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::collections::{HashMap, HashSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use stream::{Coming, Patient, UntilTheEnd};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, Semaphore, oneshot, watch};
use tokio::task::JoinSet;

/// How many commands run at the same time. The others wait for their turn.
const AT_ONCE: usize = 24;
/// Calls that the keeper answers. Each has a thread for as long as it takes, and asks the hub itself
/// meanwhile. So they have threads of their own, or they would wait for each other for ever.
const HERE: usize = 400;
/// What goes on beside the commands, for all projects together.
const BESIDE: usize = 16;
/// What waits for an address that somebody has named to a hub for others. An account has one of these places: with
/// more, whoever names addresses that never say anything could stop all others.
const FAR: usize = 4;
/// How long somebody may take to say what they want, and how long an idle connection stays open.
const PATIENCE: Duration = Duration::from_secs(60);
/// How often the projects are looked after.
const TICK: Duration = Duration::from_secs(3);
/// How long somebody without a token may take, on a hub for others: until it is clear what they want, and until
/// all of it is there.
const HEAD_OF_A_STRANGER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 5 });
const BODY_OF_A_STRANGER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 10 });
const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// The header with the secret of what stands in front of a hub for others.
const FRONT: &str = "knujia-front";
const LOG: u64 = 8 << 20;
/// How long a call that goes on to a hub elsewhere gets to finish when this one ends.
const HERE_LASTS: Duration = Duration::from_secs(1);
/// How long what is running gets to finish when the hub ends.
const LAST_CALL: Duration = Duration::from_secs(10);

pub struct Server {
    pub hub: Arc<Hub>,
    access: Access,
    /// What proves that a request comes through what stands in front of a hub for others.
    front: OnceLock<Hash>,
    turns: Arc<Semaphore>,
    here: Arc<Semaphore>,
    beside: Arc<Semaphore>,
    far: Arc<Semaphore>,
    /// Whose something is out there right now.
    away: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Memory for what is on its way in, in kilobytes.
    room: Semaphore,
    ends: watch::Sender<bool>,
    wake: Notify,
    /// What the log knows already.
    trouble: Mutex<HashMap<String, String>>,
    dir: PathBuf,
    pid: Pid,
}

/// Does `POST /api/here/<command>`: the command, the caller's token, the id of the call, the body.
pub type Here = Box<dyn Fn(&str, &str, &str, &[u8]) -> Result<Vec<u8>> + Send + Sync>;

/// What others have to offer under the same address.
#[derive(Default)]
pub struct With {
    /// Gets every request outside of /api, with a [`Person`] as an extension.
    pub site: Router,
    /// Works with the directories on this computer. A hub for others has none.
    pub here: Option<Here>,
}

/// Who is signed in to the site, if anyone is. Nobody is if the request comes from another website.
#[derive(Clone, Debug)]
pub struct Person(pub Option<Caller>);

/// How many checks of a project run at the same time. Most of them keep more than one core busy.
fn at_once() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get() / 4).clamp(1, 8)
}

impl Server {
    /// Takes possession of the data in a home directory. Fails if another hub has it.
    pub fn open(home: &Path) -> Result<Server> {
        let dir = home.join("hub");
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let pid = Pid::take(dir.join("hub.pid"))?;
        // Before anybody can ask us: what is left of a check may be waiting at our port.
        let below = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
        below(dir.join("slots")).flat_map(below).for_each(|dir| knujia_checks::sweep(&dir));
        let hub = Arc::new(Hub::open(home)?);
        Ok(Server {
            access: Access::new(hub.people.clone()),
            hub,
            front: OnceLock::new(),
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            here: Arc::new(Semaphore::new(HERE)),
            beside: Arc::new(Semaphore::new(BESIDE)),
            far: Arc::new(Semaphore::new(FAR)),
            away: Mutex::default(),
            room: Semaphore::new(api::ROOM_KB),
            ends: watch::Sender::new(false),
            wake: Notify::new(),
            trouble: Mutex::default(),
            dir,
            pid,
        })
    }

    /// A token for the person whose computer this is. The one they have stays if it is still good.
    pub fn person(&self, name: &str, known: Option<&str>) -> Result<String> {
        let token = self.hub.people.own(name, known)?;
        self.hub.adopt()?;
        Ok(token)
    }

    /// Makes this a hub for others, who find it at `origin`. Something stands there in front of it, such as a proxy that
    /// speaks HTTPS, and sends the secret along with every request. Nobody else gets a page or is let in.
    pub fn publish(&self, origin: &str, front: &str) -> Result<()> {
        let name = origin.strip_prefix("https://").or(origin.strip_prefix("http://").filter(|name| name.split(':').next() == Some("localhost")));
        // It becomes part of pages and scripts.
        if !name.is_some_and(|name| !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b".-:".contains(&c))) {
            return Err(err!("bad_address", "{origin} can't be the address of a hub for others.").next("It looks like https://hub.example.org, with nothing behind the name."));
        }
        if front.len() < 32 {
            return Err(err!("bad_input", "The secret of what stands in front of the hub has {} characters, and needs 32.", front.len()).next("openssl rand -hex 32 makes one."));
        }
        self.hub.set_origin(origin);
        _ = self.front.set(Hash::of(front.as_bytes()));
        Ok(())
    }

    /// Whether a request came the way that people come. To a hub for others that is through what stands in front of it.
    /// One's own is only reached from the same computer, but a website can give itself a name that leads there, and then
    /// a browser takes its pages for ours. Any other way a token still opens what it opens.
    fn is_through(&self, headers: &HeaderMap) -> bool {
        match self.front.get() {
            Some(front) => Hash::of(access::text(headers, FRONT).as_bytes()) == *front,
            None => access::is_here(access::text(headers, HOST)),
        }
    }

    fn is_https(&self) -> bool {
        self.hub.origin().is_some_and(|origin| origin.starts_with("https:"))
    }

    /// Ends [`Server::run`], as a signal does.
    pub fn end(&self) {
        self.ends.send_replace(true);
    }

    /// Serves until it is told to stop. Then what is running comes to its end, and whoever waits is
    /// sent away without an answer: they ask the next hub.
    pub fn run(self: Arc<Self>, listeners: Vec<TcpListener>, with: With) -> Result<()> {
        let most = more_files();
        listeners.iter().try_for_each(|listener| listener.set_nonblocking(true))?;
        let _guarded: Vec<_> = listeners.iter().filter_map(|listener| Some(knujia_checks::guard(listener.local_addr().ok()?.port()))).collect();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(AT_ONCE + HERE + BESIDE + FAR).enable_all().build()?;
        log(&format!("hub {} begins, process {}", knujia_core::VERSION, std::process::id()));
        let result = runtime.block_on(self.clone().serve(listeners, Arc::new(with), most));
        self.end();
        // Whoever only waits for a hub elsewhere asks again, and is no reason to stay.
        let is_done = self.turns.available_permits() == AT_ONCE && self.beside.available_permits() == BESIDE;
        runtime.shutdown_timeout(if is_done { Duration::ZERO } else { LAST_CALL });
        log("hub ends");
        result
    }

    async fn serve(self: Arc<Self>, listeners: Vec<TcpListener>, with: Arc<With>, most: usize) -> Result<()> {
        let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
        let mut ends = self.ends.subscribe();
        let beside = tokio::spawn(self.clone().look_after());
        let open = Arc::new(Semaphore::new(most));
        for listener in listeners {
            tokio::spawn(self.clone().listen(tokio::net::TcpListener::from_std(listener)?, with.clone(), open.clone()));
        }
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
            _ = ends.wait_for(|ends| *ends) => {}
        }
        self.end();
        self.hub.stop();
        // All places are free again when the last connection is gone.
        _ = tokio::time::timeout(LAST_CALL, async { tokio::join!(open.acquire_many(most as u32), beside) }).await;
        Ok(())
    }

    async fn listen(self: Arc<Self>, listener: tokio::net::TcpListener, with: Arc<With>, open: Arc<Semaphore>) {
        let mut ends = self.ends.subscribe();
        loop {
            let accepted = tokio::select! {
                _ = ends.wait_for(|ends| *ends) => return,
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
    }

    async fn connection(self: Arc<Self>, stream: tokio::net::TcpStream, with: Arc<With>) {
        let mut ends = self.ends.subscribe();
        let is_known = Arc::new(AtomicBool::new(self.hub.origin().is_none()));
        let stranger = {
            let is_known = is_known.clone();
            async move {
                tokio::time::sleep(HEAD_OF_A_STRANGER).await;
                if is_known.load(Ordering::Relaxed) {
                    std::future::pending().await
                }
            }
        };
        let service = service_fn(|request: Request<Incoming>| {
            let (server, with, is_known) = (self.clone(), with.clone(), is_known.clone());
            async move {
                let is_through = server.is_through(request.headers());
                let has_token = server.caller(request.headers()).is_ok();
                is_known.fetch_or(is_through || has_token, Ordering::Relaxed);
                let (head, body) = request.into_parts();
                let body = Coming::new(body, (server.hub.origin().is_some() && !has_token).then_some(BODY_OF_A_STRANGER));
                let answer = server.answer(Request::from_parts(head, Body::new(body.clone())), &with, is_through).await;
                body.read_on().await;
                answer
            }
        });
        let connection = http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(PATIENCE).max_buf_size(64 << 10).serve_connection(TokioIo::new(Patient::new(stream, PATIENCE)), service);
        let mut connection = pin!(connection);
        tokio::select! {
            // What goes wrong here is on the other side: they hung up, or don't speak HTTP.
            _ = connection.as_mut() => return,
            () = stranger => return,
            _ = ends.wait_for(|ends| *ends) => {}
        }
        connection.as_mut().graceful_shutdown();
        _ = tokio::time::timeout(LAST_CALL, connection).await;
    }

    async fn answer(self: Arc<Self>, request: Request<Body>, with: &Arc<With>, is_through: bool) -> io::Result<Response> {
        if request.uri().path().strip_prefix("/api").is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) {
            return self.api(request, with, is_through).await;
        }
        if !is_through {
            return Ok(Response::builder().status(421).body(Body::from("There is nothing here.\n")).expect("this is fine"));
        }
        let mut answer = self.site(request, with).await;
        if self.is_https() {
            answer.headers_mut().insert(STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
        }
        Ok(answer)
    }

    async fn site(&self, request: Request<Body>, with: &With) -> Response {
        let (head, body) = request.into_parts();
        if let Some(answer) = self.sign_in(&head).await {
            return answer;
        }
        let mut request = Request::from_parts(head, body);
        // Before it is asked who this is, so that nobody who is signed out meanwhile stays.
        let out = self.hub.people.out.subscribe();
        let mut who = self.visitor(&request);
        if who.is_some() && !request.method().is_safe() {
            // They decide how long the rest takes, and may be signed out until it is here.
            let (head, mut body) = request.into_parts();
            let body = match self.receive(&head, &mut body, api::BODY).await {
                Ok(body) => body,
                Err(e) => return Response::builder().status(e.status).body(Body::from(e.message.clone())).expect("this is fine"),
            };
            request = Request::from_parts(head, Body::from(body));
            who = self.visitor(&request);
        }
        request.extensions_mut().insert(Person(who));
        let answer = TowerToHyperService::new(with.site.clone()).call(request).await.unwrap_or_else(|never| match never {});
        match access::text(answer.headers(), CONTENT_TYPE).starts_with("text/event-stream") {
            true => answer.map(|body| Body::new(UntilTheEnd::new(body, self.ends.subscribe(), out))),
            false => answer,
        }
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

    /// The same for what waits for an address from elsewhere, on a hub for others.
    pub(crate) async fn far<T: Send + 'static>(&self, owner: String, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
        let own = {
            let mut away = self.away.lock();
            away.retain(|_, own| Arc::strong_count(own) > 1);
            away.entry(owner).or_insert_with(|| Arc::new(Semaphore::new(1))).clone()
        };
        let own = own.acquire_owned().await?;
        self.work(&self.far, move || {
            let _own = own;
            f()
        })
        .await
    }

    /// Whatever goes on by itself. Projects do so also if nobody has asked for them since the hub
    /// started.
    async fn look_after(self: Arc<Self>) {
        let mut ends = self.ends.subscribe();
        let mut known = HashSet::new();
        let mut lines = JoinSet::new();
        for round in 0u64.. {
            // Whoever works with it now works for nothing, and nobody would find it to stop it.
            if self.pid.is_lost(&self.dir.join("hub.pid")) {
                log("the home of this hub is gone, so it ends");
                self.end();
                break;
            }
            if self.hub.goes_back() {
                log("a project goes back to its copy, so the hub begins again");
                self.end();
                break;
            }
            let server = self.clone();
            let names = self.work(&self.beside, move || {
                server.trim_log()?;
                // Once an hour is enough.
                if round % 1200 == 10 {
                    server.hub.people.back_up()?;
                }
                server.hub.projects()
            });
            for name in names.await.map_err(|e| self.said("hub", &e)).unwrap_or_default() {
                if known.contains(&name) {
                    continue;
                }
                let (server, wanted) = (self.clone(), name.clone());
                match self.work(&self.beside, move || server.hub.project(&wanted)).await {
                    Ok(project) => {
                        self.attend(&project);
                        lines.spawn(self.clone().line(project));
                        known.insert(name);
                    }
                    // The others go on, and so does this one when it is well again.
                    Err(e) => self.said(&name, &e),
                }
            }
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                () = self.wake.notified() => {}
                _ = ends.wait_for(|ends| *ends) => break,
            }
        }
        // Checks are programs, and none may go on when the hub is gone.
        while lines.join_next().await.is_some() {}
    }

    /// The way to trunk has a thread of its own, because a check may take an hour. It begins again
    /// if it breaks.
    async fn line(self: Arc<Self>, project: Arc<Project>) {
        let mut ends = self.ends.subscribe();
        // Their checks are programs of strangers, and here are the data of all projects.
        let is_for_others = self.hub.origin().is_some();
        while !*ends.borrow() {
            let stop = Stop::default();
            let (says, mut said_so) = oneshot::channel();
            let (this, until, home) = (project.clone(), stop.clone(), self.dir.clone());
            std::thread::spawn(move || {
                let run = || {
                    let person = std::env::home_dir().unwrap_or_else(|| home.clone());
                    if is_for_others {
                        return this.run_line(None, &until);
                    }
                    let slots = Slots::new(&home.join("slots").join(&this.file), at_once(), &person, &[home.parent().unwrap_or(&home)])?;
                    slots.renew_after(DAY);
                    this.run_line(&slots, &until)
                };
                _ = says.send(run());
            });
            let result = tokio::select! {
                result = &mut said_so => result,
                () = async { _ = ends.wait_for(|ends| *ends).await } => {
                    stop.stop();
                    project.bell.ring([Topic::Landing]);
                    said_so.await
                }
            };
            // The panic itself is in the log already.
            if let Err(e) = result.unwrap_or_else(|_| Err(err!("internal", "It broke."))) {
                self.said(&format!("{}: landing", project.name), &e);
                tokio::time::sleep(TICK).await;
            }
        }
    }

    fn attend(self: &Arc<Self>, project: &Arc<Project>) {
        let again = |what, topics, first, pause, f| _ = tokio::spawn(self.clone().again(project.clone(), what, topics, first, pause, f));
        again("team", vec![Topic::Tasks], Duration::ZERO, TICK, |project, _| project.tick());
        again("Git", vec![Topic::Landing], Duration::ZERO, MINUTE, |project, _| project.reflect());
        again("numbers", vec![Topic::Landing], Duration::ZERO, MINUTE, |project, stopped| project.count(stopped));
        again("housekeeping", vec![], MINUTE, 10 * MINUTE, |project, stopped| project.care(stopped));
    }

    /// Does something for a project again and again: after a pause, or when one of the topics rings.
    /// If it fails or even panics, that is in the log once, and it is tried again.
    async fn again(self: Arc<Self>, project: Arc<Project>, what: &'static str, topics: Vec<Topic>, first: Duration, pause: Duration, f: Job) {
        let mut ends = self.ends.subscribe();
        let about = format!("{}: {what}", project.name);
        let mut failed = 0;
        let mut wait = first;
        let mut since = project.bell.now();
        loop {
            let debounce = if failed > 0 { wait / 20 } else { (wait / 20).min(Duration::from_millis(50)) };
            tokio::select! {
                () = async {
                    // Not at once again, so that many landings in a row are one piece of work.
                    tokio::time::sleep(debounce).await;
                    project.bell.wait(&topics, since, tokio::time::Instant::now() + wait.saturating_sub(debounce)).await;
                } => {}
                _ = ends.wait_for(|ends| *ends) => return,
            }
            since = project.bell.now();
            let (server, this) = (self.clone(), project.clone());
            let work = move || f(&this, &|| *server.ends.borrow());
            let done = if what == "Git" && project.is_for_others() && project.policy().mirror.is_some() {
                match self.hub.people.owner_of(&project.file) {
                    Ok(owner) => self.far(owner, work).await,
                    Err(e) => Err(e),
                }
            } else {
                self.work(&self.beside, work).await
            };
            project.went(what, &done);
            failed = if done.is_ok() { 0 } else { failed + 1 };
            wait = (pause * (1 << failed.min(5))).min((pause * 6).max(10 * MINUTE));
            match done {
                Ok(()) => _ = self.trouble.lock().remove(&about),
                Err(e) => self.said(&about, &e),
            }
        }
    }

    /// Writes trouble into the log, but not the same every few seconds.
    fn said(&self, about: &str, error: &Error) {
        if self.trouble.lock().insert(about.into(), error.message.clone()).as_ref() != Some(&error.message) {
            log(&format!("{about}: {}", error.message));
        }
    }

    /// Two files of this size are all that the log ever takes.
    fn trim_log(&self) -> Result<()> {
        let file = self.dir.join("hub.log");
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > LOG) {
            std::fs::copy(&file, self.dir.join("hub.log.old"))?;
            // Whoever writes to it only ever adds to its end, wherever that is.
            File::options().write(true).open(&file)?.set_len(0)?;
        }
        Ok(())
    }
}

/// Something done for a project. The function says whether the hub ends.
type Job = fn(&Project, &dyn Fn() -> bool) -> Result<()>;

/// `knujia restore`: puts the last good copy of a project in its place. Fails while a hub runs.
pub fn restore(home: &Path, project: &str) -> Result<Reply> {
    let dir = home.join("hub");
    let _alone = Pid::take(dir.join("hub.pid"))?;
    let made = care::copied(&dir, project).unwrap_or_default();
    care::go_back(&dir, project)?;
    care::change_places(&dir)?;
    Ok(reply! { "restored": project, "as_it_was": format!("{} ago", ago(made)), "damaged": dir.join("damaged").display().to_string() })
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
        return db::disk_full();
    }
    if db::is_damaged(&error) {
        return db::damaged(&["the file of the project can't be read".into()]);
    }
    err!("internal", "Something broke in the hub (error {number} in its log).").status(500).next("Try again. If it stays, tell the person.")
}

/// `hub.pid`: whoever has it locked is the hub. A number that is left over after a crash may belong to
/// somebody else by now, and `knujia stop` ends whoever is in a locked one. So the old file is never locked
/// again: a new one takes its place, which is locked and has our number by then.
struct Pid(File);

impl Pid {
    fn take(path: PathBuf) -> Result<Pid> {
        // One after the other.
        let turn = File::open(path.parent().unwrap_or(Path::new(".")))?;
        turn.lock()?;
        let is_taken = || File::open(&path).is_ok_and(|file| flock(&file, FlockOperation::NonBlockingLockShared).is_err());
        // A program that the last hub was just starting holds it too, for some milliseconds.
        if (0..50).all(|_| is_taken() && { std::thread::sleep(Duration::from_millis(10)); true }) {
            let pid = std::fs::read_to_string(&path)?;
            return Err(err!("already_running", "Another hub has these data already (process {}).", pid.trim()).status(409).next("knujia stop ends it."));
        }
        let new = path.with_extension("new");
        let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
        flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        writeln!(file, "{}", std::process::id())?;
        std::fs::rename(new, path)?;
        Ok(Pid(file))
    }

    /// Whether the file at this path isn't the one we have locked any more: somebody has deleted the
    /// home, and maybe another hub has begun a new one in its place.
    fn is_lost(&self, path: &Path) -> bool {
        match (std::fs::metadata(path), self.0.metadata()) {
            (Ok(there), Ok(ours)) => (there.dev(), there.ino()) != (ours.dev(), ours.ino()),
            (Err(e), _) => e.kind() == io::ErrorKind::NotFound,
            _ => false,
        }
    }
}

impl Drop for Pid {
    /// A program that is being started right now has this file open too, for a moment, and would keep the lock.
    fn drop(&mut self) {
        _ = flock(&self.0, FlockOperation::Unlock);
    }
}
