//! HTTP to one hub, as little of it as is needed. Whatever breaks on the way is tried again: every
//! call has an id, and the hub answers a call that it has seen before with its first answer.

use crate::line::{Address, Line};
use crate::local;
use knujia_core::{Error, Hash, Result, VERSION, err, plug};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How long a hub may be away before we give up. It takes a second or two to start again.
const AWAY: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 15_000 });
/// The same for one that we can't start.
const FAR: Duration = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 5000 });
/// The same for one that isn't there yet, while something in front of it answers.
const BEGINS: Duration = Duration::from_millis(if cfg!(test) { 2000 } else { 45_000 });
/// How long a line to a hub elsewhere is good for when nobody uses it. After that, something on the way may have
/// forgotten it without a word, such as when this computer was asleep.
const FRESH: Duration = Duration::from_secs(20);
/// How long a hub elsewhere is where it was, if nobody has asked it anything. Later, somebody else may be there.
const STAYS: Duration = Duration::from_secs(300);
/// How often it may end while it has our call. More than that, and our call may be the reason.
const ENDS: u32 = 20;
/// How long the hub may think about something, on top of what the call wants to wait.
const THINK: Duration = Duration::from_secs(180);
/// The header of a call that nobody has asked for. The hub neither wakes up nor stays awake for it.
pub const QUIET: &str = "knujia-quiet: 1\r\n";
/// The header of a call that was made while the hub was away. Nobody waits for its answer.
pub const LATE: &str = "x-knujia-late: 1\r\n";
/// The hub sleeps, and this is no reason to wake it up. No socket says this.
const ASLEEP: ErrorKind = ErrorKind::ResourceBusy;
/// Where the hub stands, no more is free for now. This passes by itself, and nobody can do anything about it.
const USED_UP: ErrorKind = ErrorKind::QuotaExceeded;
/// The first pause before we ask again.
const SHORT: Duration = Duration::from_millis(5);
/// Longer lines than this are no HTTP.
const LINE: u64 = 64 << 10;

pub struct Connection {
    hub: String,
    address: Address,
    /// Where a hub elsewhere is at the moment, and when it last answered there. It may move when it begins again.
    now_at: Mutex<Option<(Address, SystemTime)>>,
    token: String,
    /// It opens everything, and not only what one agent may do.
    is_persons: bool,
    /// Open lines that nobody is using: where they lead, and since when.
    idle: Mutex<Vec<(Address, SystemTime, BufReader<Line>)>>,
    /// The hub has said its version, and if it was older than we are, it has been started again.
    is_checked: AtomicBool,
    /// What the hub said last.
    version: Mutex<String>,
    /// Which project it is used for, if anybody knows that yet: see [`crate::desk::first`]. The hub refuses whoever means
    /// another one that had the same name.
    pub(crate) project: Mutex<Option<Hash>>,
}

/// Its status, its body, and the version of the hub that it is from.
type Answer = (u16, Vec<u8>, Option<String>);

/// How long to wait for somebody who wants an answer at once: an agent's program stands still
/// meanwhile. Tests have more time, because there a busy computer must not look like silence.
pub fn at_once() -> Duration {
    let set = std::env::var("KNUJIA_PATIENCE_MS").ok().and_then(|ms| ms.parse().ok());
    Duration::from_millis(set.unwrap_or(2000))
}

impl Connection {
    /// With the token of an agent.
    pub fn new(hub: &str, token: &str) -> Result<Connection> {
        if token.contains(['\r', '\n']) {
            return Err(err!("bad_address", "This is no token."));
        }
        Ok(Connection {
            hub: hub.into(), address: Address::of(hub)?, now_at: Mutex::default(), token: token.into(), is_persons: false, idle: Mutex::default(),
            is_checked: AtomicBool::new(false), version: Mutex::default(), project: Mutex::default(),
        })
    }

    /// With the token of the person.
    pub fn of_person(hub: &str, token: &str) -> Result<Connection> {
        Ok(Connection { is_persons: true, ..Connection::new(hub, token)? })
    }

    pub fn hub(&self) -> &str {
        &self.hub
    }

