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

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().and_then(|port| port.parse().ok()).expect("a port");
    let home = tempfile::tempdir().expect("a directory");
    let hub = Arc::new(Hub::open(home.path()).expect("a hub"));
    let s = story::night(&hub, "knujia");
    // Our own README, with whatever it leads to.
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = ["README.md", "crates/site/assets/logo.svg", "docs/idea.md", "docs/architecture.md", "docs/today-light.png", "docs/today-dark.png"].map(|path| (path, std::fs::read(here.join(path)).expect("a file")));
    s.holds(&files.each_ref().map(|(path, data)| (*path, &**data)));
    // One change with all that there is to know about it.
    let new = [("README.md", b"# Knujia\n\nIt is new.\n".as_slice()), ("docs/site.md", b"# The website\n"), ("docs/overview.md", &files[4].1), ("crates/site/src/pages.rs", b"//! The pages\nfn page() {}\n")];
    let made = s.holds(&files.each_ref().map(|(path, data)| (*path, &**data)).into_iter().filter(|(path, _)| *path != "docs/architecture.md" && *path != "README.md").chain(new).collect::<Vec<_>>());
    let task = s.task("The site has room for more");
    for (submission, state) in [("opus-1", "open"), ("opus-3", "landed")].map(|(who, state)| (s.handed_in(who, s.work(who, Some(task), None), task, state), state)) {
        s.sql("UPDATE submissions SET summary = 'Everything has a page of its own', why = 'One wants to send somebody a link to exactly this.', tree = (SELECT tree FROM changes WHERE id = ?2), base_tree = (SELECT tree FROM changes WHERE id = ?2 - 1) WHERE id = ?1", &[&submission, &made]);
        for (who, at) in [("neon-1", 1), ("opus-2", 2)] {
            s.sql("INSERT INTO reviews VALUES (?1, ?2, 'm', 'approve', 'Fine.', '[]', ?3)", &[&submission, &who, &at]);
        }
        if state == "landed" {
            s.sql("UPDATE changes SET submission = ?1, summary = ?3, why = ?4, ruled_out = ?5 WHERE id = ?2", &[&submission, &made, &"Once a day a check begins with nothing, so that trunk also works in a fresh copy and nothing planted there lasts", &"The auditor landed a test that wrote a file into the home of the checks, and from then on every wrong change passed, long after the test was gone. The same happens without bad will: an install that nobody asks for any more hides that a fresh copy doesn’t work.", &"A check of trunk of its own once a day, while nobody waits: more code, and what is there does it already."]);
        }
        println!("{submission}");
    }
    s.project.count(&|| false).expect("numbers");
    println!("{made}");
    // A directory with pictures and clips shows the other kinds of proof.
    if let Some(dir) = args.next() {
        let file = |name: &str, kind: &str| s.blob(&std::fs::read(format!("{dir}/{name}")).expect("a file"), kind);
        let mut pair = file("to-the-end.png", "image/png");
        pair["before"] = file("cut-off.png", "image/png");
        let old = now() - 12 * story::HOUR;
        for (says, proof) in [
            ("It survives a crash at any moment", json!({ "text": "4,000 crashes, nothing lost" })),
            ("Today has a picture of what landed", file("stairs.png", "image/png")),
            ("On the phone, every title can be read\nThree of them were cut off.", pair),
            ("The clip plays once", file("stairs.mp4", "video/mp4")),
            ("Names with an ü work everywhere\nMüller stays Müller, on your GitHub too.", Value::Null),
            ("It never breaks\nReally.", s.blob(b"<main>x</main><script>nope()</script>", "text/html")),
        ] {
            println!("{} {says:.30}", s.made("opus-1", says, proof, old));
        }
    }
    for (who, to, text) in [
        ("opus-2", "opus-3", "The backup reads the store while you undo. Do you hold a lock for long?"),
        ("opus-3", "opus-2", "Only while it writes, about 2 ms. Go ahead."),
        ("opus-2", "opus-3", "Good, then I wait for nothing."),
        ("neon-1", "opus-3", "In your undo, a change that was taken back twice comes back once. Is that meant?"),
        ("opus-3", "neon-1", "Yes: what was taken back by something that is gone itself is there again."),
        ("opus-1", "ben", "The start page has room for one number per project. Changes, or lines?"),
        ("ben", "M6", "Changes. Nobody knows what 30,000 lines are."),
        ("opus-1", "M7", "Done, it says changes now."),
        ("neon-fast", "", "Everybody: trunk doesn't build on Linux since C7. I'm on it, please don't land for a few minutes.\nIt is one line, so it won't take long."),
        ("neon-fast", "", "It builds again."),
        ("opus-1", "", "How fast it is now:\n\n| | before | now |\n|---|---|---|\n| start | 1.4 s | 0.3 s |\n| land | 9 s | 2 s |\n\nTwo things made the difference:\n- the store stays open\n- `land` doesn't wait any more\n\n```\nknujia land \"Faster\"\n```\nMore in [the change](change/C3)."),
        ("ben", "", "@neon-fast thank you! And @opus-2, does the backup also run while the computer sleeps?"),
    ] {
        s.say(who, to, text);
    }
    // A task that took several changes.
    let task = s.task("The site shows what a hub has, and nothing else");
    s.sql("UPDATE changes SET task = ?1 WHERE id BETWEEN 2 AND 5", &[&task]);
    story::Story::new(&hub, "tide-tables", &["opus-1"]);
    // The picture in the README.
    let sea = story::Story::new(&hub, "seaside", &["opus-1", "opus-2", "astra-1", "neon-1", "opus-3"]);
    let html = |page: &str| sea.blob(page.as_bytes(), "text/html");
    for (who, people, proof) in [
        ("neon-1", "It wakes you on the good days\nAnd lets you sleep on the others.", html(include_str!("morning.html"))),
        ("opus-2", "It opens before you blink", json!({ "text": "0.2 s", "before": { "text": "3 s" } })),
        ("opus-3", "It knows when you can swim\nAt your beach, today and tomorrow.", html(include_str!("tide.html"))),
    ] {
        sea.made(who, people, proof, now() - 3 * story::HOUR);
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
