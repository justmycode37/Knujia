use crate::connection::Entrance;
use crate::group::Line;
use crate::output::{plain, telling};
use crate::{Slot, Slots, Stop, run};
use knujia_core::policy::Check;
use knujia_core::{Hash, Result, err, fail};
use parking_lot::Mutex;
use std::hash::{BuildHasher, RandomState};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How the project's product is started: a server that listens on the port in `PORT`, or says where.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub run: String,
    /// Runs before it, such as installing packages, but only when that is needed.
    pub prepare: Option<String>,
}

/// The product, running on this computer. It ends when this is dropped.
pub struct Running {
    pub entrance: Entrance,
    // Before the slot, so that the slot is only given back when nothing runs in it any more.
    line: Line,
    _slot: Slot,
    _right: UdpSocket,
}

/// How long a product may take until it answers.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long anybody on this computer may take to answer.
const SOON: Duration = Duration::from_millis(200);
/// How long a connection may wait for the product to take it. Then another one is made, because
/// somebody else may have taken this one who had the port before.
const KEPT: Duration = Duration::from_secs(5);
/// So many of the addresses that it prints are tried.
const PLACES: usize = 20;

/// Starts the product in a slot and waits until it answers.
pub fn start(slot: Slot, preview: &Preview, stop: &Stop) -> Result<Running> {
    prepare(&slot, preview, stop)?;
    let (port, right) = free_port()?;
    let mut line = Line::start(&slot, &preview.run, &[("PORT", &port.to_string())])?;
    let started = Instant::now();
    let members = line.group.members();
    // Whoever has answered at one of its addresses. That may be somebody else.
    let mut answered: Vec<(Entrance, TcpStream, Instant)> = vec![];
    let entrance = loop {
        // Also a product may close its first connections, before it is known whose they were. Somebody
        // else who closes all of them isn't asked at every turn.
        answered.retain(|(_, stream, since)| since.elapsed() < if closed(stream) { SOON } else { KEPT });
        // Many have a port of their own, and all of those print an address to click on.
        for at in [port].into_iter().chain(addresses(&line.first_words())).take(PLACES).flat_map(here) {
            if !answered.iter().any(|(entrance, ..)| entrance.at == at) {
                answered.extend(TcpStream::connect_timeout(&at, SOON).ok().map(|stream| (Entrance::new(at, members.clone()), stream, Instant::now())));
            }
        }
        if let Some((entrance, ..)) = answered.iter().find(|(entrance, stream, _)| entrance.has_taken(stream)) {
            break entrance.clone();
        }
        let problem = match line.group.ended()? {
            Some(_) => "The product ended before it answered.".to_string(),
            None if started.elapsed() > PATIENCE => format!("The product didn't answer on port {port} within {} s, and printed no other address where it does.", PATIENCE.as_secs()),
            None if stop.stopped() => fail!("stopped", "Nobody needs it any more."),
            None => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        return Err(failed(problem, telling(&line.finish(), &slot.files())));
    };
    Ok(Running { entrance, line, _slot: slot, _right: right })
}

/// The ports of this computer in what a server prints, such as "Local: http://localhost:5173/".
fn addresses(output: &str) -> Vec<u16> {
    let text: Vec<_> = output.lines().map(plain).collect();
    let port = |rest: &str| {
        let (host, port) = rest.split(|c: char| c == '/' || c.is_whitespace()).next()?.rsplit_once(':')?;
        ["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "[::]"].contains(&host).then(|| port.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok())?
    };
    text.iter().flat_map(|line| line.split("http://").skip(1)).filter_map(port).collect()
}

/// Some programs take only one of the two addresses.
fn here(port: u16) -> [SocketAddr; 2] {
    [(Ipv4Addr::LOCALHOST, port).into(), (Ipv6Addr::LOCALHOST, port).into()]
}

/// Whether the other side has ended it.
fn closed(stream: &TcpStream) -> bool {
    match stream.set_nonblocking(true).and_then(|()| stream.peek(&mut [0])) {
        Ok(length) => length == 0,
        Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
    }
}

fn answers(port: u16) -> bool {
    here(port).iter().any(|at| TcpStream::connect_timeout(at, SOON).is_ok())
}

/// A port and the right to it: whoever has its number for UDP, too, has it alone among all hubs on
/// this computer. It is not one that the system would give to somebody who asks for any. Never
/// listen on it to see whether it is free: for a moment, every program that another thread starts
/// just then has the port as well, so the product finds it taken, and something else answers.
fn free_port() -> Result<(u16, UdpSocket)> {
    let random = RandomState::new().hash_one(());
    let mut ports = (0..1000).map(|i| 20_000 + ((random >> 32) + i) as u16 % 12_000);
    let ours = |port| {
        let right = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
        (!answers(port)).then_some((port, right))
    };
    ports.find_map(ours).ok_or_else(|| err!("no_port", "No port is free on this computer."))
}

fn failed(problem: String, output: String) -> knujia_core::Error {
    err!("product_failed", "{problem}").with("output", output).next("It is started with the line \"web:\" in the file Procfile, or else with the script \"dev\" or \"start\" in package.json, and has to listen on the port in the variable PORT, or print its address.")
}

/// Runs `prepare` when it is needed: the first time in a slot, and when a file at the top of the
/// project has changed, because that is where the lists of dependencies are.
fn prepare(slot: &Slot, preview: &Preview, stop: &Stop) -> Result<()> {
    let Some(line) = &preview.prepare else { return Ok(()) };
    let mark = slot.dir().join("state/prepared");
    // A slot may be the copy of another one, and what was installed there may know where it was.
    let now = format!("{line}\n{}\n{}", slot.dir().display(), slot.top);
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
        matches!(self.line.group.ended(), Ok(None))
    }
}

/// The states of the product that people look at right now, as many at once as there are slots.
/// Each has its own files, and its own data: nothing runs twice on the same.
pub struct Products {
    slots: Slots,
    /// The one looked at last is at the end.
    open: Mutex<Vec<Open>>,
    starting: Mutex<()>,
}

struct Open {
    tree: Hash,
    data: Option<PathBuf>,
    seen: Instant,
    running: Running,
}

impl Products {
    pub fn new(slots: Slots) -> Products {
        Products { slots, open: Mutex::default(), starting: Mutex::default() }
    }

    /// Calls `with` with the running product. If it isn't there it is started in the slot that `take`
    /// gets, and takes the place of the one that nobody has looked at for the longest time, and of
    /// another state on the same data. Call it again as long as somebody looks, or
    /// [`Products::close_idle`] ends it.
    pub fn open<T>(&self, tree: Hash, preview: &Preview, data: Option<&Path>, stop: &Stop, take: impl FnOnce(&Slots) -> Result<Slot>, with: impl Fn(&Running) -> T) -> Result<T> {
        let there = || {
            let mut open = self.open.lock();
            open.retain_mut(|product| product.running.alive());
            let at = open.iter().position(|product| product.tree == tree && product.data.as_deref() == data)?;
            let mut product = open.remove(at);
            product.seen = Instant::now();
            let out = with(&product.running);
            open.push(product);
            Some(out)
        };
        if let Some(out) = there() {
            return Ok(out);
        }
        // One after the other. Installing packages may take minutes, and whoever looks at something
        // that runs already doesn't wait for that.
        let _starting = self.starting.lock();
        if let Some(out) = there() {
            return Ok(out);
        }
        {
            let mut open = self.open.lock();
            open.retain(|product| data.is_none() || product.data.as_deref() != data);
            if open.len() >= self.slots.count() {
                open.remove(0);
            }
        }
        let mut slot = take(&self.slots)?;
        if let Some(data) = data {
            std::fs::create_dir_all(data)?;
            slot.data = Some(data.into());
        }
        let running = start(slot, preview, stop)?;
        let out = with(&running);
        self.open.lock().push(Open { tree, data: data.map(Path::to_path_buf), seen: Instant::now(), running });
        Ok(out)
    }

    /// Somebody still looks at this one, if it runs.
    pub fn touch(&self, tree: Hash, data: &Path) {
        self.open.lock().iter_mut().filter(|product| product.tree == tree && product.data.as_deref() == Some(data)).for_each(|product| product.seen = Instant::now());
    }

    /// Ends what nobody has looked at for this long.
    pub fn close_idle(&self, after: Duration) {
        self.open.lock().retain(|product| product.seen.elapsed() < after);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    #[test]
    fn addresses_are_found_in_what_servers_print() {
        let said = "  VITE v8  ready\n  Local:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m\n  Network: http://192.168.1.2:5173/\nServing on http://[::]:8000 or https://x.org:1, http://127.0.0.1:81. http://localhost:99999 http://localhost";
        assert_eq!(addresses(said), [5173, 8000, 81]);
    }

    #[test]
    fn a_free_port_is_free_also_while_other_programs_are_being_started() {
        let done = AtomicBool::new(false);
        let taken = std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| while !done.load(Relaxed) {
                    _ = std::process::Command::new("true").status();
                });
            }
            let taken = (0..300).filter(|_| {
                let (port, _right) = free_port().unwrap();
                TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err()
            });
            let taken = taken.count();
            done.store(true, Relaxed);
            taken
        });
        assert_eq!(taken, 0);
    }
}
