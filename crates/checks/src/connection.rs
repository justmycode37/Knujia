//! The way to a product. Whoever writes one can print any address, and somebody else may listen on
//! its port: the hub itself, a database, or another program on the same port of `[::1]`. So it
//! doesn't count who listens, but who has taken the connection, and nothing is said on it before
//! that is known to be a process of the product.

use crate::group::Members;
use knujia_core::{Result, err};
use parking_lot::Mutex;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Entrance {
    pub at: SocketAddr,
    members: Members,
    /// Who has taken the last connection. Usually that is who takes the next.
    last: Arc<Mutex<Option<i32>>>,
}

/// How long a visitor waits for a product that is busy with another one.
const PATIENCE: Duration = Duration::from_secs(60);

impl Entrance {
    pub fn new(at: SocketAddr, members: Members) -> Entrance {
        Entrance { at, members, last: Arc::default() }
    }

    /// A connection to the product, and to nobody else.
    pub fn connect(&self) -> Result<TcpStream> {
        let nobody = || err!("product_gone", "The product doesn't answer any more.").status(503);
        let stream = TcpStream::connect_timeout(&self.at, Duration::from_secs(5)).map_err(|_| nobody())?;
        let begun = Instant::now();
        let mut pause = Duration::from_millis(1);
        while !self.has_taken(&stream) {
            if is_over(&stream) || begun.elapsed() > PATIENCE || self.members.all().is_empty() {
                return Err(nobody());
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(100));
        }
        Ok(stream)
    }

    /// Whether a process of the product has taken this connection.
    pub fn has_taken(&self, stream: &TcpStream) -> bool {
        let last = *self.last.lock();
        let taker = taker(stream, last.into_iter().filter(|pid| self.members.has(*pid))).or_else(|| taker(stream, self.members.all()));
        if taker.is_some() {
            *self.last.lock() = taker;
        }
        taker.is_some()
    }
}

/// The one among these processes that holds the other end of a connection on this computer. As long
/// as nobody has taken it, nobody does.
pub fn taker(stream: &TcpStream, among: impl IntoIterator<Item = i32>) -> Option<i32> {
    let end = system::End::of(stream.peer_addr().ok()?, stream.local_addr().ok()?)?;
    among.into_iter().find(|pid| end.is_held_by(*pid))
}

/// Whether the other side has ended a connection on which nobody has said anything yet. Then nobody will take it
/// any more: whoever listened has gone, and the next one at the same port never hears of it.
pub fn is_over(stream: &TcpStream) -> bool {
    _ = stream.set_nonblocking(true);
    let seen = stream.peek(&mut [0]);
    _ = stream.set_nonblocking(false);
    !matches!(seen, Ok(1..)) && !seen.is_err_and(|e| e.kind() == ErrorKind::WouldBlock)
}

/// Whether we may see what a process has open. Behind walls that may be forbidden.
pub fn can_look(pid: i32) -> bool {
    system::can_look(pid)
}

#[cfg(target_os = "macos")]
mod system {
    use libc::{c_int, c_void};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    /// As seen by whoever holds it: its own address, and that of the other side.
    pub struct End(SocketAddr, SocketAddr);

    /// `struct socket_fdinfo` of <sys/proc_info.h>, which the crate libc doesn't have, and where in it
    /// is what we need. It is the same on both kinds of Mac.
    type Socket = [u8; 792];
    const KIND: usize = 256;
    const THEIR_PORT: usize = 264;
    const OWN_PORT: usize = 268;
    const VERSION: usize = 288;
    const THEIR_ADDRESS: usize = 296;
    const OWN_ADDRESS: usize = 312;
    const PROC_PIDFDSOCKETINFO: c_int = 3;
    const SOCKINFO_TCP: i32 = 2;

    impl End {
        pub fn of(own: SocketAddr, theirs: SocketAddr) -> Option<End> {
            Some(End(own, theirs))
        }

