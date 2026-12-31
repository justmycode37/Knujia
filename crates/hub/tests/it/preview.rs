//! The product, as a person opens it.

use super::server::soon;
use super::world::{Agent, World, once_in_three};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// What a browser gets from an address, on this computer.
fn get(address: &str, path: &str) -> String {
    ask(address, &format!("GET {path}"), "")
}

fn ask(address: &str, what: &str, body: &str) -> String {
    let host = address.strip_prefix("http://").unwrap().trim_end_matches('/');
    // In one piece, as browsers do it.
    say(address, &[&format!("{what} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len())])
}

/// What comes back when somebody says this at the door, piece by piece.
fn say(address: &str, pieces: &[&str]) -> String {
    let port = address.trim_end_matches('/').rsplit(':').next().unwrap();
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    stream.set_nodelay(true).unwrap();
    for piece in pieces {
        stream.write_all(piece.as_bytes()).unwrap();
    }
    let mut answer = vec![];
    stream.read_to_end(&mut answer).unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

fn address(world: &World, at: Option<&str>) -> String {
    world.person("ann").ok("preview", json!({ "at": at }))["address"].as_str().unwrap().to_string()
}

#[test]
fn a_page_can_be_tried_as_it_is_as_it_was_and_as_somebody_has_it() {
    let world = World::with(&[("index.html", "<h1>one</h1>"), ("a b/index.html", "deep"), ("style.css", "h1 {}")]);
    let mut opus = world.agent("opus");
    opus.start("Two");
    opus.write("index.html", "<h1>two</h1>");
    opus.land("Two");
    opus.start("Three");
    opus.write("index.html", "<h1>three</h1>");
    opus.save();
    let (now, before, hers) = (address(&world, None), address(&world, Some("C2")), address(&world, Some("opus")));
    assert!(now.starts_with("http://now-") && before.starts_with("http://c2-"), "{now} {before}");
    assert!(get(&now, "/").ends_with("<h1>two</h1>"));
    assert!(get(&before, "/?x=1").ends_with("<h1>one</h1>"));
    assert!(get(&hers, "/index.html").ends_with("<h1>three</h1>"));
    assert!(get(&now, "/a%20b").ends_with("deep"));
    assert!(get(&now, "/style.css").contains("text/css"));
    for path in ["/nope", "/../../etc/passwd", "/%2e%2e/x", "/%", "/%zz", "//", "nonsense"] {
        let said = get(&now, path);
        assert!(said.starts_with("HTTP/1.1 404") || said.ends_with("two</h1>"), "{path}: {said}");
    }
    // A form that is sent, also a large one. Nobody waits ten seconds for more of it.
    let is_quick = |size| {
        let begun = Instant::now();
        assert!(ask(&now, "POST /", &"x".repeat(size)).ends_with("<h1>two</h1>"));
        begun.elapsed() < Duration::from_secs(9)
    };
    assert!([1, 1 << 20].into_iter().all(|size| once_in_three(|| is_quick(size))));
    assert_eq!(address(&world, None), now, "the same thing has the same address");
}

/// The host decides which cookies a browser sends along. It doesn't care about ports.
#[test]
fn the_product_of_one_project_never_gets_the_cookies_of_another_ones() {
    let world = World::with(&[("index.html", "")]);
    let other = world.hub.create("te.st").unwrap();
    let mut ann = Agent::of(&other, "ann");
    ann.write("index.html", "");
    ann.land("A page");
    let host = |address: &str| address.rsplit_once(':').unwrap().0.to_string();
    for at in [None, Some("C2")] {
        assert_ne!(host(&address(&world, at)), host(&other.preview(at).unwrap()));
    }
}

/// A website can let its name lead to this computer. For a browser it is the same website then, so it
/// could read everything here. It can also open a WebSocket to any address there is.
#[test]
fn a_website_gets_nothing_of_the_product_whatever_name_it_uses() {
    let page = "<h1>What I have saved</h1>";
    let world = World::with(&[("index.html", page)]);
    let now = address(&world, None);
    let ours = now.strip_prefix("http://").unwrap().trim_end_matches('/');
    let port = ours.rsplit(':').next().unwrap();
    let ask = |lines: &str| say(&now, &[&format!("GET / HTTP/1.1\r\nconnection: close\r\n{lines}\r\n")]);
    for host in ["evil.example", "127.0.0.1", "localhost", "now.localhost"] {
        let said = ask(&format!("Host: {host}:{port}\r\n"));
        assert!(said.starts_with("HTTP/1.1 403") && !said.contains(page), "{host}: {said}");
    }
    assert!(!ask("").contains(page) && !ask(&format!("x: y\r\n\r\nhost: {ours}\r\n")).contains(page));
    let socket = |from: &str| ask(&format!("host: {ours}\r\nUpgrade: websocket\r\n{from}"));
    assert!(socket("Origin: http://evil.example\r\n").starts_with("HTTP/1.1 403") && socket("Origin: null\r\n").starts_with("HTTP/1.1 403"));
    // The page itself may, and whoever isn't a website.
    assert!(socket(&format!("Origin: http://{ours}\r\n")).ends_with(page) && socket("").ends_with(page));
    let pieces = [&*format!("GET / HTTP/1.1\r\nHOST:{}\r", ours.to_uppercase()), "\nconnection: close\r\n\r", "\n"];
    assert!(say(&now, &pieces).ends_with(page));
}

#[test]
fn a_program_runs_as_soon_as_somebody_looks() {
    let server = "import http.server, os\nclass H(http.server.BaseHTTPRequestHandler):\n  def do_GET(s):\n    s.send_response(200); s.end_headers(); s.wfile.write(open('text').read().encode())\n  def do_POST(s):\n    n = len(s.rfile.read(int(s.headers['content-length']))); s.send_response(200); s.end_headers(); s.wfile.write(str(n).encode())\n  def log_message(*a): pass\nhttp.server.HTTPServer(('127.0.0.1', int(os.environ['PORT'])), H).serve_forever()\n";
    let world = World::with(&[("server.py", server), ("Procfile", "release: echo prepared > made\nweb: python3 server.py\n"), ("text", "hello")]);
    let now = address(&world, None);
    let said = get(&now, "/");
    assert!(said.ends_with("hello"), "{said}");
    assert!(get(&now, "/again").ends_with("hello"));
    assert!(ask(&now, "POST /", &"x".repeat(1 << 20)).ends_with("\r\n1048576"));
}

#[test]
fn whoever_prepares_holds_up_nobody() {
    let web = "web: python3 -m http.server --bind 127.0.0.1 $PORT\n";
    let world = World::with(&[("Procfile", web), ("text", "hello")]);
    let before = address(&world, None);
    assert!(get(&before, "/text").ends_with("hello"));
    let mut ann = world.agent("ann");
    ann.start("Prepare");
    ann.write("Procfile", &format!("release: touch begun; until test -e go; do sleep 0.02; done\n{web}"));
    ann.save();
    let hers = address(&world, Some("ann"));
    std::thread::scope(|threads| {
        let waiting = threads.spawn(|| get(&hers, "/text"));
        let slot = || std::fs::read_dir(world.home().join("hub/previews/test")).unwrap().flatten().map(|slot| slot.path().join("files")).find(|files| files.join("begun").exists());
        soon("the preparing", || slot().is_some());
        // What runs can be looked at, and whatever is written can go from the log into the file.
        assert!(get(&before, "/text").ends_with("hello"));
        ann.save();
        let db = rusqlite::Connection::open(world.home().join("hub/projects/test.db")).unwrap();
        db.busy_timeout(Duration::from_secs(300)).unwrap();
        let busy: i64 = db.query_one("PRAGMA wal_checkpoint(TRUNCATE)", (), |row| row.get(0)).unwrap();
        std::fs::write(slot().unwrap().join("go"), "").unwrap();
        assert_eq!(busy, 0, "somebody still reads");
        assert!(waiting.join().unwrap().ends_with("hello"));
    });
}

#[test]
fn what_does_not_start_says_so_in_one_sentence_and_is_not_offered_again() {
    let world = World::with(&[("Procfile", "web: echo the port is taken; exit 1\n")]);
    assert_eq!(world.project.moments().unwrap().len(), 1);
    let said = get(&address(&world, None), "/");
    assert!(said.starts_with("HTTP/1.1 503") && said.contains("<p>This doesn't start right now.</p>") && said.contains("the port is taken"), "{said}");
    assert!(world.project.moments().unwrap().is_empty());
}

#[test]
fn without_anything_to_try_it_says_what_is_missing() {
    let world = World::with(&[("a.txt", "")]);
    let mut ann = world.person("ann");
    let error = ann.fails("preview", json!({}));
    assert!(error.is("nothing_to_try") && error.next[0].contains("Procfile"));
    assert!(ann.fails("preview", json!({ "at": "bob" })).is("not_found"));
}

/// A guest book: every visit to /sign adds one, and every page says how many there are.
fn guest_book(version: &str) -> String {
    format!(
        "import http.server, os\nlog = os.environ['DATA'] + '/guests'\nclass H(http.server.BaseHTTPRequestHandler):\n  def do_GET(s):\n    if s.path == '/sign': open(log, 'a').write('x')\n    \
         n = len(open(log).read()) if os.path.exists(log) else 0\n    s.send_response(200); s.end_headers(); s.wfile.write(f'{version} {{n}}'.encode())\n  def log_message(*a): pass\n\
         http.server.HTTPServer(('127.0.0.1', int(os.environ['PORT'])), H).serve_forever()\n"
    )
}

#[test]
fn what_the_person_has_entered_is_still_there_in_the_next_version() {
    let world = World::with(&[("server.py", &guest_book("old")), ("Procfile", "web: python3 server.py\n")]);
    let now = address(&world, None);
    get(&now, "/sign");
    assert!(get(&now, "/sign").ends_with("old 2"));
    let mut opus = world.agent("opus");
    opus.start("New");
    opus.write("server.py", &guest_book("new"));
    opus.save();
    // Whoever tries another state doesn't sign in the real one.
    let hers = address(&world, Some("opus"));
    assert!(get(&hers, "/sign").ends_with("new 3"));
    assert!(get(&now, "/").ends_with("old 2"));
    opus.land("New");
    assert!(get(&now, "/").ends_with("new 2"), "the page that is open gets the new version, with everything in it");
    let world = world.restart();
    assert!(get(&address(&world, None), "/").ends_with("new 2"));
}
