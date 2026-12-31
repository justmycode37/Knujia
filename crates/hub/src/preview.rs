//! The product itself, for whoever wants to try it: as it is now, as somebody has it, or as it was.
//!
//! Every state gets a door, which is a port of its own that stays. The product behind it runs only
//! as long as somebody looks, and starts again when somebody comes back. The address has another
//! host name than the site and than every other project's product, because cookies don't care about
//! ports. Whoever writes a product can still get to see the site's, so that is only good for looking
//! (server/access.rs).
//!
//! The door answers under this name only. Otherwise a website could give itself a name that leads to
//! this computer, and would read what the person has in their product.

use crate::project::{Project, View};
use crate::work;
use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use knujia_checks::{Preview, Products, Slots, Stop, guess, remove_all};
use knujia_core::ids::{Ref, parse_ref};
use knujia_core::objects::{Source, find};
use knujia_core::reply::short;
use knujia_core::{Error, Hash, Result, err};
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, join};
use tokio::time::timeout;

pub struct Previews {
    /// The home of the hub. Products run in `hub/previews/<project>`, and must not read the rest.
    home: PathBuf,
    products: Mutex<Option<Arc<Products>>>,
    /// The one asked for last is at the end.
    doors: Mutex<Vec<Arc<Door>>>,
    /// What didn't start, and when.
    broken: Mutex<HashMap<Hash, Instant>>,
}

struct Door {
    /// The state behind it. None: always the newest, so whoever has it open gets what is better.
    tree: Option<Hash>,
    address: String,
    port: u16,
    /// Where the product behind it keeps its data. The copy that a state other than now gets is made
    /// when somebody comes.
    data: PathBuf,
    copied: Mutex<bool>,
    /// What ran behind it last.
    shown: Mutex<Option<Hash>>,
    /// Somebody has looked since the last tick.
    busy: AtomicBool,
    closed: AtomicBool,
}

/// How to show a state of the project.
#[derive(Clone, Debug, PartialEq)]
enum Way {
    Run(Preview),
    /// Pages that need no program, in this directory.
    Pages(&'static str),
}

/// As many run at the same time: now, and two next to each other.
const AT_ONCE: usize = 3;
const DOORS: usize = 20;
/// How long a visitor may take to say what they want.
const PATIENCE: Duration = Duration::from_secs(10);
/// How much they may say before what they want is clear.
const HEAD: usize = 64 << 10;
/// How long a product runs on when nobody looks any more.
const IDLE: Duration = Duration::from_secs(600);
/// How long nobody is offered what didn't start. The computer may only have been busy.
const REST: Duration = Duration::from_secs(600);

impl Previews {
    pub fn new(home: PathBuf) -> Previews {
        Previews { home, products: Mutex::default(), doors: Mutex::default(), broken: Mutex::default() }
    }

    fn products(&self, project: &str) -> Result<Arc<Products>> {
        // Making the slots tidies up there, so nobody may have one before that is over.
        let mut products = self.products.lock();
        if let Some(products) = &*products {
            return Ok(products.clone());
        }
        let person = std::env::home_dir().ok_or_else(|| err!("no_home", "There is no home directory."))?;
        let slots = Slots::new(&self.home.join("hub/previews").join(project), AT_ONCE, &person, &[&self.home])?;
        Ok(products.insert(Arc::new(Products::new(slots))).clone())
    }

    /// What the product of now remembers. It belongs to the person, and outlives every version.
    fn data(&self, project: &str) -> PathBuf {
        self.home.join("hub/data").join(project)
    }

    /// The same for another state, which must not spoil it.
    fn copy(&self, project: &str, tree: Hash) -> PathBuf {
        self.home.join("hub/previews").join(project).join(format!("data-{}", tree.short()))
    }

