//! The hub as a process: one for each data directory, reached over HTTP, until it is told to stop.
//!
//! The connections are served by hyper directly. A connection costs a few kilobytes and no thread,
//! also while a command waits. Commands use the disk, so they run on threads of their own.

mod access;
mod api;
mod door;
mod clone;
pub mod passkey;
mod spent;
mod straight;
mod stream;

use crate::hub::{Caller, Hub};
use crate::open;
use crate::people::asked_by;
use crate::project::Project;
use crate::{Topic, care, db, doors};
use access::Access;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::response::Response;
use hyper::Request;
use hyper::body::{Body as _, Incoming};
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST, HeaderMap, HeaderValue, RETRY_AFTER, STRICT_TRANSPORT_SECURITY};
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use knujia_core::reply::Reply;
use knujia_core::time::{ago, now};
use knujia_core::{Error, Hash, Result, err, reply};
use parking_lot::Mutex;
use rustix::fs::{FlockOperation, flock};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
pub use spent::aside;
use spent::SPENT;
use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use stream::{Coming, Patient, UntilTheEnd};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tokio::task::JoinSet;

/// How many commands run at the same time. The others wait for their turn.
const AT_ONCE: usize = 24;
/// Calls that the keeper answers. Each has a thread for as long as it takes, and asks the hub itself
/// meanwhile. So they have threads of their own, or they would wait for each other for ever.
const HERE: usize = 400;
/// How many answers for a clone are worked out at the same time, and how many are on their way.
const CLONES: usize = 2;
const OUT: usize = 256;
/// What goes on beside the commands, for all projects together.
pub(crate) const BESIDE: usize = 16;
/// Histories that come in. An account has one of these places, so that nobody holds up all others.
const FAR: usize = 4;
/// How long somebody may take to say what they want, and how long an idle connection stays open.
const PATIENCE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// How often the projects are looked after.
const TICK: Duration = Duration::from_secs(3);
/// How long somebody without a token may take, on a hub for others: until it is clear what they want, and until
/// all of it is there.
const HEAD_OF_A_STRANGER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 5 });
const BODY_OF_A_STRANGER: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 10 });
/// How long nothing may happen until a hub that can sleep does so. Waking up takes two seconds.
const QUIET: Duration = Duration::from_secs(120);
/// The same as long as nobody known has done anything. Anybody can open a page, and they can't keep it awake.
const STRANGERS: Duration = Duration::from_secs(30);
/// So long all of them together may have it awake on one day. Then they have to wait for the next, and nobody else has to.
const VISITS: Duration = Duration::from_secs(30 * 60);
/// And so much they may take away. What somebody needs to come in goes on after that.
const TAKES: u64 = 100 << 20;
/// And so long a processor may work for them. Each page by itself may be as slow as it is.
const WORK: Duration = Duration::from_secs(120);
const WAY_IN: [&str; 5] = ["in", "join", "get", "assets", "api"];
const MINUTE: Duration = Duration::from_secs(60);
/// The header with the secret of what stands in front of a hub for others.
const FRONT: &str = "knujia-front";
const LOG: u64 = 8 << 20;
/// How long a call that goes on to a hub elsewhere gets to finish when this one ends.
const HERE_LASTS: Duration = Duration::from_secs(1);
/// How long what is running gets to finish when the hub ends.
const LAST_CALL: Duration = Duration::from_secs(10);

/// What has happened since the hub began, for one that can sleep.
pub(crate) struct Seen {
    begun: Instant,
    /// Somebody whom it knows was here, if only to wait. Then it isn't the time of strangers that goes by.
    pub(crate) is_known: bool,
    /// When somebody known did something last, other than waiting or looking at an open page.
    pub(crate) deed: Option<Instant>,
}

/// What time it is for a hub that can sleep. In a test it stands still, except when that says how much time goes by.
#[derive(Default)]
pub(crate) struct Clock(Mutex<Option<Instant>>);

