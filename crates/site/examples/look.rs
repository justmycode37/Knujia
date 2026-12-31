//! The website with a night's work in it: `cargo run -p knujia-site --features look --example look -- <port>`.

#[path = "../tests/it/story.rs"]
#[allow(dead_code)]
mod story;

use axum::Extension;
use knujia_core::time::now;
use knujia_hub::Hub;
use knujia_hub::server::Person;
use knujia_site::router;
use serde_json::{Value, json};
use std::sync::Arc;

const TIDES: &str = "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Tide tables</title><style>body{font:18px system-ui;margin:0;display:grid;place-content:center;height:100vh;text-align:center;background:#eef7fb;color:#124}h1{font-size:3rem;margin:0}button{font:inherit;padding:.6em 1.2em;border-radius:99px;border:0;background:#0a84c6;color:#fff}</style><h1>High tide at 14:20</h1>";

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().and_then(|port| port.parse().ok()).expect("a port");
    let home = tempfile::tempdir().expect("a directory");
    let hub = Arc::new(Hub::open(home.path()).expect("a hub"));
    let s = story::night(&hub, "knujia");
    // A directory with pictures and clips shows the other kinds of proof.
    if let Some(dir) = args.next() {
        let file = |name: &str, kind: &str| s.blob(&std::fs::read(format!("{dir}/{name}")).expect("a file"), kind);
        let mut pair = file("to-the-end.png", "image/png");
        pair["before"] = file("cut-off.png", "image/png");
        let old = now() - 12 * story::HOUR;
        for (people, proof) in [
            ("It survives a crash at any moment\nYou said: “it must never lose anything”.", json!({ "text": "4,000 crashes, nothing lost" })),
            ("Every wish is a staircase\nOne sees at once how far it is.", file("stairs.png", "image/png")),
            ("On the phone, every title can be read\nThree of them were cut off.", pair),
            ("When a wish comes true, the stairs turn blue\nIt happens once.", file("stairs.mp4", "video/mp4")),
            ("Names with an ü work everywhere\nMüller stays Müller, on your GitHub too.", Value::Null),
            ("It never breaks\nReally.", s.blob(b"<main>x</main><script>nope()</script>", "text/html")),
        ] {
            println!("{} {people:.30}", s.made("opus-1", None, people, proof, old).0);
        }
    }
    story::Story::new(&hub, "tide-tables", &["opus-1"]);
    let one = story::Story::new(&hub, "museum", &["fable-1", "neon-4"]);
    let goal = one.wish("a page that shows when the tide comes in", 1, "done");
    one.made("neon-4", Some(goal), "Today’s tides\nYou can see them.", Value::Null, now() - 2 * story::HOUR);
    one.made("fable-1", Some(goal), "Any beach you like\nAlso the one behind your house.", json!({ "text": "400 beaches" }), now() - story::HOUR);
    for (who, people, more) in [
        ("neon-4", "It says how long you can swim", "<p>You can swim until 17:00."),
        ("fable-1", "Any beach, with one press", "<p>You can swim until 17:00.<p><button onclick=\"document.querySelector('h1').textContent = 'High tide at 15:05'\">Another beach</button>"),
    ] {
        one.shows(who, people, &format!("{TIDES}{more}"));
    }
    // The picture in the README.
    let sea = story::Story::new(&hub, "seaside", &["opus-1", "opus-2", "astra-1", "neon-1", "opus-3"]);
    let html = |page: &str| sea.blob(page.as_bytes(), "text/html");
    for (who, people, proof) in [
        ("neon-1", "It wakes you on the good days\nAnd lets you sleep on the others.", html(include_str!("morning.html"))),
        ("opus-2", "It opens before you blink\nYou said: “I have wet hands”.", json!({ "text": "0.2 s", "before": { "text": "3 s" } })),
        ("opus-3", "It knows when you can swim\nAt your beach, today and tomorrow.", html(include_str!("tide.html"))),
    ] {
        sea.made(who, None, people, proof, now() - 3 * story::HOUR);
    }
    sea.sql("INSERT INTO looks (person, since, at) VALUES ('ben', 0, ?1)", &[&(now() - 9 * story::HOUR)]);
    story::crowd(&hub, "crowd", 200, 1000);
    let app = router(hub).layer(Extension(Person(Some(story::ben()))));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("a free port");
    println!("http://127.0.0.1:{port}");
    // Ends by itself when it is told to, so that its directory goes too.
    let mut told = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a signal");
    tokio::select! {
        served = axum::serve(listener, app) => served.expect("a server"),
        _ = told.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
