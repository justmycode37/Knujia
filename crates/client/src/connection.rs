//! HTTP to one hub, as little of it as is needed. Whatever breaks on the way is tried again: every
//! call has an id, and the hub answers a call that it has seen before with its first answer.

use crate::local;
use knujia_core::{Error, Result, VERSION, err, plug};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a hub may be away before we give up. It takes a second or two to start again.
const AWAY: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 15_000 });
/// The same for one that we can't start.
const FAR: Duration = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 5000 });
/// How often it may end while it has our call. More than that, and our call may be the reason.
const ENDS: u32 = 20;
/// How long the hub may think about something, on top of what the call wants to wait.
const THINK: Duration = Duration::from_secs(180);
/// The first pause before we ask again.
const SHORT: Duration = Duration::from_millis(5);
/// Longer lines than this are no HTTP.
const LINE: u64 = 64 << 10;

pub struct Connection {
    hub: String,
    /// Host and port.
    address: String,
    token: String,
    /// It opens everything, and not only what one agent may do.
    is_persons: bool,
    /// Open connections that nobody is using.
    idle: Mutex<Vec<BufReader<TcpStream>>>,
    /// The hub has said its version, and if it was older than we are, it has been started again.
    is_checked: AtomicBool,
    /// What the hub said last.
    version: Mutex<String>,
}

/// How long to wait for somebody who wants an answer at once: an agent's program stands still
/// meanwhile. Tests have more time, because there a busy computer must not look like silence.
pub fn at_once() -> Duration {
    let set = std::env::var("KNUJIA_PATIENCE_MS").ok().and_then(|ms| ms.parse().ok());
    Duration::from_millis(set.unwrap_or(2000))
}

impl Connection {
    /// With the token of an agent.
    pub fn new(hub: &str, token: &str) -> Result<Connection> {
        let address = hub.strip_prefix("http://").map(|rest| rest.trim_end_matches('/'));
        let Some(address) = address.filter(|address| !address.is_empty() && !token.contains(['\r', '\n']) && !address.contains(['/', ' ', '\r', '\n'])) else {
            return Err(err!("bad_address", "{hub} is no address of a hub.").next("It looks like http://10.0.0.5:7420. For a hub behind https, use a tunnel such as ssh -L 7420:localhost:7420."));
        };
        let has_port = address.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
        let address = if has_port { address.into() } else { format!("{address}:80") };
        Ok(Connection { hub: hub.into(), address, token: token.into(), is_persons: false, idle: Mutex::default(), is_checked: AtomicBool::new(false), version: Mutex::default() })
    }

    /// With the token of the person.
    pub fn of_person(hub: &str, token: &str) -> Result<Connection> {
        Ok(Connection { is_persons: true, ..Connection::new(hub, token)? })
    }