    /// Asks until there is an answer. `wait` is how long the call itself may take to answer.
    pub fn post(&self, path: &str, headers: &str, body: &[u8], wait: Duration) -> Result<Vec<u8>> {
        let is_local = local::is_local(&self.hub);
        let away = if is_local { AWAY } else { FAR };
        let mut until = Instant::now() + away;
        let mut nap = SHORT;
        let mut ends = 0;
        let mut begins = false;
        loop {
            let error = match self.send(path, headers, body, wait + THINK) {
                Ok((status, answer, version)) => {
                    let is_old = !self.is_checked.swap(true, Ordering::Relaxed) && version.as_ref().is_some_and(|version| local::is_older(version, VERSION));
                    if is_old && is_local {
                        local::ensure(&self.hub)?;
                        // What was done, and has no id that says so, would be done twice.
                        if status >= 300 || headers.contains("x-knujia-call") {
                            continue;
                        }
                    }
                    return self.read(status, answer, version);
                }
                Err(e) => e,
            };
            // It was there, perhaps for as long as the call wanted to wait, so the next one gets time too.
            if matches!(error.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe) && ends < ENDS {
                (ends, until, nap) = (ends + 1, Instant::now() + away, SHORT);
            }
            if error.kind() == ErrorKind::NotConnected && !begins {
                (begins, until) = (true, Instant::now() + BEGINS);
            }
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::PermissionDenied | ASLEEP | USED_UP) || Instant::now() > until {
                return Err(self.down(&error));
            }
            if is_local {
                local::ensure(&self.hub)?;
            }
            std::thread::sleep(nap);
            nap = (nap * 2).min(Duration::from_secs(1));
        }
    }

    /// `None` asks once, for someone who can't wait.
    pub fn post_within(&self, wait: Option<Duration>, path: &str, headers: &str, body: &[u8]) -> Result<Vec<u8>> {
        if let Some(wait) = wait {
            return self.post(path, headers, body, wait);
        }
        let (status, answer, version) = self.send(path, headers, body, at_once()).map_err(|e| self.down(&e))?;
        self.read(status, answer, version)
    }

    /// Asks one time, and starts no hub, for somebody who goes on asking anyway.
    pub fn once(&self, path: &str, headers: &str, body: &[u8], patience: Duration) -> Result<Vec<u8>> {
        let (status, answer, version) = self.send(path, headers, body, patience).map_err(|e| self.down(&e))?;
        self.read(status, answer, version)
    }

    /// Asks for one field of an answer, or for all of it if that has no name.
    pub fn ask<T: DeserializeOwned>(&self, what: &str, body: Value, field: &str) -> Result<T> {
        self.ask_with(what, "", body, field)
    }

    pub fn ask_with<T: DeserializeOwned>(&self, what: &str, headers: &str, body: Value, field: &str) -> Result<T> {
        let mut answer: Value = serde_json::from_slice(&self.post(what, headers, &serde_json::to_vec(&body)?, Duration::ZERO)?)?;
        Ok(serde_json::from_value(if field.is_empty() { answer } else { answer.get_mut(field).map(Value::take).unwrap_or_default() })?)
    }

    fn down(&self, error: &io::Error) -> Error {
        if error.kind() == ASLEEP {
            return err!("asleep", "The hub at {} sleeps, because nothing happens there.", self.hub).status(503).next("Any command wakes it up.");
        }
        if error.kind() == USED_UP {
            // The same as `front/` says as long as it can.
            return err!("used_up", "The hub at {} has used what is free this month. It is back within 30 days.", self.hub).status(503).next("Go on in your directory. Everything is saved there, and lands when the hub is back.");
        }
        let next = if local::is_local(&self.hub) {
            "Try again. Your files are safe, and nothing is done twice."
        } else if !self.address.is_safe {
            "It is behind a tunnel: ask the person to open that again. What you edit meanwhile is safe, and gets there by itself."
        } else {
            "Ask the person whether this computer is online. What you edit meanwhile is safe, and gets there by itself."
        };
        // What a library says about this is for whoever wrote it.
        let why = match (error.kind(), error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>())) {
            (_, Some(rustls::Error::InvalidCertificate(_))) => "what answers there can't prove that it is the hub".into(),
            (_, Some(_)) => "no safe connection to it comes about".into(),
            (ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe, _) => "the connection broke off".into(),
            (ErrorKind::WouldBlock | ErrorKind::TimedOut, _) if error.raw_os_error().is_some() => "it took too long".into(),
            _ => error.to_string(),
        };
        err!("hub_down", "The hub at {} does not answer: {why}.", self.hub).status(503).next(next)
    }

    fn read(&self, status: u16, answer: Vec<u8>, version: Option<String>) -> Result<Vec<u8>> {
        // Anybody can have the port that a tunnel had, and whatever they say isn't an answer.
        if version.is_none() && !self.address.is_safe && !local::is_local(&self.hub) {
            return Err(err!("not_a_hub", "Something else than the hub answers at {}.", self.hub).status(502).next("Ask the person to end that program, and to open the tunnel to the hub again. Your files are safe."));
        }
        *self.version.lock().unwrap_or_else(PoisonError::into_inner) = version.unwrap_or_default();
        if status < 300 {
            return Ok(answer);
        }
        let error = Error::from_json(status, serde_json::from_slice(&answer).unwrap_or_default());
        // A keeper says it about the hub that it has asked, and what to do about that.
        if status == 401 && error.next.is_empty() {
            return Err(no_access(&self.hub));
        }
        let is_misunderstood = ["bad_input", "unknown_command", "not_found", "internal"].iter().any(|code| error.is(code));
        Err(if is_misunderstood { self.explain(error) } else { error })
    }

    /// A hub elsewhere may be older or newer, and nobody but the person can change that.
    pub fn explain(&self, error: Error) -> Error {
        let theirs = self.version.lock().unwrap_or_else(PoisonError::into_inner);
        if theirs.is_empty() || *theirs == VERSION || local::is_local(&self.hub) {
            return error;
        }
        error.next(format!("Its hub has Knujia {theirs}, and this computer has {VERSION}. Ask the person to install the same on both."))
    }

    fn send(&self, path: &str, headers: &str, body: &[u8], patience: Duration) -> io::Result<Answer> {
        if !self.address.is_safe {
            return self.send_to(&self.address, "POST", path, headers, body, patience);
        }
        // What stands in front of it lets people in. The rest goes the short way.
        let is_short = path.starts_with("p/");
        let to = match is_short.then(|| self.place(headers.contains(QUIET))).transpose()? {
            None => self.address.clone(),
            Some(Ok(at)) => at,
            // It says why it takes nothing. To send it all the same would cost a lot, and hide that.
            Some(Err(refusal)) => return Ok(refusal),
        };
        let answer = self.send_to(&to, "POST", path, headers, body, patience).and_then(is_from_hub);
        if is_short {
            let mut now_at = self.now_at.lock().unwrap_or_else(PoisonError::into_inner);
            *now_at = now_at.take().filter(|_| answer.is_ok()).map(|(at, _)| (at, SystemTime::now()));
        }
        answer
    }

    /// Where the hub is now, or the answer of what stands in front of it if nobody gets there. Its own address says so,
    /// and starts it if it sleeps, and only what that says gets the token.
    fn place(&self, is_quiet: bool) -> io::Result<std::result::Result<Address, Answer>> {
        let mut now_at = self.now_at.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, _)) = now_at.as_ref().filter(|(_, since)| since.elapsed().is_ok_and(|since| since < STAYS)) {
            return Ok(Ok(at.clone()));
        }
        #[derive(Deserialize)]
        struct About {
            at: Option<String>,
            #[serde(default)]
            asleep: bool,
        }
        let asked = self.send_to(&self.address, "GET", if is_quiet { "?quiet" } else { "" }, "", b"", BEGINS).and_then(is_from_hub)?;
        if asked.0 >= 300 {
            return Ok(Err(asked));
        }
        let about: About = serde_json::from_slice(&asked.1).map_err(|_| no_hub())?;
        if about.asleep {
            return Err(io::Error::new(ASLEEP, "it sleeps"));
        }
        let at = about.at.map_or(Ok(self.address.clone()), |at| Address::of(&at).ok().filter(|at| at.is_safe).ok_or_else(no_hub))?;
        Ok(Ok(now_at.insert((at, SystemTime::now())).0.clone()))
    }

    /// The end of a token from a hub elsewhere. It opens nothing, and only says that we may wake that hub up.
    fn wakes(&self) -> String {
        self.token.splitn(3, '_').nth(2).map_or_else(String::new, |pass| format!("knujia-wakes: {pass}\r\n"))
    }

    fn send_to(&self, to: &Address, method: &str, path: &str, headers: &str, body: &[u8], patience: Duration) -> io::Result<Answer> {
        // Whoever asks where the hub is needn't say who they are.
        let token = if method == "GET" { self.wakes() } else { format!("authorization: Bearer {}\r\n", self.token) };
        let project = self.project.lock().unwrap_or_else(PoisonError::into_inner).map_or_else(String::new, |first| format!("x-knujia-project: {first}\r\n"));
        let slash = if path.is_empty() || path.starts_with('?') { "" } else { "/" };
        let head = format!("{method} /api{slash}{path} HTTP/1.1\r\nhost: {}\r\n{token}{project}content-type: application/octet-stream\r\n{headers}content-length: {}\r\n\r\n", to.host(), body.len());
        let idle = {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            idle.retain(|(at, since, _)| !at.is_safe || since.elapsed().is_ok_and(|since| since < FRESH));
            idle.iter().rposition(|(at, ..)| at == to).map(|i| idle.swap_remove(i).2)
        };
        // One that was idle may be closed on the other side. Then a new one is worth a try at once.
        if let Some(line) = idle
            && let Ok(answer) = self.exchange(to, line, &head, body, patience)
        {
            return Ok(answer);
        }
        let line = Line::open(to, Duration::from_secs(5).min(patience))?;
        self.make_sure(line.socket())?;
        self.exchange(to, BufReader::with_capacity(64 << 10, line), &head, body, patience)
    }

    /// Before a token goes to a hub on this computer, it has to be the hub.
    fn make_sure(&self, stream: &TcpStream) -> io::Result<()> {
        if !local::is_local(&self.hub) {
            return Ok(());
        }
        // An agent in the sandbox of its program sends only its own token there.
        match local::is_with_hub(stream)? || !self.is_persons {
            true => Ok(()),
            false => Err(io::Error::new(ErrorKind::PermissionDenied, "from inside this sandbox nobody can tell whether it is the hub. Use Knujia's tools instead of the command line, they run outside of it")),
        }
    }

    fn exchange(&self, to: &Address, mut stream: BufReader<Line>, head: &str, body: &[u8], patience: Duration) -> io::Result<Answer> {
        stream.get_ref().socket().set_read_timeout(Some(patience))?;
        stream.get_ref().socket().set_write_timeout(Some(patience))?;
        let out = stream.get_mut();
        // The hub may refuse a body before it has all of it. Then its answer says why.
        let sent = out.write_all(head.as_bytes()).and_then(|()| out.write_all(body)).and_then(|()| out.flush());
        plug::moment();
        let (status, answer, stays_open, version) = match receive(&mut stream, patience) {
            Err(e) => return Err(sent.err().unwrap_or(e)),
            Ok(answer) => answer,
        };
        plug::moment();
        if sent.is_ok() && stays_open {
            self.idle.lock().unwrap_or_else(PoisonError::into_inner).push((to.clone(), SystemTime::now(), stream));
        }
        Ok((status, answer, version))
    }
}