    /// Ends what nobody looks at any more.
    pub fn tick(&self) {
        let Some(products) = self.products.lock().clone() else { return };
        for door in self.doors.lock().iter().filter(|door| door.busy.swap(false, Ordering::Relaxed)) {
            door.shown.lock().iter().for_each(|tree| products.touch(*tree, &door.data));
        }
        products.close_idle(IDLE);
        self.broken.lock().retain(|_, at| at.elapsed() < REST);
    }
}

impl Project {
    /// The address where a state of the product can be tried: of an agent, of S5 or C6, or now.
    pub fn preview(&self, at: Option<&str>) -> Result<String> {
        let tree = self.read(|view| {
            let tree = tree_at(view, at)?;
            way(view, tree).map(|_| at.map(|_| tree))
        })?;
        let mut doors = self.previews.doors.lock();
        if let Some(i) = doors.iter().position(|door| door.tree == tree) {
            let door = doors.remove(i);
            doors.push(door.clone());
            return Ok(door.address.clone());
        }
        // Now has the same address every time if it can be, because browsers keep things by address.
        let before: Option<u16> = if tree.is_none() { self.read(|view| view.value("SELECT value FROM settings WHERE key = 'door'", ()))?.and_then(|port: String| port.parse().ok()) } else { None };
        let listener = before.and_then(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()).map_or_else(|| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)), Ok)?;
        let port = listener.local_addr()?.port();
        if tree.is_none() && before != Some(port) {
            self.write(|tx| tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('door', ?1)", (port.to_string(),)))?;
        }
        let address = format!("http://{}:{port}/", host(at, &self.name));
        let data = tree.map_or_else(|| self.previews.data(&self.name), |tree| self.previews.copy(&self.name, tree));
        let door = Arc::new(Door {
            tree,
            address: address.clone(),
            port,
            data,
            copied: Mutex::new(tree.is_none()),
            shown: Mutex::default(),
            busy: AtomicBool::new(true),
            closed: AtomicBool::new(false),
        });
        // Browsers try both.
        for listener in [Some(listener), TcpListener::bind((Ipv6Addr::LOCALHOST, port)).ok()].into_iter().flatten() {
            let (door, project) = (door.clone(), self.me.clone());
            std::thread::spawn(move || attend(&listener, &door, &project));
        }
        doors.push(door);
        if doors.len() > DOORS {
            doors.remove(0).close();
        }
        Ok(address)
    }
}

/// Browsers keep cookies by host, whatever the port is. So every project has hosts of its own, also if
/// another one's name differs only in what no host may have. All of it is one label, because the
/// servers of some frameworks (Rails) don't answer under a longer name. If it is too long, only the
/// project's name is cut, because its number tells the projects apart.
fn host(at: Option<&str>, project: &str) -> String {
    let at = at.map_or("now".into(), |at| parse_ref(at).map_or_else(|| at.to_string(), |id| id.to_string()));
    let whole = format!("{at:.40}-{}-{project}", &Hash::of(project.as_bytes()).to_string()[..8]).to_ascii_lowercase();
    // One dash at a time, because "xn--" at the beginning means something else to a browser.
    let label = whole.split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    format!("{}.localhost", label[..label.len().min(63)].trim_end_matches('-'))
}

/// What has to be there so that something can be tried.
pub const TO_TRY: &str = "a file Procfile at the top with a line such as \"web: node server.js\" starts it on the port in PORT. A page without a server is an index.html.";

/// Whether there is anything to try, as far as anybody knows. Pages ask it all the time, so it starts
/// nothing.
pub fn can_try(view: &View, at: Option<&str>) -> bool {
    tree_at(view, at).is_ok_and(|tree| !view.project.previews.broken.lock().contains_key(&tree) && way(view, tree).is_ok())
}

