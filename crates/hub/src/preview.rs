//! The product itself, for whoever wants to try it: as it is now, as somebody has it, or as it was.
//!
//! Every state gets a door, which is a port of its own that stays. The product behind it runs only
//! as long as somebody looks, and starts again when somebody comes back. The address has another
//! host name than the site, because cookies don't care about ports: agents write the product, and
//! it must not get to see what signs the person in.

use crate::project::{Project, View};
use crate::work;
use knujia_checks::{Products, Slots, Stop};
use knujia_core::ids::{Ref, parse_ref};
use knujia_core::objects::{Source, find};
use knujia_core::policy::Preview;
use knujia_core::reply::short;
use knujia_core::{Hash, Result, err};
use parking_lot::Mutex;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

pub struct Previews {
    /// The home of the hub. Products run in `hub/previews/<project>`, and must not read the rest.
    home: PathBuf,
    products: OnceLock<Products>,
    /// The one asked for last is at the end.
    doors: Mutex<Vec<Arc<Door>>>,
}

struct Door {
    tree: Hash,
    way: Way,
    address: String,
    port: u16,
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
/// How long a product runs on when nobody looks any more.
const IDLE: Duration = Duration::from_secs(600);

impl Previews {
    pub fn new(home: PathBuf) -> Previews {
        Previews { home, products: OnceLock::new(), doors: Mutex::default() }
    }

    fn products(&self, project: &str) -> Result<&Products> {
        if let Some(products) = self.products.get() {
            return Ok(products);
        }
        let person = std::env::home_dir().ok_or_else(|| err!("no_home", "There is no home directory."))?;
        let slots = Slots::new(&self.home.join("hub/previews").join(project), AT_ONCE, &person, &[&self.home])?;
        Ok(self.products.get_or_init(|| Products::new(slots)))
    }