/// The hub hasn't answered, for whatever reason, or it waits for what it has lost. For an agent they are all the
/// same: it goes on.
pub fn is_away(error: &Error) -> bool {
    ["hub_down", "asleep", "used_up", "broken", "too_often", "behind"].iter().any(|code| error.is(code))
}

/// Whether a hub answers, asked once, or at least something that can wake it up.
pub fn is_there(hub: &str) -> bool {
    match Connection::new(hub, "") {
        Ok(link) if link.address.is_safe => link.place(true).map_or_else(|e| e.kind() == ASLEEP, |_| true),
        _ => local::is_there(hub),
    }
}

fn no_hub() -> io::Error {
    io::Error::new(ErrorKind::NotConnected, "something else answers there")
}

/// What stands in front of a hub elsewhere answers itself as long as the hub isn't there.
fn is_from_hub(answer: Answer) -> io::Result<Answer> {
    match answer {
        (.., Some(_)) => Ok(answer),
        // To go on asking would only make it longer.
        (429, ..) => Err(io::Error::new(ErrorKind::WouldBlock, "too much was asked from this network, and that is over within ten minutes")),
        _ => Err(no_hub()),
    }
}

/// Nobody here has a token that the hub knows. One on this computer lets its person in when it starts.
pub(crate) fn no_access(hub: &str) -> Error {
    let error = err!("no_access", "You have no access to {hub}.").status(401);
    let error = if local::is_local(hub) { error.next("knujia stop. The next command starts it again, and it lets you in.") } else { error };
    error.next("The person can type knujia login where they have access. It says what to type here.")
}