fn tree_at(view: &View, at: Option<&str>) -> Result<Hash> {
    let Some(at) = at else { return Ok(view.head()?.tree) };
    match parse_ref(at) {
        Some(Ref::Change(id)) => Ok(view.get_change(id)?.tree),
        Some(Ref::Submission(id)) => Ok(view.submission(id)?.tree),
        Some(Ref::Workspace(id)) => Ok(view.workspace(id)?.tree),
        _ if view.agent(at)?.is_some() => Ok(work::current(view, at)?.map_or(view.head()?.tree, |w| w.tree)),
        _ => Err(err!("not_found", "There is nobody called \"{}\".", short(at, 40)).status(404).next("It takes an agent, a submission such as S5, or a change such as C6.")),
    }
}

/// The state itself says how it is started, so an old one runs as it did then.
fn way(view: &View, tree: Hash) -> Result<Way> {
    if let Some(preview) = guess::preview(&|path| view.text(tree, path)) {
        return Ok(Way::Run(preview));
    }
    for dir in ["", "public/"] {
        if find(view, tree, &format!("{dir}index.html"))?.is_some() {
            return Ok(Way::Pages(dir));
        }
    }
    Err(err!("nothing_to_try", "There is nothing to try yet.").status(409).next(format!("For that, {TO_TRY}")))
}

// --- At the door ---

impl Door {
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        // Whoever waits there wakes up and sees it.
        _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        _ = TcpStream::connect((Ipv6Addr::LOCALHOST, self.port));
    }
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.doors.lock().iter().for_each(|door| door.close());
    }
}

/// Somebody at the door, with the beginning of what they have said.
struct Visitor {
    stream: TcpStream,
    said: Vec<u8>,
}

impl Visitor {
    /// Listens until the head of the first request is there. A browser says nothing to anybody else on
    /// the same connection, and opens a new one for a WebSocket, so nobody has to look at the next ones.
    fn hear(mut stream: TcpStream) -> Option<Visitor> {
        let (until, mut said, mut data) = (Instant::now() + PATIENCE, vec![], [0; 4 << 10]);
        loop {
            stream.set_read_timeout(Some(until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())?)).ok()?;
            let new = said.len().saturating_sub(3);
            let Ok(n @ 1..) = stream.read(&mut data) else { return None };
            said.extend_from_slice(&data[..n]);
            if said[new..].windows(4).any(|end| end == b"\r\n\r\n") {
                stream.set_read_timeout(None).ok()?;
                return Some(Visitor { stream, said });
            }
            if said.len() > HEAD {
                return None;
            }
        }
    }

    /// Whether they mean this address. Any website may open a WebSocket to it, and read what comes back,
    /// so there it also counts who asks.
    fn is_welcome(&self, address: &str) -> bool {
        let head = String::from_utf8_lossy(&self.said);
        let says = |name: &str| head.lines().skip(1).take_while(|line| !line.is_empty()).filter_map(|line| line.split_once(':')).find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim());
        let origin = address.trim_end_matches('/');
        says("host").is_some_and(|host| origin.strip_prefix("http://").is_some_and(|ours| ours.eq_ignore_ascii_case(host)))
            && (says("upgrade").is_none() || says("origin").is_none_or(|from| from.eq_ignore_ascii_case(origin)))
    }
}

