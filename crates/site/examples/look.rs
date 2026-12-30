//! The website with a night's work in it: `cargo run -p knujia-site --example look -- <port>`.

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
            ("It survives a crash at any moment\nYou said: “it must never lose anything”.", json!("4,000 crashes, nothing lost")),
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
    one.made("fable-1", Some(goal), "Any beach you like\nAlso the one behind your house.", json!("400 beaches"), now() - story::HOUR);
    story::crowd(&hub, "crowd", 200, 1000);
    let app = router(hub).layer(Extension(Person(Some(story::ben()))));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("a free port");
    println!("http://127.0.0.1:{port}");
    axum::serve(listener, app).await.expect("a server");
}
