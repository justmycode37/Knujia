//! A line to a hub: plain to one on this computer, or to the end of a tunnel here, and HTTPS to any other.

use knujia_core::Result as Outcome;
use knujia_core::err;
use rustix::net::sockopt;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub is_safe: bool,
    name: String,
    port: u16,
}

impl Address {
    pub fn of(hub: &str) -> Outcome<Address> {
        let read = || {
            let (scheme, rest) = hub.split_once("://")?;
            let rest = rest.strip_suffix('/').unwrap_or(rest);
            let is_safe = match scheme {
                "https" => true,
                "http" => false,
                _ => return None,
            };
            let (name, port) = match rest.rsplit_once(':') {
                Some((name, port)) if !port.ends_with(']') => (name, port.parse().ok()?),
                _ => (rest, if is_safe { 443 } else { 80 }),
            };
            // A token never goes anywhere else where others can read it on the way.
            let is_here = ["127.0.0.1", "localhost", "[::1]"].contains(&name);
            let is_name = !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b".-[]:".contains(&c));
            (is_name && (is_safe || is_here)).then(|| Address { is_safe, name: name.to_ascii_lowercase(), port })
        };
        read().ok_or_else(|| {
            err!("bad_address", "{hub} is no address of a hub.")
                .next("It looks like https://hub.example.org. To a hub on another computer of the person's a tunnel leads: knujia login says there how to open it.")
        })
    }

    fn bare_name(&self) -> &str {
        self.name.trim_matches(['[', ']'])
    }

    /// As it stands in a request.
    pub fn host(&self) -> String {
        if self.is_safe && self.port == 443 { self.name.clone() } else { format!("{}:{}", self.name, self.port) }
    }
}

pub enum Line {
    Plain(TcpStream),
    Safe(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Line {
    pub fn open(to: &Address, patience: Duration) -> io::Result<Line> {
        let mut last = io::Error::new(ErrorKind::NotFound, "there is no such address");
        // A name such as localhost has several, and not each of them leads to a hub.
        for address in (to.bare_name(), to.port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&address, patience) {
                Ok(stream) => return Line::over(to, stream, patience),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn over(to: &Address, stream: TcpStream, patience: Duration) -> io::Result<Line> {
        stream.set_nodelay(true)?;
        if !to.is_safe {
            return Ok(Line::Plain(stream));
        }
        // An answer may take minutes, and the way to a hub elsewhere can end without a word. So the system asks now
        // and then whether somebody is still there.
        sockopt::set_socket_keepalive(&stream, true)?;
        sockopt::set_tcp_keepidle(&stream, Duration::from_secs(15))?;
        sockopt::set_tcp_keepintvl(&stream, Duration::from_secs(5))?;
        sockopt::set_tcp_keepcnt(&stream, 4)?;
        stream.set_read_timeout(Some(patience))?;
        stream.set_write_timeout(Some(patience))?;
        let name = ServerName::try_from(to.bare_name().to_string()).map_err(|_| io::Error::new(ErrorKind::InvalidInput, "nobody has a certificate for such a name"))?;
        let mut line = StreamOwned::new(ClientConnection::new(config()?, name).map_err(io::Error::other)?, stream);
        // Now, so that nothing is said to somebody else, and it is clear by whose fault it ends.
        while line.conn.is_handshaking() {
            line.conn.complete_io(&mut line.sock)?;
        }
        Ok(Line::Safe(Box::new(line)))
    }

    /// To somebody who isn't a hub. Reading gives up every second, so that whoever reads can say how long they wait.
    pub fn to_others(address: &str) -> io::Result<Line> {
        let line = Line::open(&Address::of(address).map_err(|e| io::Error::other(e.message.as_str()))?, Duration::from_secs(10))?;
        line.socket().set_read_timeout(Some(Duration::from_secs(1)))?;
        Ok(line)
    }

    pub fn socket(&self) -> &TcpStream {
        match self {
            Line::Plain(stream) => stream,
            Line::Safe(line) => &line.sock,
        }
    }
}

impl Read for Line {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Line::Plain(stream) => stream.read(buf),
            Line::Safe(line) => line.read(buf),
        }
    }
}

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Line::Plain(stream) => stream.write(buf),
            Line::Safe(line) => line.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Line::Plain(stream) => stream.flush(),
            Line::Safe(line) => line.flush(),
        }
    }
}

/// Whom we believe that a hub is who it says: the authorities that browsers believe, and whoever is in the file that
/// `SSL_CERT_FILE` names, as curl and Git have it. A company may read along on its own computers that way.
fn config() -> io::Result<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    if let Some(file) = std::env::var_os("SSL_CERT_FILE").filter(|file| !file.is_empty()) {
        // One that isn't there is no reason to work with nobody.
        let more = CertificateDer::pem_file_iter(file).into_iter().flatten().flatten();
        roots.add_parsable_certificates(more);
    }
    #[cfg(test)]
    roots.add(crate::it::elsewhere::certificate()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(io::Error::other)?;
    let config = config.with_root_certificates(roots).with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_checked_and_nothing_goes_in_the_open_to_another_computer() {
        for hub in ["a:1", "https://", "http://", "ftp://a", "https://a/b", "https://a\r\nx: y", "https://a@b", "https://a:99999", "http://a", "http://10.0.0.5:7420", "http://127.0.0.1.example.org", ""] {
            assert!(Address::of(hub).is_err_and(|e| e.is("bad_address")), "{hub}");
        }
        for (hub, is_safe, host) in [
            ("https://Hub.example/", true, "hub.example"), ("https://hub.example:8443", true, "hub.example:8443"), ("http://127.0.0.1:7420", false, "127.0.0.1:7420"),
            ("http://localhost", false, "localhost:80"), ("http://[::1]:7420", false, "[::1]:7420"), ("https://[::1]", true, "[::1]"),
        ] {
            let address = Address::of(hub).unwrap();
            assert_eq!((address.is_safe, &*address.host()), (is_safe, host), "{hub}");
        }
    }
}