fn attend(listener: &TcpListener, door: &Arc<Door>, project: &Weak<Project>) {
    for visitor in listener.incoming() {
        if door.closed.load(Ordering::Relaxed) {
            return;
        }
        let Ok(visitor) = visitor else {
            // Too many files are open, most likely.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let (door, project) = (door.clone(), project.clone());
        std::thread::spawn(move || {
            let Some(visitor) = Visitor::hear(visitor) else { return };
            if !visitor.is_welcome(&door.address) {
                _ = answer(visitor, |_| (403, "text/plain; charset=utf-8", b"This has another address. Open it from Knujia.".as_slice().into()));
                return;
            }
            door.busy.store(true, Ordering::Relaxed);
            let found = project.upgrade().map(|project| {
                project.read(|view| {
                    let tree = door.tree.map_or_else(|| tree_at(view, None), Ok)?;
                    Ok((tree, way(view, tree)?))
                })
            });
            _ = match found {
                Some(Ok((tree, Way::Pages(dir)))) => answer(visitor, |path| match project.upgrade().and_then(|project| find_page(&project, tree, dir, path)) {
                    Some((kind, page)) => (200, kind, page),
                    None => (404, "text/plain; charset=utf-8", b"There is no such page.".as_slice().into()),
                }),
                Some(Ok((tree, Way::Run(preview)))) => product(visitor, &preview, tree, &door, &project),
                Some(Err(error)) => not_now(visitor, &error),
                None => Ok(()),
            };
        });
    }
}

fn product(visitor: Visitor, preview: &Preview, tree: Hash, door: &Arc<Door>, project: &Weak<Project>) -> Result<()> {
    let entrance = {
        let Some(project) = project.upgrade() else { return Ok(()) };
        let products = project.previews.products(&project.name)?;
        let mut copied = door.copied.lock();
        if !std::mem::replace(&mut *copied, true) {
            copy(&project.previews.data(&project.name), &door.data);
        }
        drop(copied);
        *door.shown.lock() = Some(tree);
        // Only filling the slot needs the database. Starting may take minutes.
        let take = |slots: &Slots| project.read(|view| slots.take(view, tree, |tree| view.was_trunk(tree), &Stop::default()));
        products.open(tree, preview, Some(&door.data), &Stop::default(), take, |running| running.entrance.clone())
    };
    if let Some(project) = project.upgrade() {
        let mut broken = project.previews.broken.lock();
        // Somebody may have repaired it on their side, such as with a program that was missing.
        if entrance.is_ok() { broken.remove(&tree) } else { broken.insert(tree, Instant::now()) };
    }
    let product = match entrance.and_then(|entrance| entrance.connect()) {
        Ok(product) => product,
        Err(error) => return not_now(visitor, &error),
    };
    let (mut to, from) = (product.try_clone()?, visitor.stream.try_clone()?);
    to.write_all(&visitor.said)?;
    let door_in = door.clone();
    std::thread::spawn(move || pass_on(from, to, &door_in));
    pass_on(product, visitor.stream, door);
    Ok(())
}

/// Without a copy it begins empty, which is good enough for trying.
fn copy(from: &Path, to: &Path) {
    remove_all(to);
    if from.exists() {
        // A clone, where the disk can do that.
        let how: &[&str] = if cfg!(target_os = "macos") { &["-cR"] } else { &["-a", "--reflink=auto"] };
        _ = Command::new("cp").args(how).args([from, to]).stderr(Stdio::null()).status();
    }
}

/// The person gets a sentence, and an agent who looks at the source the reason.
fn not_now(visitor: Visitor, error: &Error) -> Result<()> {
    let why = format!("{} {}", error.message, error.data.get("output").and_then(Value::as_str).unwrap_or_default()).replace("--", "- -");
    let text = format!("<!doctype html><meta charset=utf-8><title>Not now</title><body style=\"font:17px system-ui;display:grid;place-items:center;height:90vh\"><p>This doesn't start right now.</p><!-- {why} -->");
    answer(visitor, |_| (503, "text/html; charset=utf-8", text.as_bytes().into()))
}

/// Hands everything on, until one side has nothing more to say.
fn pass_on(mut from: TcpStream, mut to: TcpStream, door: &Door) {
    let mut data = [0; 16 << 10];
    while let Ok(n @ 1..) = from.read(&mut data)
        && to.write_all(&data[..n]).is_ok()
    {
        door.busy.store(true, Ordering::Relaxed);
    }
    _ = to.shutdown(Shutdown::Write);
}

/// Answers one request without a program: `page` knows what is at a path.
fn answer(visitor: Visitor, page: impl Fn(&str) -> (u16, &'static str, Arc<[u8]>)) -> Result<()> {
    visitor.stream.set_nonblocking(true)?;
    let answer = service_fn(|request: Request<Incoming>| {
        let (status, kind, body) = page(&percent_decode_str(request.uri().path()).decode_utf8_lossy());
        async move {
            // If the connection ends while they still send, the answer is lost on the way.
            _ = timeout(PATIENCE, Limited::new(request.into_body(), 16 << 20).collect()).await;
            Response::builder().status(status).header(CONTENT_TYPE, kind).header(CACHE_CONTROL, "no-store").body(Full::new(Bytes::from_owner(body)))
        }
    });
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
        let (more, to) = tokio::net::TcpStream::from_std(visitor.stream)?.into_split();
        let visitor = TokioIo::new(join(AsyncReadExt::chain(&*visitor.said, more), to));
        // What goes wrong here is on the other side.
        _ = http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(PATIENCE).keep_alive(false).serve_connection(visitor, answer).await;
        Ok(())
    })
}

