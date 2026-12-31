//! The product, as a person opens it.

use crate::world::World;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;

/// What a browser gets from an address, on this computer.
fn get(address: &str, path: &str) -> String {
    let host = address.strip_prefix("http://").unwrap().trim_end_matches('/');
    let port = host.rsplit(':').next().unwrap();
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n").unwrap();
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
    assert!(now.starts_with("http://now.localhost:") && before.starts_with("http://c2.localhost:"), "{now} {before}");
    assert!(get(&now, "/").ends_with("<h1>two</h1>"));
    assert!(get(&before, "/?x=1").ends_with("<h1>one</h1>"));
    assert!(get(&hers, "/index.html").ends_with("<h1>three</h1>"));
    assert!(get(&now, "/a%20b").ends_with("deep"));
    assert!(get(&now, "/style.css").contains("text/css"));
    for path in ["/nope", "/../../etc/passwd", "/%2e%2e/x", "/%", "/%zz", "//", "nonsense"] {
        let said = get(&now, path);
        assert!(said.starts_with("HTTP/1.1 404") || said.ends_with("two</h1>"), "{path}: {said}");
    }
    assert_eq!(address(&world, None), now, "the same thing has the same address");
}

#[test]
fn a_program_runs_as_soon_as_somebody_looks() {
    let server = "import http.server, os\nclass H(http.server.BaseHTTPRequestHandler):\n  def do_GET(s):\n    s.send_response(200); s.end_headers(); s.wfile.write(open('text').read().encode())\n  def log_message(*a): pass\nhttp.server.HTTPServer(('127.0.0.1', int(os.environ['PORT'])), H).serve_forever()\n";
    let world = World::with(&[("server.py", server), ("Procfile", "release: echo prepared > made\nweb: python3 server.py\n"), ("text", "hello")]);
    let now = address(&world, None);
    assert!(get(&now, "/").ends_with("hello"));
    assert!(get(&now, "/again").ends_with("hello"));
}

#[test]
fn what_does_not_start_says_so_in_one_sentence() {
    let world = World::with(&[("Procfile", "web: echo the port is taken; exit 1\n")]);
    let said = get(&address(&world, None), "/");
    assert!(said.starts_with("HTTP/1.1 503") && said.contains("<p>This doesn't start right now.</p>") && said.contains("the port is taken"), "{said}");
}

#[test]
fn without_anything_to_try_it_says_what_is_missing() {
    let world = World::with(&[("a.txt", "")]);
    let mut ann = world.person("ann");
    let error = ann.fails("preview", json!({}));
    assert!(error.is("nothing_to_try") && error.next[0].contains("Procfile"));
    assert!(ann.fails("preview", json!({ "at": "bob" })).is("not_found"));
}