impl Clock {
    pub(crate) fn now(&self) -> Instant {
        self.0.lock().unwrap_or_else(Instant::now)
    }

    #[cfg(test)]
    pub(crate) fn goes(&self, time: Duration) {
        let now = self.now();
        *self.0.lock() = Some(now + time);
    }
}

pub struct Server {
    pub hub: Arc<Hub>,
    access: Access,
    /// What proves that a request comes through what stands in front of a hub for others.
    front: OnceLock<Hash>,
    /// When this computer is taken away from a hub that can sleep.
    lasts: OnceLock<Instant>,
    pub(crate) clock: Clock,
    pub(crate) seen: Mutex<Seen>,
    /// What strangers have taken away and sent since it began.
    pub(crate) taken: AtomicU64,
    /// How many microseconds a processor has worked for them since then.
    spent: Arc<AtomicU64>,
    tickets: Mutex<Vec<straight::Ticket>>,
    turns: Arc<Semaphore>,
    /// For what Git works out for those who clone, and for what is on its way to them.
    clones: Arc<Semaphore>,
    out: Arc<Semaphore>,
    here: Arc<Semaphore>,
    pub(crate) beside: Arc<Semaphore>,
    far: Arc<Semaphore>,
    /// Whose something is out there right now.
    away: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Memory for what is on its way in, in kilobytes.
    pub(crate) room: Semaphore,
    ends: watch::Sender<bool>,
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

/// What all strangers together may still have of a day.
struct Left {
    awake: Duration,
    bytes: u64,
    work: Duration,
}

/// What somebody needs to come in, whatever others have used up.
fn is_way_in(path: &str) -> bool {
    path.split('/').nth(1).is_some_and(|first| WAY_IN.contains(&first))
}

fn tomorrow() -> Response {
    let said = "Visitors have had today what this hub can give them for nothing. Come back tomorrow, or as somebody who has access.\n";
    Response::builder().status(503).header(CONTENT_TYPE, "text/plain; charset=utf-8").header(RETRY_AFTER, "3600").body(Body::from(said)).expect("this is fine")
}

fn today() -> i64 {
    now() / DAY.as_millis() as i64
}

/// For the pages of a hub for others that let somebody in.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// Whose the link is that they have opened.
    pub whose: Option<String>,
    /// The browser that is asking, among all that opens an account.
    pub id: Option<i64>,
}