    /// Ends what nobody looks at any more.
    pub fn tick(&self) {
        let Some(products) = self.products.get() else { return };
        self.doors.lock().iter().filter(|door| door.busy.swap(false, Ordering::Relaxed)).for_each(|door| products.touch(door.tree));
        products.close_idle(IDLE);
    }
}

impl Project {
    /// The address where a state of the product can be tried: of an agent, of S5 or C6, or now.
    pub fn preview(&self, at: Option<&str>) -> Result<String> {
        let (tree, way) = self.read(|view| {
            let tree = tree_at(view, at)?;
            Ok((tree, way(view, tree)?))
        })?;
        let mut doors = self.previews.doors.lock();
        if let Some(i) = doors.iter().position(|door| door.tree == tree && door.way == way) {
            let door = doors.remove(i);
            doors.push(door.clone());
            return Ok(door.address.clone());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let host: String = at.unwrap_or("now").to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(40).collect();
        let address = format!("http://{}.localhost:{port}/", host.trim_matches('-'));
        let door = Arc::new(Door { tree, way, address: address.clone(), port, busy: AtomicBool::new(true), closed: AtomicBool::new(false) });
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

/// Whether there is anything to try. Pages ask it all the time, so it starts nothing.
pub fn can_try(view: &View, at: Option<&str>) -> bool {
    tree_at(view, at).and_then(|tree| way(view, tree)).is_ok()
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

/// What the project says itself comes first, because that belongs to this state of it.
fn way(view: &View, tree: Hash) -> Result<Way> {
    let text = |path: &str| -> Result<Option<String>> {
        let file = find(view, tree, path)?;
        file.map(|file| Ok(String::from_utf8_lossy(&view.blob(file.hash)?).into_owned())).transpose()
    };
    if let Some(procfile) = text("Procfile")? {
        let line = |name: &str| procfile.lines().find_map(|line| Some(line.trim().strip_prefix(name)?.trim_start().strip_prefix(':')?.trim().to_string())).filter(|line| !line.is_empty());
        if let Some(run) = line("web") {
            return Ok(Way::Run(Preview { run, prepare: line("release") }));
        }
    }
    if let Some(preview) = &view.project.policy().preview {
        return Ok(Way::Run(preview.clone()));
    }
    let package: Value = text("package.json")?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    if package["scripts"]["start"].is_string() {
        let needs = ["dependencies", "devDependencies"].iter().any(|key| package[key].as_object().is_some_and(|needs| !needs.is_empty()));
        let install = if find(view, tree, "package-lock.json")?.is_some() { "npm ci" } else { "npm install" };
        return Ok(Way::Run(Preview { run: "npm start".into(), prepare: needs.then(|| install.into()) }));
    }
    for dir in ["", "public/"] {
        if find(view, tree, &format!("{dir}index.html"))?.is_some() {
            return Ok(Way::Pages(dir));
        }
    }
    Err(err!("nothing_to_try", "There is nothing to try yet.").status(409).next("It takes an index.html, or a file Procfile at the top with a line such as \"web: node server.js\" that starts it on the port in PORT."))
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
            door.busy.store(true, Ordering::Relaxed);
            _ = match &door.way {
                Way::Pages(dir) => page(visitor, dir, door.tree, &project),
                Way::Run(preview) => product(visitor, preview, &door, &project),
            };
        });
    }
}

fn product(mut visitor: TcpStream, preview: &Preview, door: &Arc<Door>, project: &Weak<Project>) -> Result<()> {
    let port = {
        let Some(project) = project.upgrade() else { return Ok(()) };
        project.previews.products(&project.name).and_then(|products| project.read(|view| products.open(view, door.tree, preview, &Stop::default(), |running| running.port)))
    };
    let product = port.and_then(|port| Ok(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).or_else(|_| TcpStream::connect((Ipv6Addr::LOCALHOST, port)))?));
    let product = match product {
        Ok(product) => product,
        Err(error) => {
            // The person gets the sentence, and an agent who looks at the source the reason.
            let why = format!("{} {}", error.message, error.data.get("output").and_then(Value::as_str).unwrap_or_default()).replace("--", "- -");
            let text = format!("<!doctype html><meta charset=utf-8><title>Not now</title><body style=\"font:17px system-ui;display:grid;place-items:center;height:90vh\"><p>This doesn't start right now.</p><!-- {why} -->");
            request(&mut visitor)?;
            return answer(&mut visitor, "503 Service Unavailable", "text/html; charset=utf-8", text.as_bytes(), true);
        }
    };
    let (to, from) = (product.try_clone()?, visitor.try_clone()?);
    let door_in = door.clone();
    std::thread::spawn(move || pass_on(from, to, &door_in));
    pass_on(product, visitor, door);
    Ok(())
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

/// What somebody asks for. Whoever is answered before they were heard gets no answer at all, but a
/// broken connection.
fn request(visitor: &mut TcpStream) -> Result<String> {
    visitor.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut request = vec![];
    let mut data = [0; 4096];
    while !request.ends_with(b"\r\n\r\n") && request.len() < 64 << 10 {
        match visitor.read(&mut data)? {
            0 => break,
            n => request.extend_from_slice(&data[..n]),
        }
    }
    Ok(String::from_utf8_lossy(&request).into_owned())
}

fn answer(to: &mut TcpStream, status: &str, kind: &str, body: &[u8], with_body: bool) -> Result<()> {
    write!(to, "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n", body.len())?;
    if with_body {
        to.write_all(body)?;
    }
    Ok(())
}

/// Pages come straight out of the snapshot, so nothing has to run for them.
fn page(mut visitor: TcpStream, dir: &str, tree: Hash, project: &Weak<Project>) -> Result<()> {
    let request = request(&mut visitor)?;
    let Some(project) = project.upgrade() else { return Ok(()) };
    let mut words = request.split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or("/"));
    let path = decoded(path.split(['?', '#']).next().unwrap_or_default());
    let path = format!("{dir}{}", path.trim_start_matches('/'));
    let found = project.read(|view| {
        let inside = path.trim_end_matches('/');
        let index = if inside.is_empty() { "index.html".to_string() } else { format!("{inside}/index.html") };
        for name in [&path, &index, &format!("{path}.html")] {
            if !name.is_empty() && let Some(file) = find(view, tree, name)? {
                return Ok(Some((kind(name), view.blob(file.hash)?)));
            }
        }
        Ok(None)
    })?;
    let with_body = method != "HEAD";
    match found {
        Some((kind, body)) => answer(&mut visitor, "200 OK", kind, &body, with_body),
        None => answer(&mut visitor, "404 Not Found", "text/plain; charset=utf-8", b"There is no such page.", with_body),
    }
}

/// "a%20b" is "a b".
fn decoded(path: &str) -> String {
    let mut out = vec![];
    let mut rest = path.as_bytes();
    while let [first, after @ ..] = rest {
        let hex = |c: Option<&u8>| char::from(*c?).to_digit(16);
        (rest, _) = match (first, hex(after.first()), hex(after.get(1))) {
            (b'%', Some(high), Some(low)) => (&after[2..], out.push((high * 16 + low) as u8)),
            _ => (after, out.push(*first)),
        };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn kind(path: &str) -> &'static str {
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
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