/// What is at a path in the snapshot, so nothing has to run for it.
fn find_page(project: &Project, tree: Hash, dir: &str, path: &str) -> Option<(&'static str, Arc<[u8]>)> {
    let path = format!("{dir}{}", path.trim_start_matches('/'));
    let index = format!("{}/index.html", path.trim_end_matches('/'));
    project.read(|view| {
        for name in [&path, index.trim_start_matches('/'), &format!("{path}.html")] {
            if !name.is_empty() && let Some(file) = find(view, tree, name)? {
                return Ok(Some((kind(name), view.blob(file.hash)?)));
            }
        }
        Ok(None)
    }).ok()?
}

pub fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn no_two_projects_have_the_same_host_whatever_they_are_called() {
        let long = "x".repeat(59);
        let names = ["bank", "a-b", "a.b", "a_b", "a--b", "b", "a-b-", "xn--a", "9", "0_", &format!("{long}1"), &format!("{long}2")];
        let (blanks, zeros, letters) = (format!("C1{}", " ".repeat(65)), format!("C{}1", "0".repeat(65)), "İ-".repeat(40));
        let agents = ["ann", "ann-a", "Xn", "xn--a", "C12", "a_very.long-name-that-has-forty-letters_", &blanks, &zeros, &letters, "", "-"];
        for at in std::iter::once(None).chain(agents.map(Some)) {
            let hosts: std::collections::HashSet<String> = names.iter().map(|name| host(at, name)).collect();
            assert_eq!(hosts.len(), names.len(), "{hosts:?}");
            for name in names {
                assert!(host(at, name).contains(&Hash::of(name.as_bytes()).to_string()[..8]), "{at:?} {name}");
            }
            for host in hosts {
                let label = host.strip_suffix(".localhost").unwrap();
                assert!((1..=63).contains(&label.len()) && !label.starts_with("xn--") && label.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'), "{host}");
                assert!(!label.starts_with('-') && !label.ends_with('-'), "{host}");
            }
        }
    }

    #[test]
    fn a_state_has_one_host_however_it_is_written() {
        for at in ["c1", " C1 ", "C01", &format!("C1{}", " ".repeat(65))] {
            assert_eq!(host(Some(at), "bank"), host(Some("C1"), "bank"), "{at:?}");
        }
        assert!(host(Some("C1"), "bank").starts_with("c1-"));
    }

    #[test]
    fn the_first_visitors_leave_each_other_what_they_have_begun() {
        for round in 0..20 {
            let home = tempfile::tempdir().unwrap();
            let (previews, together) = (Previews::new(home.path().into()), Barrier::new(4));
            std::thread::scope(|threads| {
                for visitor in 0..4 {
                    let (previews, together) = (&previews, &together);
                    threads.spawn(move || {
                        together.wait();
                        previews.products("p").unwrap();
                        std::fs::create_dir(home_of(previews).join(format!("data-{visitor}"))).unwrap();
                    });
                }
            });
            assert_eq!(std::fs::read_dir(home_of(&previews)).unwrap().count(), 4, "round {round}");
        }
    }

    fn home_of(previews: &Previews) -> PathBuf {
        previews.home.join("hub/previews/p")
    }
}