/// No true answer is larger. The first one for a new directory names every file there is, which is 140 bytes each,
/// and has contents with it.
const ANSWER: u64 = 256 << 20;

/// Whoever sends less than this in a second would be quicker on another day.
const SLOW: f64 = 32_000.0;

/// Reads until a moment that only contents put off. A read has a limit of its own, but whoever has taken a hub over
/// can send a little just before it, again and again.
struct Patient<R> {
    from: R,
    until: Instant,
}

impl<R: BufRead> BufRead for Patient<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if Instant::now() > self.until {
            return Err(io::Error::new(ErrorKind::TimedOut, "it took too long"));
        }
        self.from.fill_buf()
    }

    fn consume(&mut self, size: usize) {
        self.from.consume(size);
    }
}

impl<R: BufRead> Read for Patient<R> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let size = self.fill_buf()?.read(to)?;
        self.consume(size);
        Ok(size)
    }
}

/// Reads an answer: its status, its body, and whether the connection can be used again.
fn receive(from: impl BufRead, patience: Duration) -> io::Result<(u16, Vec<u8>, bool, Option<String>)> {
    let stream = &mut Patient { from, until: Instant::now() + patience };
    let bad = || io::Error::new(ErrorKind::InvalidData, "that is no hub");
    let status = line(stream)?.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let (mut length, mut chunked, mut stays_open, mut version) = (None, false, true, None);
    loop {
        let line = line(stream)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.parse::<u64>().map_err(|_| bad())?),
            "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
            "connection" => stays_open = !value.eq_ignore_ascii_case("close"),
            "x-knujia-version" => version = Some(value.into()),
            // Then nothing of ours can answer there any more, and Vercel does.
            "x-vercel-error" if value == "DEPLOYMENT_PAUSED" => return Err(io::Error::new(USED_UP, "it is paused")),
            _ => {}
        }
    }
    let mut body = vec![];
    let mut take = |stream: &mut Patient<_>, mut size: u64| {
        // Whoever has taken a hub over may never come to an end.
        if size > ANSWER - body.len() as u64 {
            return Err(bad());
        }
        while size > 0 {
            let read = stream.by_ref().take(size.min(64 << 10)).read_to_end(&mut body)?;
            if read == 0 {
                return Err(io::Error::from(ErrorKind::UnexpectedEof));
            }
            size -= read as u64;
            stream.until += Duration::from_secs_f64(read as f64 / SLOW);
        }
        Ok(())
    };
    if chunked {
        // Our hub doesn't do this, but what stands between us and it may.
        loop {
            let size = line(stream)?;
            let size = u64::from_str_radix(size.split(';').next().unwrap_or_default().trim(), 16).map_err(|_| bad())?;
            if size == 0 {
                while !line(stream)?.is_empty() {}
                break;
            }
            take(stream, size)?;
            line(stream)?;
        }
    } else {
        take(stream, length.ok_or_else(bad)?)?;
    }
    Ok((status, body, stays_open, version))
}