        pub fn is_held_by(&self, pid: i32) -> bool {
            sockets(pid).any(|socket| {
                let number = |at: usize| i32::from_ne_bytes(std::array::from_fn(|i| socket[at + i]));
                // An address of version 4 is at the end of the place for one of version 6.
                let address = |at: usize| -> IpAddr {
                    let bytes: [u8; 16] = std::array::from_fn(|i| socket[at + i]);
                    if socket[VERSION] & 1 == 1 { Ipv4Addr::from(std::array::from_fn(|i| bytes[12 + i])).into() } else { Ipv6Addr::from(bytes).to_canonical() }
                };
                let end = |address_at, port_at| (address(address_at), u16::from_be(number(port_at) as u16));
                number(KIND) == SOCKINFO_TCP && end(OWN_ADDRESS, OWN_PORT) == (self.0.ip(), self.0.port()) && end(THEIR_ADDRESS, THEIR_PORT) == (self.1.ip(), self.1.port())
            })
        }
    }

    pub fn can_look(pid: i32) -> bool {
        // SAFETY: without a place to write to, it only says how much there may be.
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) > 0 }
    }

    fn sockets(pid: i32) -> impl Iterator<Item = Socket> {
        const ONE: usize = size_of::<libc::proc_fdinfo>();
        // SAFETY: without a place to write to, it only says how much there may be.
        let most = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        // It may have opened more by now.
        let mut files = vec![libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; most.max(0) as usize / ONE + 32];
        // SAFETY: the kernel writes no more than the size it is given.
        let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast::<c_void>(), (files.len() * ONE) as c_int) };
        files.truncate(written.max(0) as usize / ONE);
        files.into_iter().filter(|file| file.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32).filter_map(move |file| {
            let mut socket: Socket = [0; _];
            let size = socket.len() as c_int;
            // SAFETY: the kernel writes no more than the size it is given.
            let written = unsafe { libc::proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDSOCKETINFO, socket.as_mut_ptr().cast::<c_void>(), size) };
            (written == size).then_some(socket)
        })
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::net::SocketAddr;

    pub fn can_look(pid: i32) -> bool {
        std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok()
    }

    /// What links to it look like in `/proc/<pid>/fd`.
    pub struct End(String);

    impl End {
        pub fn of(own: SocketAddr, theirs: SocketAddr) -> Option<End> {
            // A program that listens on both versions has those of version 4 among the others.
            let number = ["tcp", "tcp6"].iter().find_map(|table| super::number_in(&std::fs::read_to_string(format!("/proc/net/{table}")).ok()?, own, theirs))?;
            Some(End(format!("socket:[{number}]")))
        }

        pub fn is_held_by(&self, pid: i32) -> bool {
            let files = std::fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten();
            files.filter_map(|file| std::fs::read_link(file.path()).ok()).any(|link| link.as_os_str() == self.0.as_str())
        }
    }
}

