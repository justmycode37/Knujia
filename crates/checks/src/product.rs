use crate::group::Group;
use crate::output::telling;
use crate::run::run_in;
use crate::{Slot, Slots, Stop, run};
use knujia_core::objects::Source;
use knujia_core::policy::Check;
use knujia_core::{Hash, Result, err, fail};
use parking_lot::Mutex;
use std::hash::{BuildHasher, RandomState};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// How the project's product is started: a server that listens on the port in `PORT`.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub run: String,
    /// Runs before it, such as installing packages, but only when that is needed.
    pub prepare: Option<String>,
}

/// The product, running on this computer. It ends when this is dropped.
pub struct Running {
    pub port: u16,
    // Before the slot, so that the slot is only given back when nothing runs in it any more.
    group: Group,
    slot: Slot,
}

/// How long a product may take until it answers.
const PATIENCE: Duration = Duration::from_secs(60);

/// Starts the product in a slot and waits until it answers.
pub fn start(slot: Slot, preview: &Preview, stop: &Stop) -> Result<Running> {
    prepare(&slot, preview, stop)?;
    let port = free_port()?;
    let mut group = Group::spawn(&slot, &preview.run, true, &[("PORT", &port.to_string())])?;
    let started = Instant::now();
    let here: [SocketAddr; 2] = [(Ipv4Addr::LOCALHOST, port).into(), (Ipv6Addr::LOCALHOST, port).into()];
    while !here.iter().any(|at| TcpStream::connect_timeout(at, Duration::from_millis(200)).is_ok()) {
        let problem = match group.ended()? {
            Some(_) => "The product ended before it answered.".to_string(),
            None if started.elapsed() > PATIENCE => format!("The product didn't answer on port {port} within {} s.", PATIENCE.as_secs()),
            None if stop.stopped() => fail!("stopped", "Nobody needs it any more."),
            None => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        return Err(failed(problem, telling(&group.finish(), &slot.files())));
    }
    Ok(Running { port, group, slot })
}

/// Not one the system would give to somebody who asks for any: until the product has started, another
/// program could get the same, and answer in its place.
fn free_port() -> Result<u16> {
    let random = RandomState::new().hash_one(());
    let mut ports = (0..1000).map(|i| 20_000 + ((random >> 32) + i) as u16 % 12_000);
    ports.find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok()).ok_or_else(|| err!("no_port", "No port is free on this computer."))
}

fn failed(problem: String, output: String) -> knujia_core::Error {
    err!("product_failed", "{problem}").with("output", output).next("It is started with the line \"web:\" in the file Procfile, or else with the script \"dev\" or \"start\" in package.json, and has to listen on the port in the variable PORT.")
}

/// Runs `prepare` when it is needed: the first time in a slot, and when a file at the top of the
/// project has changed, because that is where the lists of dependencies are.
fn prepare(slot: &Slot, preview: &Preview, stop: &Stop) -> Result<()> {
    let Some(line) = &preview.prepare else { return Ok(()) };
    let mark = slot.dir().join("state/prepared");
    let now = format!("{line}\n{}", slot.top);
    if std::fs::read_to_string(&mark).is_ok_and(|before| before == now) {
        return Ok(());
    }
    let outcome = run(slot, &Check { timeout_s: 900, ..Check::new("prepare", line) }, stop);
    if !outcome.passed() {
        return Err(failed(format!("The product could not be prepared. {}", outcome.detail), outcome.output));
    }
    std::fs::write(mark, now)?;
    Ok(())
}

impl Running {
    /// Whether it still runs.
    pub fn alive(&mut self) -> bool {
        matches!(self.group.ended(), Ok(None))
    }

    /// What a person sees when they open it, as a PNG. Needs Chrome or one of its relatives.
    pub fn picture(&self) -> Option<Vec<u8>> {
        self.picture_with(BROWSERS.iter().find(|path| std::path::Path::new(path).exists())?)
    }

    /// The same with a certain browser, one that takes the options of Chrome.
    pub fn picture_with(&self, browser: &str) -> Option<Vec<u8>> {
        let file = self.slot.dir().join("tmp/picture.png");
        _ = std::fs::remove_file(&file);
        // It has a sandbox of its own, which can't be inside ours.
        let line = format!(
            "MAC_CHROMIUM_TMPDIR=\"$TMPDIR\" exec '{browser}' --headless --no-sandbox --disable-gpu --use-mock-keychain --no-first-run --hide-scrollbars --user-data-dir=\"$TMPDIR/browser\" \
            --window-size=1280,800 --force-device-scale-factor=2 --timeout=8000 --screenshot=\"$TMPDIR/picture.png\" http://localhost:{}/",
            self.port
        );
        run_in(&self.slot, &Check { timeout_s: 30, ..Check::new("picture", &line) }, &Stop::default(), false);
        std::fs::read(file).ok()
    }
}

/// The states of the product that people look at right now, as many at once as there are slots.
/// Each has its own files, and so its own data.
pub struct Products {
    slots: Slots,
    /// The one looked at last is at the end.
    open: Mutex<Vec<Open>>,
}

struct Open {
    tree: Hash,
    seen: Instant,
    running: Running,
}

impl Products {
    pub fn new(slots: Slots) -> Products {
        Products { slots, open: Mutex::default() }
    }

    /// Calls `with` with the running product, which is started if it isn't there. Takes the place
    /// of the one that nobody has looked at for the longest time. Call it again as long as somebody
    /// looks, or [`Products::close_idle`] ends it. One at a time: starting takes a moment.
    pub fn open<T>(&self, source: &dyn Source, tree: Hash, preview: &Preview, stop: &Stop, with: impl FnOnce(&Running) -> T) -> Result<T> {
        let mut open = self.open.lock();
        open.retain_mut(|product| product.running.alive());
        let product = match open.iter().position(|product| product.tree == tree) {
            Some(at) => open.remove(at),
            None => {
                if open.len() >= self.slots.count() {
                    open.remove(0);
                }
                let running = start(self.slots.take(source, tree, stop)?, preview, stop)?;
                Open { tree, seen: Instant::now(), running }
            }
        };
        let out = with(&product.running);
        open.push(Open { seen: Instant::now(), ..product });
        Ok(out)
    }

    /// Somebody still looks at this one, if it runs.
    pub fn touch(&self, tree: Hash) {
        if let Some(mut open) = self.open.try_lock() {
            open.iter_mut().filter(|product| product.tree == tree).for_each(|product| product.seen = Instant::now());
        }
    }

    /// Ends what nobody has looked at for this long.
    pub fn close_idle(&self, after: Duration) {
        // While one is being opened, the others can wait for the next time.
        if let Some(mut open) = self.open.try_lock() {
            open.retain(|product| product.seen.elapsed() < after);
        }
    }
}

const BROWSERS: [&str; 8] = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
];