fn line(stream: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    stream.take(LINE).read_line(&mut line)?;
    match line.strip_suffix('\n') {
        Some(line) => Ok(line.trim_end_matches('\r').into()),
        // Also if nothing came at all: the hub has closed the connection.
        None => Err(ErrorKind::UnexpectedEof.into()),
    }
}

/// A new id for a call.
pub fn new_id() -> String {
    let mut bytes = [0; 12];
    getrandom::fill(&mut bytes).expect("the system has random numbers");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn is_id(text: &str) -> bool {
    text.len() == 24 && text.bytes().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn got(text: &str) -> io::Result<(u16, Vec<u8>, bool)> {
        receive(text.as_bytes(), THINK).map(|(s, b, o, _)| (s, b, o))
    }

    #[test]
    fn answers_are_read_in_both_forms() {
        assert_eq!(got("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi").unwrap(), (200, b"hi".into(), true));
        assert_eq!(got("HTTP/1.1 409 Conflict\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n2\r\nhi\r\n4;x=y\r\n you\r\n0\r\n\r\n").unwrap(), (409, b"hi you".into(), false));
    }

    #[test]
    fn what_is_cut_off_or_no_answer_is_an_error() {
        let whole = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi";
        for end in 0..whole.len() {
            assert!(got(&whole[..end]).is_err(), "{end}");
        }
        let long = format!("HTTP/1.1 200 OK\r\nx: {}\r\n\r\n", "y".repeat(100_000));
        for text in ["SSH-2.0-OpenSSH\r\n", "HTTP/1.1 200 OK\r\n\r\n", "HTTP/1.1 200 OK\r\ncontent-length: -1\r\n\r\n", "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nxyz\r\n", &long] {
            assert!(got(text).is_err(), "{}", &text[..40.min(text.len())]);
        }
        // One without an end is given up before any of it is read, all at once or piece by piece.
        let most = format!("{ANSWER:x}\r\n");
        for end in ["content-length: 99999999999\r\n\r\n".into(), format!("transfer-encoding: chunked\r\n\r\n1\r\nx\r\n{most}x")] {
            assert_eq!(got(&format!("HTTP/1.1 200 OK\r\n{end}")).unwrap_err().kind(), ErrorKind::InvalidData);
        }
    }

    #[test]
    fn an_answer_without_an_end_is_given_up() {
        for (begin, more) in [("", "a: b\r\n"), ("transfer-encoding: chunked\r\n\r\n0\r\n", "a: b\r\n"), ("transfer-encoding: chunked\r\n\r\n", "1\r\nx\r\n")] {
            let text = format!("HTTP/1.1 200 OK\r\n{begin}{}", more.repeat(200_000));
            // However much still comes, its time is over.
            assert_eq!(receive(text.as_bytes(), Duration::ZERO).unwrap_err().kind(), ErrorKind::TimedOut, "{begin}");
            let all_read = receive(text.as_bytes(), THINK).unwrap_err();
            assert_eq!(all_read.kind(), ErrorKind::UnexpectedEof, "{begin}");
        }
    }

    #[test]
    fn nothing_but_a_token_gets_into_a_request() {
        assert!(Connection::new("https://a", "t\r\nx: y").is_err_and(|e| e.is("bad_address")));
    }

    #[test]
    fn a_hub_that_ends_while_we_wait_is_asked_again() {
        let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // The end of a tunnel, or a real hub would be started.
        let link = Connection::new(&format!("http://localhost:{}", hub.local_addr().unwrap().port()), "t").unwrap();
        let ends = std::thread::spawn(move || {
            let heard = |stream: &TcpStream| BufReader::new(stream).lines().map_while(io::Result::ok).take_while(|line| !line.is_empty()).count();
            let (first, _) = hub.accept().unwrap();
            heard(&first);
            std::thread::sleep(AWAY * 5 / 4);
            drop(first);
            let (mut next, _) = hub.accept().unwrap();
            heard(&next);
            next.write_all(b"HTTP/1.1 200 OK\r\nx-knujia-version: 1\r\ncontent-length: 2\r\n\r\nhi").unwrap();
        });
        assert_eq!(link.post("p/x/start", "", b"", Duration::from_secs(50)).unwrap(), b"hi");
        ends.join().unwrap();
    }
}
