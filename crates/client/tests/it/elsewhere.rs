//! A hub elsewhere: behind HTTPS and something that stands in front of it, at an address that changes.

use crate::Keeper;
use crate::checks::Checks;
use crate::connection::{Connection, QUIET, is_there};
use crate::gate::Gate;
use crate::local::{self, Config};
use knujia_core::VERSION;
use knujia_core::objects::EMPTY_TREE;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// It says so to whoever asks quietly. Anybody else wakes it up.
    is_asleep: bool,
    /// It says why nobody gets to the hub, and would take nothing large.
    is_resting: bool,
    /// Nobody has access.
    is_closed: bool,
    /// What it stands on answers instead of it, with this.
    refused: Option<(&'static str, &'static str)>,
    /// Where it says that the hub is.
    at: Option<String>,
    /// A computer that may run something gets this to try out.
    runs: Option<&'static str>,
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
    state.heard.push((head[0].clone(), says("authorization: Bearer ") + &says("knujia-wakes: ")));
    let is_empty = state.empty > 0;
    state.empty = state.empty.saturating_sub(1);
    let work = state.runs.filter(|_| head[0].contains("/checks")).map(|run| json!({ "begin": if run.is_empty() { json!([]) } else { json!([{ "id": 1, "tree": *EMPTY_TREE, "checks": [{ "name": "one", "run": run }] }]) }, "trunk": knujia_core::ids::ChangeId(0) }));
    let body = json!({ "knujia": VERSION, "at": state.at, "asleep": state.is_asleep && head[0].contains("?quiet"), "code": "used_up", "message": "It rests." });
    let body = work.unwrap_or(body).to_string();
    // A hub has nothing at /api/.
    let is_nowhere = head[0].starts_with("GET /api/");
    let (status, version) = if is_nowhere || state.is_closed && !head[0].starts_with("GET") {
        ("401 Unauthorized", format!("x-knujia-version: {VERSION}\r\n"))
    } else if let Some((status, header)) = state.refused {
        (status, header.into())
    } else if state.is_resting {
        ("503 Service Unavailable", format!("x-knujia-version: {VERSION}\r\n"))
    } else if is_empty { ("502 Bad Gateway", String::new()) } else { ("200 OK", format!("x-knujia-version: {VERSION}\r\n")) };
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
    assert_eq!(front.heard(), heard(&[("GET /api", ""), ("POST /api/login", "kn_ours")]));
    assert_eq!(first.heard(), heard(&[("POST /api/p/x/save", "kn_ours"); 2]));

    // It begins again somewhere else, and that takes a moment.
    first.state.lock().unwrap().empty = usize::MAX;
    *front.state.lock().unwrap() = State { empty: 3, at: Some(second.address()), ..State::default() };
    save();
    assert_eq!(front.heard(), heard(&[("GET /api", ""); 4]));
    assert_eq!((first.heard().len(), second.heard()), (1, heard(&[("POST /api/p/x/save", "kn_ours")])));

    // One that never moves says nothing about that.
    front.state.lock().unwrap().at = None;
    second.state.lock().unwrap().empty = usize::MAX;
    save();
    assert_eq!(front.heard(), heard(&[("GET /api", ""), ("POST /api/p/x/save", "kn_ours")]));
}

#[test]
fn nobody_wakes_a_hub_up_only_to_look() {
    let place = Place::new("127.0.0.1");
    place.state.lock().unwrap().is_asleep = true;
    let link = Connection::new(&place.address(), "kn_ours_pass").unwrap();
    assert!(link.post("p/x/keep", QUIET, b"", Duration::ZERO).unwrap_err().is("asleep"));
    assert!(is_there(&place.address()), "what can wake it up is there");
    assert_eq!(place.heard(), heard(&[("GET /api?quiet", "pass"), ("GET /api?quiet", "")]));
    link.post("p/x/keep", "", b"", Duration::ZERO).unwrap();
    assert_eq!(place.heard(), heard(&[("GET /api", "pass"), ("POST /api/p/x/keep", "kn_ours_pass")]), "who may wake it up says so, and nothing that opens anything");
}

#[test]
fn whoever_hears_why_nobody_gets_to_the_hub_sends_nothing_there_and_asks_again_later() {
    let [front, hub] = [(); 2].map(|()| Place::new("127.0.0.1"));
    *front.state.lock().unwrap() = State { is_resting: true, at: Some(hub.address()), ..State::default() };
    let link = Connection::new(&front.address(), "kn_ours").unwrap();
    let save = || link.post("p/x/save", "", &[0; 5 << 20], Duration::ZERO);
    assert!(save().unwrap_err().is("used_up"));
    front.state.lock().unwrap().is_resting = false;
    save().unwrap();
    assert_eq!(front.heard(), heard(&[("GET /api", ""); 2]));
    assert_eq!(hub.heard(), heard(&[("POST /api/p/x/save", "kn_ours")]));
}

