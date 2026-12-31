//! A hub elsewhere: behind HTTPS and something that stands in front of it, at an address that changes.

use crate::connection::Connection;
use knujia_core::VERSION;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A certificate for localhost and hub.example that only these tests believe, good for a hundred years, and its key.
/// `openssl req -x509` made them.
const CERTIFICATE: &str = "3082018f30820135a003020102020900ff6e98bc401acde8300a06082a8648ce3d04030230273125302306035504030c1c4f6e6c7920666f7220746865207465737473206f66204b6e756a69613020170d323631323331313831\
    3130315a180f32313236313230373138313130315a30273125302306035504030c1c4f6e6c7920666f7220746865207465737473206f66204b6e756a69613059301306072a8648ce3d020106082a8648ce3d03010703420004bc\
    1a2f87bb26ad018ff49d96cbeeb74db9aee4a30cd9cd2e25a9644e16ef3e392b47f163132ea03e0a8c0fe048af4f3c36ca9bf79ad5018e4ad6be8319f27b5da3483046300c0603551d130101ff0402300030360603551d11042f\
    302d82096c6f63616c686f7374820b6875622e6578616d706c65820d6f746865722e6578616d706c6587047f000001300a06082a8648ce3d040302034800304502210083872dc964ed89924a12dedadf105fa610368210344b03\
    e63b191cf5cc76087d0220215d8123df4ebb23d6cdc7d6ff1635d3d5257a66811070f155786ef9d426b03d";
const KEY: &str = "308187020100301306072a8648ce3d020106082a8648ce3d030107046d306b0201010420e1ef636f9cd3a25a2d2527d0cd4f5ed166c32ddb26acb87517667a8625c26635a14403420004bc1a2f87bb26ad018ff49d96cbeeb74d\
    b9aee4a30cd9cd2e25a9644e16ef3e392b47f163132ea03e0a8c0fe048af4f3c36ca9bf79ad5018e4ad6be8319f27b5d";

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

pub fn certificate() -> CertificateDer<'static> {
    bytes(CERTIFICATE).into()
}

/// Something that speaks HTTPS and answers by itself.
struct Place {
    port: u16,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// How often it still says that nobody is there.
    empty: usize,
    /// Where it says that the hub is.
    at: Option<String>,
    /// The first line of each request, and the token that came with it.
    heard: Vec<(String, String)>,
}

impl Place {
    fn new(ip: &str) -> Place {
        let listener = TcpListener::bind((ip, 0)).unwrap();
        let (port, state) = (listener.local_addr().unwrap().port(), Arc::<Mutex<State>>::default());
        let ours = state.clone();
        let builder = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap();
        let config = builder.with_no_client_auth().with_single_cert(vec![certificate()], PrivatePkcs8KeyDer::from(bytes(KEY)).into()).unwrap();
        let config = Arc::new(config);
        // It ends with the test process. Nothing it holds is outside of it.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (config, state) = (config.clone(), ours.clone());
                std::thread::spawn(move || {
                    let mut stream = BufReader::new(StreamOwned::new(ServerConnection::new(config).unwrap(), stream));
                    while answer(&mut stream, &state).is_some() {}
                });
            }
        });
        Place { port, state }
    }

    fn address(&self) -> String {
        format!("https://localhost:{}", self.port)
    }

    fn heard(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.state.lock().unwrap().heard)
    }
}

fn answer(stream: &mut (impl BufRead + Reply), state: &Mutex<State>) -> Option<()> {
    let head: Vec<String> = stream.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
    let says = |name: &str| head.iter().find_map(|line| line.strip_prefix(name)).unwrap_or_default().to_string();
    stream.read_exact(&mut vec![0; says("content-length: ").parse().ok()?]).ok()?;
    let mut state = state.lock().unwrap();
    state.heard.push((head[0].clone(), says("authorization: Bearer ")));
    let is_empty = state.empty > 0;
    state.empty = state.empty.saturating_sub(1);
    let body = json!({ "knujia": VERSION, "at": state.at }).to_string();
    let (status, version) = if is_empty { ("502 Bad Gateway", String::new()) } else { ("200 OK", format!("x-knujia-version: {VERSION}\r\n")) };
    stream.reply(&format!("HTTP/1.1 {status}\r\n{version}content-length: {}\r\n\r\n{body}", body.len()))
}

trait Reply {
    fn reply(&mut self, text: &str) -> Option<()>;
}

impl<T: Read + Write> Reply for BufReader<T> {
    fn reply(&mut self, text: &str) -> Option<()> {
        self.get_mut().write_all(text.as_bytes()).and_then(|()| self.get_mut().flush()).ok()
    }
}

fn heard(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter().map(|(line, token)| (format!("{line} HTTP/1.1"), token.to_string())).collect()
}

#[test]
fn a_hub_elsewhere_says_where_it_is_and_is_found_again_when_it_has_moved() {
    let [front, first, second] = [(); 3].map(|()| Place::new("127.0.0.1"));
    front.state.lock().unwrap().at = Some(first.address());
    let link = Connection::new(&front.address(), "kn_ours").unwrap();
    let save = || link.post("p/x/save", "", b"hello", Duration::ZERO).unwrap();
    save();
    save();
    // Who lets people in is the front, and it doesn't hear a token before somebody shows one to it.
    link.post("login", "", b"{}", Duration::ZERO).unwrap();
    assert_eq!(front.heard(), heard(&[("GET /api/", ""), ("POST /api/login", "kn_ours")]));
    assert_eq!(first.heard(), heard(&[("POST /api/p/x/save", "kn_ours"); 2]));

    // It begins again somewhere else, and that takes a moment.
    first.state.lock().unwrap().empty = usize::MAX;
    *front.state.lock().unwrap() = State { empty: 3, at: Some(second.address()), heard: vec![] };
    save();
    assert_eq!(front.heard(), heard(&[("GET /api/", ""); 4]));
    assert_eq!((first.heard().len(), second.heard()), (1, heard(&[("POST /api/p/x/save", "kn_ours")])));

    // One that never moves says nothing about that.
    front.state.lock().unwrap().at = None;
    second.state.lock().unwrap().empty = usize::MAX;
    save();
    assert_eq!(front.heard(), heard(&[("GET /api/", ""), ("POST /api/p/x/save", "kn_ours")]));
}

#[test]
fn a_token_goes_only_to_whoever_the_hub_names_and_proves_to_be() {
    let (front, open) = (Place::new("127.0.0.1"), TcpListener::bind("127.0.0.1:0").unwrap());
    // Its certificate has other names.
    let stranger = Place::new("::1");
    let theirs = format!("https://[::1]:{}", stranger.port);
    for at in [theirs.clone(), format!("http://localhost:{}", open.local_addr().unwrap().port())] {
        front.state.lock().unwrap().at = Some(at);
        let error = Connection::new(&front.address(), "kn_ours").unwrap().post("p/x/save", "", b"", Duration::ZERO).unwrap_err();
        assert!(error.is("hub_down"), "{error:?}");
    }
    assert!(Connection::new(&theirs, "kn_ours").unwrap().post("login", "", b"", Duration::ZERO).unwrap_err().is("hub_down"));
    assert_eq!(stranger.heard(), []);
    open.set_nonblocking(true).unwrap();
    assert!(open.accept().is_err(), "somebody came in the open");
}