impl Server {
    /// Takes possession of the data in a home directory. Fails if another hub has it.
    pub fn open(home: &Path) -> Result<Server> {
        let dir = home.join("hub");
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let pid = Pid::take(dir.join("hub.pid"))?;
        // Before anybody can ask us: what is left of a check may be waiting at our port.
        let below = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
        let dirs: Vec<_> = below(dir.join("slots")).flat_map(below).collect();
        knujia_checks::Slots::sweep_many(&dirs);
        let hub = Arc::new(Hub::open(home)?);
        Ok(Server {
            access: Access::new(hub.people.clone()),
            hub,
            front: OnceLock::new(),
            lasts: OnceLock::new(),
            clock: Clock::default(),
            seen: Mutex::new(Seen { begun: Instant::now(), is_known: false, deed: None }),
            taken: AtomicU64::new(0),
            spent: Arc::default(),
            tickets: Mutex::default(),
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            clones: Arc::new(Semaphore::new(CLONES)),
            out: Arc::new(Semaphore::new(OUT)),
            here: Arc::new(Semaphore::new(HERE)),
            beside: Arc::new(Semaphore::new(BESIDE)),
            far: Arc::new(Semaphore::new(FAR)),
            away: Mutex::default(),
            room: Semaphore::new(api::ROOM_KB),
            ends: watch::Sender::new(false),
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
        _ = self.hub.people.front.set(front.into());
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

    /// Makes this a hub that sleeps when nothing happens: it ends, and something else starts it again when somebody
    /// needs it. That is worth it where every minute counts. After this time it is ended anyway.
    pub fn lasts(&self, time: Duration) {
        _ = self.lasts.set(self.clock.now() + time);
    }

    /// What is left for strangers today. `None` if it doesn't sleep.
    fn visits(&self) -> Option<Left> {
        self.lasts.get()?;
        let file = std::fs::read(self.dir.join("visits.json")).ok().and_then(|file| serde_json::from_slice::<(i64, u64, u64, u64)>(&file).ok());
        let (_, seconds, bytes, micros) = file.filter(|(day, ..)| *day == today()).unwrap_or_default();
        Some(Left {
            awake: VISITS.saturating_sub(Duration::from_secs(seconds)),
            bytes: TAKES.saturating_sub(bytes + self.taken.load(Ordering::Relaxed)),
            work: WORK.saturating_sub(Duration::from_micros(micros + self.spent.load(Ordering::Relaxed))),
        })
    }

    /// An answer for a stranger, if there is enough left for it today. What is on its way is counted before it begins,
    /// so many at the same time don't get more.
    fn rations(&self, path: &str, answer: Response) -> Response {
        let size = answer.body().size_hint().upper().unwrap_or(0);
        if is_way_in(path) || self.visits().is_none_or(|left| size <= left.bytes) {
            self.taken.fetch_add(size, Ordering::Relaxed);
            return answer;
        }
        tomorrow()
    }

    /// Writes down what strangers have had: also how long it was awake, if nobody else came. That is in whole minutes,
    /// because that is what it costs.
    fn count_visit(&self) -> Result<()> {
        let Seen { begun, is_known, .. } = *self.seen.lock();
        let Some(left) = self.visits() else { return Ok(()) };
        if is_known && self.taken.load(Ordering::Relaxed) + self.spent.load(Ordering::Relaxed) == 0 {
            return Ok(());
        }
        let awake = if is_known { 0 } else { ((self.clock.now() - begun).as_secs() / 60 + 1) * 60 };
        Ok(std::fs::write(self.dir.join("visits.json"), serde_json::to_vec(&(today(), (VISITS - left.awake).as_secs() + awake, TAKES - left.bytes, (WORK - left.work).as_micros() as u64))?)?)
    }

    /// Whether what the hub costs is for them. Only where it costs something does that have to be asked.
    fn is_for(&self, who: &Caller) -> bool {
        self.lasts.get().is_none() || self.hub.people.belongs(&who.owner)
    }

    /// Somebody did something, so the hub stays awake, if it is there for them.
    fn did(&self, who: &Caller) {
        if self.is_for(who) {
            self.goes_on();
        }
    }

    fn goes_on(&self) {
        let mut seen = self.seen.lock();
        (seen.is_known, seen.deed) = (true, Some(self.clock.now()));
    }

    /// Waits until it is time to sleep.
    async fn is_tired(&self) {
        while let Some(time) = self.stays() {
            tokio::time::sleep(if cfg!(test) { Duration::from_millis(5) } else { time }).await;
        }
        log("nothing happens, so the hub sleeps");
    }

    /// When to ask again whether it is time to sleep, and `None` if it is. The nearer the end, the shorter the silence
    /// that is taken for it, so that nobody is cut off in the middle of something.
    pub(crate) fn stays(&self) -> Option<Duration> {
        let Some(end) = self.lasts.get() else { return Some(DAY) };
        let now = self.clock.now();
        // Nobody asks while the hub merges what somebody has handed in. That is its own work, and ends by itself.
        if self.hub.open.lands() && now < *end {
            return Some(Duration::from_millis(100));
        }
        let Seen { begun, is_known, deed } = *self.seen.lock();
        let (since, quiet, most) = match deed {
            Some(deed) => (deed, QUIET, 5),
            None if is_known => (begun, STRANGERS, 2),
            // Whoever wakes it up says what they want within a few seconds.
            None => (begun, STRANGERS.min(self.visits()?.awake.max(Duration::from_secs(5))), 2),
        };
        let quiet_for = now.saturating_duration_since(since);
        let left = quiet.min(end.saturating_duration_since(now) / 4).saturating_sub(quiet_for);
        let is_idle = self.turns.available_permits() == AT_ONCE && self.beside.available_permits() == BESIDE && self.far.available_permits() == FAR && self.out.available_permits() == OUT && !self.hub.is_busy();
        // Strangers don't keep it awake with a lot of work either, also when somebody known was here before them.
        let is_time = left.is_zero() && (is_idle || now >= *end || quiet_for >= quiet * most);
        (!is_time).then(|| left.max(Duration::from_millis(20)))
    }

    /// Whom such a link would let in.
    pub fn whose(&self, code: &str) -> Option<String> {
        self.access.whose(code)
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
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(AT_ONCE + HERE + BESIDE + FAR + OUT).enable_all().build()?;
        log(&format!("hub {} begins, process {}", knujia_core::VERSION, std::process::id()));
        let result = runtime.block_on(self.clone().serve(listeners, Arc::new(with), most));
        self.count_visit().unwrap_or_else(|e| self.said("visits", &e));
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
            () = self.is_tired() => {}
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
        // What somebody known takes away is a deed as long as it goes on, or the hub would fall asleep over it.
        let is_deed = Arc::new(AtomicBool::new(false));
        let goes_on = {
            let (server, is_deed) = (self.clone(), is_deed.clone());
            Box::new(move || if is_deed.load(Ordering::Relaxed) { server.goes_on() })
        };
        let service = service_fn(|mut request: Request<Incoming>| {
            let (server, with, is_known, is_deed) = (self.clone(), with.clone(), is_known.clone(), is_deed.clone());
            async move {
                let has_ticket = server.takes_ticket(&mut request);
                let is_through = has_ticket || server.is_through(request.headers());
                let caller = server.caller(request.headers()).ok();
                let has_token = caller.is_some();
                let by = server.token(request.headers()).filter(|_| has_token);
                is_known.fetch_or(is_through || has_token, Ordering::Relaxed);
                let who = caller.map(|id| id.who.clone()).or_else(|| server.visitor(&request));
                let is_stranger = !who.is_some_and(|who| server.is_for(&who));
                let path = request.uri().path().to_string();
                let (head, body) = request.into_parts();
                let body = Coming::new(body, (server.hub.origin().is_some() && !has_token).then_some(BODY_OF_A_STRANGER));
                let is_quiet = head.headers.contains_key(api::QUIET) || access::text(&head.headers, ACCEPT) == "text/event-stream";
                is_deed.store(!is_stranger && !is_quiet, Ordering::Relaxed);
                let spent = if is_stranger { server.spent.clone() } else { Arc::default() };
                let mut answer = match is_stranger && !is_way_in(&path) && server.visits().is_some_and(|left| left.work.is_zero()) {
                    true => Ok(tomorrow()),
                    false => SPENT.scope(spent, asked_by(by, server.clone().answer(Request::from_parts(head, Body::new(body.clone())), &with, is_through))).await,
                };
                if has_ticket {
                    answer.iter_mut().for_each(|answer| server.lets_hear(answer));
                } else if is_stranger {
                    answer = answer.map(|answer| server.rations(&path, answer));
                }
                let took = body.read_on().await;
                if is_stranger {
                    server.taken.fetch_add(took, Ordering::Relaxed);
                }
                answer
            }
        });
        let connection = http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(PATIENCE).max_buf_size(64 << 10).serve_connection(TokioIo::new(Patient::new(stream, PATIENCE, goes_on)), service);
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
        // Somebody who is just coming in is no stranger any more. But to open an invitation isn't a deed, or whoever has one
        // could keep the hub awake for all of its seven days.
        if request.uri().path().split('/').any(|part| door::is_code(part) && (self.whose(part).is_some() || self.hub.people.invitation(part).is_ok())) {
            self.seen.lock().is_known = true;
        }
        let mut answer = match clone::Wanted::of(&request) {
            Some(wanted) => self.clone_of(wanted, request).await,
            None => self.site(request, with).await,
        };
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
        if let Some(answer) = self.hand_out(&head).await {
            return answer;
        }
        let mut request = Request::from_parts(head, body);
        if let Some(answer) = self.sends_on(&request) {
            return answer;
        }
        // Before it is asked who this is, so that nobody who is signed out meanwhile stays.
        let out = self.hub.people.out.subscribe();
        let mut who = self.visitor(&request);
        if who.is_some() && !request.method().is_safe() {
            // They decide how long the rest takes, and may be signed out until it is here.
            let (head, mut body) = request.into_parts();
            let no = |e: Error| Response::builder().status(e.status).header("content-type", "application/json").body(Body::from(e.to_json().to_string())).expect("this is fine");
            let body = match self.receive(&head, &mut body, api::BODY).await {
                Ok(body) => Bytes::from(body),
                Err(e) => return no(e),
            };
            request = Request::from_parts(head, Body::from(body.clone()));
            who = self.visitor(&request);
            if let Some(Err(e)) = who.as_ref().map(|who| self.agreed(&who.name, &request, &body)) {
                return no(e);
            }
        }
        let is_in = self.is_in(&request, who.is_some());
        request.extensions_mut().insert(Person(who.clone()));
        let entry = Entry {
            whose: request.uri().path().strip_prefix("/in/").and_then(|code| self.whose(code)),
            id: self.looking(request.headers()).and_then(|hash| self.hub.people.by_hash(hash)).map(|id| id.id),
        };
        request.extensions_mut().insert(entry);
        let answer = TowerToHyperService::new(with.site.clone()).call(request).await.unwrap_or_else(|never| match never {});
        match access::text(answer.headers(), CONTENT_TYPE).starts_with("text/event-stream") {
            true => answer.map(|body| Body::new(UntilTheEnd::new(body, self.ends.subscribe(), out, is_in))),
            false => {
                who.iter().for_each(|who| self.did(who));
                answer
            }
        }
    }

    /// Whether somebody who looks at a page could still open it, whenever that is asked.
    fn is_in(&self, request: &Request<Body>, is_known: bool) -> impl Fn() -> bool + Send + Sync + 'static {
        let hash = self.looking(request.headers()).filter(|_| is_known);
        let (people, path) = (self.hub.people.clone(), request.uri().path().to_string());
        move || {
            let id = hash.and_then(|hash| people.by_hash(hash));
            is_known == id.is_some() && doors::enter(&people, "GET", &path, id.as_ref().map(|id| &id.who), None).is_ok()
        }
    }

    /// Runs something that uses the disk. It comes to its end also if nobody waits for it any more.
    async fn work<T: Send + 'static>(&self, turns: &Arc<Semaphore>, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
        Server::with(turns.clone().acquire_owned().await?, f).await
    }

    async fn with<T: Send + 'static>(turn: OwnedSemaphorePermit, f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
        let work = aside(move || {
            let _turn = turn;
            f()
        });
        // The panic itself is in the log already.
        work.await.unwrap_or_else(|e| Err(err!("internal", "A command broke: {e}").status(500)))
    }