#[test]
fn whoever_hears_that_nothing_is_free_any_more_does_not_go_on_asking() {
    let place = Place::new("127.0.0.1");
    for (status, header, code) in [("503 Service Unavailable", "x-vercel-error: DEPLOYMENT_PAUSED\r\n", "used_up"), ("429 Too Many Requests", "", "hub_down")] {
        place.state.lock().unwrap().refused = Some((status, header));
        let error = Connection::new(&place.address(), "kn_ours").unwrap().post("p/x/save", "", b"", Duration::ZERO).unwrap_err();
        assert!(error.is(code), "{error:?}");
        assert_eq!(place.heard().len(), 1, "{status}");
    }
}

#[test]
fn a_computer_that_was_signed_out_seldom_asks_again() {
    super::home();
    let place = Place::new("127.0.0.1");
    place.state.lock().unwrap().is_closed = true;
    let (home, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    local::save_token(&place.address(), "kn_old").unwrap();
    Config { hub: place.address(), project: "p".into(), agent: None, token: None }.write(folder.path()).unwrap();
    std::fs::write(folder.path().join("a.txt"), "a").unwrap();
    std::fs::create_dir(home.path().join("places")).unwrap();
    std::fs::write(home.path().join("places/one"), serde_json::to_vec(folder.path()).unwrap()).unwrap();
    let _keeper = Keeper::start(home.path().into());
    let asks = || place.heard().iter().filter(|(line, _)| line.starts_with("POST")).count();
    let begun = Instant::now();
    while asks() == 0 {
        assert!(begun.elapsed() < Duration::from_secs(30), "it never asks");
        std::thread::sleep(Duration::from_millis(5));
    }
    let begun = Instant::now();
    std::thread::sleep(Duration::from_millis(1800));
    let asked = asks();
    assert!(asked as u64 <= 1 + begun.elapsed().as_secs() / 2, "{asked} times");
}

/// It chooses what runs, and could lie about whose work that is.
#[test]
fn a_hub_elsewhere_runs_only_what_has_a_yes_and_only_for_something_from_here() {
    super::home();
    let place = Place::new("127.0.0.1");
    *place.state.lock().unwrap() = State { is_asleep: true, runs: Some("old"), ..State::default() };
    local::save_token(&place.address(), "kn_ours_pass").unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = Config { hub: place.address(), project: "p".into(), agent: None, token: None };
    let gate = Gate::new(&config.hub, "p").unwrap();
    let folders = [(home.path().join("p"), config)];
    let mut checks = Checks::default();
    checks.follow(home.path(), &folders);
    assert!(!home.path().join("hub/slots").exists(), "nothing from here waits");

    let mut heard: Vec<String> = vec![];
    let mut soon = |checks: &mut Checks, what: &str, mut is: Box<dyn FnMut(&[String]) -> bool + '_>| {
        let begun = Instant::now();
        loop {
            checks.follow(home.path(), &folders);
            heard.extend(place.heard().into_iter().map(|(line, _)| line));
            if is(&heard) {
                return std::mem::take(&mut heard);
            }
            assert!(begun.elapsed() < Duration::from_secs(30), "never {what}: {heard:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let begins = |what: &'static str| Box::new(move |heard: &[String]| heard.iter().any(|line| line.starts_with(what)));
    gate.is_handed_in().unwrap();
    let asked = soon(&mut checks, "a look", begins("GET /api?quiet"));
    assert!(!asked.iter().any(|line| line.starts_with("POST")), "it was woken up: {asked:?}");
    place.state.lock().unwrap().is_asleep = false;
    // The rules change, and then nobody has to say yes to the old ones any more.
    let mut asked = vec![];
    for (runs, asks) in [("old", vec!["old"]), ("", vec![]), ("true", vec!["true"])] {
        place.state.lock().unwrap().runs = Some(runs);
        asked.extend(soon(&mut checks, "a question for the person", Box::new(|_| gate.asks_for() == asks)));
    }
    let news = "POST /api/p/p/news";
    assert!(!asked.iter().any(|line| line.starts_with(news)), "it ran: {asked:?}");
    gate.let_run(["true"]).unwrap();
    soon(&mut checks, "a result", begins(news));
    assert!(gate.asks_for().is_empty());
    // One letter more is something else.
    assert_eq!(gate.strange_commands(["true", "true "]), ["true "]);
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