/// The number of the socket with these two ends, in a table such as `/proc/net/tcp`. Until somebody
/// takes the connection it has none.
#[cfg(any(target_os = "linux", test))]
fn number_in(table: &str, own: SocketAddr, theirs: SocketAddr) -> Option<u64> {
    let end = |text: &str| -> Option<SocketAddr> {
        let (address, port) = text.split_once(':')?;
        // Words of four bytes, each as this computer reads it.
        let words = address.as_bytes().chunks(8).map(|word| u32::from_str_radix(str::from_utf8(word).ok()?, 16).ok());
        let bytes = words.collect::<Option<Vec<_>>>()?.into_iter().flat_map(u32::to_ne_bytes).collect::<Vec<u8>>();
        let address = match <[u8; 4]>::try_from(&*bytes) {
            Ok(four) => std::net::IpAddr::from(four),
            Err(_) => std::net::IpAddr::from(<[u8; 16]>::try_from(&*bytes).ok()?).to_canonical(),
        };
        Some((address, u16::from_str_radix(port, 16).ok()?).into())
    };
    let same = |a: SocketAddr, b: SocketAddr| (a.ip(), a.port()) == (b.ip(), b.port());
    table.lines().skip(1).find_map(|line| {
        let words: Vec<_> = line.split_whitespace().collect();
        let is_it = same(end(words.get(1)?)?, own) && same(end(words.get(2)?)?, theirs);
        is_it.then(|| words.get(9)?.parse().ok()).flatten().filter(|number| *number != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_connection_belongs_to_whoever_has_taken_it() {
        let me = std::process::id() as i32;
        // The news of it takes a moment.
        let ends = |stream: &TcpStream| (0..10_000).any(|_| is_over(stream) || { std::thread::sleep(Duration::from_millis(1)); false });
        for (listens, address) in [("127.0.0.1:0", "127.0.0.1"), ("[::1]:0", "[::1]"), ("0.0.0.0:0", "127.0.0.1"), ("[::]:0", "[::1]"), ("[::]:0", "127.0.0.1")] {
            let listener = TcpListener::bind(listens).unwrap();
            let stream = TcpStream::connect(format!("{address}:{}", listener.local_addr().unwrap().port())).unwrap();
            assert_eq!((taker(&stream, [me]), is_over(&stream)), (None, false), "{listens}: nobody has taken it yet");
            let taken = listener.accept().unwrap();
            assert_eq!((taker(&stream, [1, me]), is_over(&stream)), (Some(me), false), "{listens}");
            assert_eq!(taker(&stream, [std::os::unix::process::parent_id() as i32]), None, "{listens}");
            drop(taken);
            assert!(taker(&stream, [me]).is_none() && ends(&stream), "{listens}: it has closed its end");
            let waits = TcpStream::connect(stream.peer_addr().unwrap()).unwrap();
            drop(listener);
            assert!(ends(&waits), "{listens}: nobody will ever take it");
        }
        // The first process of all belongs to the system.
        assert!(can_look(me) && !can_look(1));
    }

    #[test]
    fn connections_are_found_in_the_tables_of_linux() {
        let own = |word: u32| format!("{:08X}", u32::from_ne_bytes(word.to_be_bytes()));
        let (here, zero, mapped) = (own(0x7f00_0001), own(0), own(0xffff));
        let line = |local: &str, other: &str, number: u32| format!("   0: {local} {other} 01 00000000:00000000 00:00000000 00000000  1000        0 {number} 1 0000000000000000 20 4 30 10 -1\n");
        let old = format!("  sl  local_address\n{}{}", line(&format!("{here}:1F90"), &format!("{zero}:0000"), 7), line(&format!("{here}:1F90"), &format!("{here}:C350"), 8));
        let find = |table: &str, own: &str, theirs: &str| number_in(table, own.parse().unwrap(), theirs.parse().unwrap());
        assert_eq!(find(&old, "127.0.0.1:8080", "127.0.0.1:50000"), Some(8));
        assert_eq!(find(&old, "127.0.0.1:50000", "127.0.0.1:8080"), None);
        let both = format!("{zero}{zero}{mapped}{here}");
        assert_eq!(find(&format!("x\n{}", line(&format!("{both}:1F90"), &format!("{both}:C350"), 9)), "127.0.0.1:8080", "127.0.0.1:50000"), Some(9));
        assert_eq!(find(&format!("x\n{}", line(&format!("{both}:1F90"), &format!("{both}:C350"), 0)), "127.0.0.1:8080", "127.0.0.1:50000"), None);
        for bad in ["", "x", "x\n\n0: :: : 01", "x\n0: 7F:1 7F:1 a b c d e f 1", "x\n0: é:1 é:1"] {
            assert_eq!(find(bad, "127.0.0.1:1", "127.0.0.1:1"), None, "{bad}");
        }
    }
}