    /// Asks until there is an answer. `wait` is how long the call itself may take to answer.
    pub fn post(&self, path: &str, headers: &str, body: &[u8], wait: Duration) -> Result<Vec<u8>> {
        let is_local = local::is_local(&self.hub);
        let away = if is_local { AWAY } else { FAR };
        let mut until = Instant::now() + away;
        let mut nap = SHORT;
        let mut ends = 0;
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
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::PermissionDenied) || Instant::now() > until {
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

    /// Asks for one field of an answer.
    pub fn ask<T: DeserializeOwned>(&self, what: &str, body: Value, field: &str) -> Result<T> {
        let mut answer: Value = serde_json::from_slice(&self.post(what, "", &serde_json::to_vec(&body)?, Duration::ZERO)?)?;
        Ok(serde_json::from_value(answer.get_mut(field).map(Value::take).unwrap_or_default())?)
    }

    fn down(&self, error: &io::Error) -> Error {
        let next = if local::is_local(&self.hub) {
            "Try again. Your files are safe, and nothing is done twice."
        } else if self.address.starts_with("localhost:") {
            "It is behind a tunnel: ask the person to open that again. What you edit meanwhile is safe, and gets there by itself."
        } else {
            "Ask the person whether both computers are on and online. What you edit meanwhile is safe, and gets there by itself."
        };
        err!("hub_down", "The hub at {} does not answer: {error}.", self.hub).status(503).next(next)
    }

    fn read(&self, status: u16, answer: Vec<u8>, version: Option<String>) -> Result<Vec<u8>> {
        *self.version.lock().unwrap_or_else(PoisonError::into_inner) = version.unwrap_or_default();
        if status < 300 {
            return Ok(answer);
        }
        if status == 401 {
            return Err(no_access(&self.hub));
        }
        let error = Error::from_json(status, serde_json::from_slice(&answer).unwrap_or_default());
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

    fn send(&self, path: &str, headers: &str, body: &[u8], patience: Duration) -> io::Result<(u16, Vec<u8>, Option<String>)> {
        let head = format!(
            "POST /api/{path} HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {}\r\ncontent-type: application/octet-stream\r\n{headers}content-length: {}\r\n\r\n",
            self.address, self.token, body.len()
        );
        // A connection that was idle may be closed on the other side. Then a new one is worth a try
        // at once.
        let idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
        if let Some(stream) = idle
            && let Ok(answer) = self.exchange(stream, &head, body, patience)
        {
            return Ok(answer);
        }
        let mut last = io::Error::new(ErrorKind::NotFound, "there is no such address");
        for address in self.address.to_socket_addrs()? {
            match TcpStream::connect_timeout(&address, Duration::from_secs(5).min(patience)) {
                Ok(stream) => {
                    stream.set_nodelay(true)?;
                    self.make_sure(&stream)?;
                    return self.exchange(BufReader::with_capacity(64 << 10, stream), &head, body, patience);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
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

    fn exchange(&self, mut stream: BufReader<TcpStream>, head: &str, body: &[u8], patience: Duration) -> io::Result<(u16, Vec<u8>, Option<String>)> {
        stream.get_ref().set_read_timeout(Some(patience))?;
        stream.get_ref().set_write_timeout(Some(patience))?;
        let out = stream.get_mut();
        // The hub may refuse a body before it has all of it. Then its answer says why.
        let sent = out.write_all(head.as_bytes()).and_then(|()| out.write_all(body));
        plug::moment();
        let (status, answer, stays_open, version) = match receive(&mut stream) {
            Err(e) => return Err(sent.err().unwrap_or(e)),
            Ok(answer) => answer,
        };
        plug::moment();
        if sent.is_ok() && stays_open {
            self.idle.lock().unwrap_or_else(PoisonError::into_inner).push(stream);
        }
        Ok((status, answer, version))
    }
}

/// Nobody here has a token that the hub knows. One on this computer lets its person in when it starts.
pub(crate) fn no_access(hub: &str) -> Error {
    let error = err!("no_access", "You have no access to {hub}.").status(401);
    let error = if local::is_local(hub) { error.next("knujia stop. The next command starts it again, and it lets you in.") } else { error };
    error.next("The person can type knujia login where they have access. It says what to type here.")
}

/// Reads an answer: its status, its body, and whether the connection can be used again.
fn receive(stream: &mut impl BufRead) -> io::Result<(u16, Vec<u8>, bool, Option<String>)> {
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
            _ => {}
        }
    }
    let mut body = vec![];
    let mut take = |stream: &mut dyn BufRead, size: u64| match stream.take(size).read_to_end(&mut body)? as u64 {
        read if read < size => Err(io::Error::from(ErrorKind::UnexpectedEof)),
        _ => Ok(()),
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
        receive(&mut text.as_bytes()).map(|(s, b, o, _)| (s, b, o))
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
    }

    #[test]
    fn a_hub_that_ends_while_we_wait_is_asked_again() {
        let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // The name of another computer, or a real hub would be started.
        let link = Connection { hub: "http://10.0.0.5:7420".into(), address: hub.local_addr().unwrap().to_string(), ..Connection::new("http://10.0.0.5:7420", "t").unwrap() };
        let ends = std::thread::spawn(move || {
            let heard = |stream: &TcpStream| BufReader::new(stream).lines().map_while(io::Result::ok).take_while(|line| !line.is_empty()).count();
            let (first, _) = hub.accept().unwrap();
            heard(&first);
            std::thread::sleep(AWAY * 5 / 4);
            drop(first);
            let (mut next, _) = hub.accept().unwrap();
            heard(&next);
            next.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi").unwrap();
        });
        assert_eq!(link.post("p/x/start", "", b"", Duration::from_secs(50)).unwrap(), b"hi");
        ends.join().unwrap();
    }

    #[test]
    fn an_address_is_checked() {
        for hub in ["https://a", "a:1", "http://", "http://a/b", "http://a\r\nx: y"] {
            assert!(Connection::new(hub, "t").is_err_and(|e| e.is("bad_address")), "{hub}");
        }
        assert_eq!(Connection::new("http://a/", "t").unwrap().address, "a:80");
        assert_eq!(Connection::new("http://[::1]:7420", "t").unwrap().address, "[::1]:7420");
        assert!(Connection::new("http://a", "t\r\nx: y").is_err());
    }
}