    /// The same for a history that comes in or is changed, which may take long or wait for a network.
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

    /// Whatever goes on by itself for the projects that are open, and closes those that nobody uses.
    async fn look_after(self: Arc<Self>) {
        let mut ends = self.ends.subscribe();
        let rounds = tokio::spawn(self.clone().rounds());
        let mut lines = JoinSet::new();
        let mut copied = Instant::now();
        loop {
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
            let is_late = copied.elapsed() > 60 * MINUTE;
            if is_late {
                copied = Instant::now();
            }
            let server = self.clone();
            let opened = self.work(&self.beside, move || {
                server.trim_log()?;
                if is_late {
                    server.hub.people.back_up()?;
                }
                let opened = server.hub.open.new_ones();
                server.hub.close(open::QUIET);
                server.hub.delete_old().unwrap_or_else(|e| server.said("deleting", &e));
                Ok(opened)
            });
            for project in opened.await.map_err(|e| self.said("hub", &e)).unwrap_or_default() {
                self.attend(&project);
                lines.spawn(self.clone().line(Arc::downgrade(&project)));
            }
            while lines.try_join_next().is_some() {}
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                () = self.hub.open.opened.notified() => {}
                _ = ends.wait_for(|ends| *ends) => break,
            }
        }
        _ = rounds.await;
        while lines.join_next().await.is_some() {}
    }

    /// Goes from project to project, also to those that nobody uses: there may be work in line from before the hub
    /// started, once a day each gets its copy, and what has failed is tried again. The next one is opened when
    /// this one is closed again, so they never are all open for it.
    async fn rounds(self: Arc<Self>) {
        let mut ends = self.ends.subscribe();
        let mut next: HashMap<String, Instant> = HashMap::new();
        while !*ends.borrow() {
            let server = self.clone();
            let files = self.work(&self.beside, move || server.hub.by_age()).await.map_err(|e| self.said("hub", &e)).unwrap_or_default();
            next.retain(|file, _| files.contains(file));
            for file in files {
                // Whoever calls right after the start comes first, so nothing large begins then.
                let is_first = !next.contains_key(&file);
                if next.get(&file).is_some_and(|at| *at > Instant::now()) || !is_first && !self.hub.is_due(&file) {
                    continue;
                }
                next.insert(file.clone(), Instant::now() + if is_first { MINUTE } else { 10 * MINUTE });
                let (server, this) = (self.clone(), file.clone());
                let done = self.work(&self.beside, move || {
                    let project = server.hub.reach_file(&this)?;
                    if !is_first {
                        // It may be open still, and its line at rest.
                        project.memory.bell.ring([Topic::Landing]);
                        server.went(&project, "housekeeping", project.care(&|| *server.ends.borrow()));
                    }
                    Ok(())
                });
                match done.await {
                    Ok(()) => _ = self.trouble.lock().remove(&file),
                    // The others go on, and so does this one when it is well again.
                    Err(e) => self.said(&file, &e),
                }
                // What is stuck doesn't stop the others.
                for _ in 0..600 {
                    if !self.hub.will_close(&file) || *ends.borrow() {
                        break;
                    }
                    self.hub.open.opened.notify_one();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            tokio::select! {
                () = tokio::time::sleep(MINUTE) => {}
                _ = ends.wait_for(|ends| *ends) => {}
            }
        }
    }

    /// The way to trunk has a thread of its own as long as there is something on it, because nobody should
    /// wait for a turn of theirs before they hear how it went. It begins again if it breaks.
    async fn line(self: Arc<Self>, project: Weak<Project>) {
        let mut ends = self.ends.subscribe();
        while !*ends.borrow() {
            let Some(this) = project.upgrade() else { return };
            let (memory, mut open, name) = (this.memory.clone(), this.open.subscribe(), this.name.clone());
            // Before it looks, so that whatever comes at its end begins it once more.
            let since = memory.bell.now();
            let (says, mut said_so) = oneshot::channel();
            let until = self.ends.subscribe();
            std::thread::spawn(move || {
                let done = this.run_line(&|| *until.borrow() || this.memory.off.load(Ordering::Relaxed));
                drop(this);
                _ = says.send(done);
            });
            let result = tokio::select! {
                result = &mut said_so => result,
                () = async { _ = ends.wait_for(|ends| *ends).await } => {
                    memory.bell.ring([Topic::Landing]);
                    said_so.await
                }
            };
            // The panic itself is in the log already.
            if let Err(e) = result.unwrap_or_else(|_| Err(err!("internal", "It broke."))) {
                self.said(&format!("{name}: landing"), &e);
                tokio::time::sleep(TICK).await;
                continue;
            }
            if memory.is_quiet(open::QUIET) {
                // Now nothing holds it any more.
                self.hub.open.opened.notify_one();
            }
            let until = memory.look_again.lock().unwrap_or_else(|| Instant::now() + DAY);
            tokio::select! {
                () = memory.bell.wait(&[Topic::Landing], since, until.into()) => {}
                _ = open.changed() => {}
                _ = ends.wait_for(|ends| *ends) => {}
            }
        }
    }

    fn attend(self: &Arc<Self>, project: &Arc<Project>) {
        let jobs: [(&'static str, Topic, Duration, Job); 3] = [
            ("team", Topic::Tasks, TICK, |project, _| project.tick()),
            ("Git", Topic::Landing, MINUTE, |project, _| project.reflect()),
            ("numbers", Topic::Landing, MINUTE, |project, stopped| project.count(stopped)),
        ];
        // Each of them once, before it is closed again.
        project.busy.store(jobs.len(), Ordering::Relaxed);
        for (what, topic, pause, f) in jobs {
            tokio::spawn(self.clone().again(Arc::downgrade(project), what, topic, pause, f));
        }
    }

    /// Does something for a project again and again until it is closed: after a pause, or when the topic rings.
    /// If it fails or even panics, that is in the log once, and it is tried again.
    async fn again(self: Arc<Self>, project: Weak<Project>, what: &'static str, topic: Topic, pause: Duration, f: Job) {
        let Some((memory, mut open)) = project.upgrade().map(|this| (this.memory.clone(), this.open.subscribe())) else { return };
        let mut ends = self.ends.subscribe();
        let mut failed: Option<u32> = None;
        let mut wait = Duration::ZERO;
        let mut since = memory.bell.now();
        loop {
            let debounce = if failed > Some(0) { wait / 20 } else { (wait / 20).min(Duration::from_millis(50)) };
            tokio::select! {
                () = async {
                    // Not at once again, so that many landings in a row are one piece of work.
                    tokio::time::sleep(debounce).await;
                    memory.bell.wait(std::slice::from_ref(&topic), since, tokio::time::Instant::now() + wait.saturating_sub(debounce)).await;
                } => {}
                _ = open.changed() => return,
                _ = ends.wait_for(|ends| *ends) => return,
            }
            since = memory.bell.now();
            let Some(this) = project.upgrade() else { return };
            let (server, is_first) = (self.clone(), failed.is_none());
            let work = move || {
                // While its history comes in there is nothing to do for it, and all of this would wait for that.
                let run = || if this.memory.is_ready().is_ok() { f(&this, &|| *server.ends.borrow() || this.memory.off.load(Ordering::Relaxed)) } else { Ok(()) };
                let done = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Err(err!("internal", "It broke.")));
                let is_done = done.is_ok();
                server.went(&this, what, done);
                if is_first {
                    this.busy.fetch_sub(1, Ordering::Relaxed);
                }
                Ok(is_done)
            };
            let done = self.work(&self.beside, work).await;
            let times = if done.unwrap_or(false) { 0 } else { failed.unwrap_or(0) + 1 };
            failed = Some(times);
            wait = (pause * (1 << times.min(5))).min((pause * 6).max(10 * MINUTE));
        }
    }

    /// How something went that goes on by itself.
    fn went(&self, project: &Project, what: &'static str, done: Result<()>) {
        project.went(what, &done);
        let about = format!("{}: {what}", project.name);
        match done {
            Ok(()) => _ = self.trouble.lock().remove(&about),
            Err(e) => self.said(&about, &e),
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
    let error = db::if_full(error);
    if error.is("disk_full") {
        return error;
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
