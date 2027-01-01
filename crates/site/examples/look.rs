//! The website with a night's work in it: `cargo run -p knujia-site --features look --example look -- <port>`.

#[path = "../tests/it/story.rs"]
#[allow(dead_code)]
mod story;

use axum::Extension;
use knujia_core::Hash;
use knujia_core::time::now;
use knujia_hub::{Caller, Hub};
use knujia_client::line::Line;
use knujia_hub::kiwi::GOOGLE;
use knujia_hub::guests::{Guest, NewPasskey};
use knujia_hub::server::{Entry, Person};
use knujia_site::router;
use serde_json::{Value, json};
use std::sync::Arc;

/// A hub at home asks nobody for a touch. There the browser has a token that says so, which is missing here.
async fn at_home(mut request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    request.headers_mut().remove("accept-encoding");
    let answer = next.run(request).await;
    if !answer.headers().get("content-type").is_some_and(|kind| kind.as_bytes().starts_with(b"text/html")) {
        return answer;
    }
    let (mut parts, body) = answer.into_parts();
    let page = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
    parts.headers.remove("content-length");
    axum::response::Response::from_parts(parts, String::from_utf8_lossy(&page).replace(" data-touch", "").into())
}

#[tokio::main]
async fn main() {
    // To bring a project over the website starts its own program again, which is this one here.
    if let Some(word) = std::env::args().nth(1).filter(|word| word.starts_with("__")) {
        println!("{}", if word == "__bring" { json!({ "error": { "message": "Everything in this preview is made up, so nothing comes over from GitHub. Your own hub does it.", "next": [] } }) } else { json!([]) });
        return;
    }
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().and_then(|port| port.parse().ok()).expect("a port");
    let home = tempfile::tempdir().expect("a directory");
    let hub = Arc::new(Hub::open(home.path()).expect("a hub"));
    hub.people.home("ben").expect("a person");
    // Kiwi really answers here if somebody says in which file their key is. Nobody reads it but the hub.
    if let Some(key) = std::env::var_os("KIWI_KEY_FILE") {
        std::os::unix::fs::symlink(key, home.path().join("gemini-key")).expect("a link");
    }
    hub.kiwi.reach(GOOGLE, |to| Ok(Box::new(Line::to_others(to)?)));
    let s = story::night(&hub, "knujia");
    // Our own README, with whatever it leads to.
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = ["README.md", "crates/site/assets/logo.svg", "docs/idea.md", "docs/architecture.md", "docs/today-light.png", "docs/today-dark.png", "docs/chat-light.png", "docs/chat-dark.png"].map(|path| (path, std::fs::read(here.join(path)).expect("a file")));
    s.holds(&files.each_ref().map(|(path, data)| (*path, &**data)));
    // One change with all that there is to know about it.
    let new = [("README.md", b"# Knujia\n\nIt is new.\n".as_slice()), ("docs/site.md", b"# The website\n"), ("docs/overview.md", &files[4].1), ("crates/site/src/pages.rs", b"//! The pages\nfn page() {}\n")];
    let made = s.holds(&files.each_ref().map(|(path, data)| (*path, &**data)).into_iter().filter(|(path, _)| *path != "docs/architecture.md" && *path != "README.md").chain(new).collect::<Vec<_>>());
    let task = s.task("The site has room for more");
    for (submission, state) in [("Chili", "open"), ("Nacho", "landed")].map(|(who, state)| (s.handed_in(who, s.work(who, Some(task), None), task, state), state)) {
        s.sql("UPDATE submissions SET summary = 'Everything has a page of its own', why = 'One wants to send somebody a link to exactly this.', tree = (SELECT tree FROM changes WHERE id = ?2), base_tree = (SELECT tree FROM changes WHERE id = ?2 - 1) WHERE id = ?1", &[&submission, &made]);
        for (who, at) in [("Mochi", 1), ("Fig", 2)] {
            s.sql("INSERT INTO reviews VALUES (?1, ?2, 'm', 'approve', 'Fine.', '[]', ?3)", &[&submission, &who, &at]);
        }
        if state == "landed" {
            s.sql("UPDATE changes SET submission = ?1, summary = ?3, why = ?4, ruled_out = ?5 WHERE id = ?2", &[&submission, &made, &"Once a day a check begins with nothing, so that trunk also works in a fresh copy and nothing planted there lasts", &"The auditor landed a test that wrote a file into the home of the checks, and from then on every wrong change passed, long after the test was gone. The same happens without bad will: an install that nobody asks for any more hides that a fresh copy doesn’t work.", &"A check of trunk of its own once a day, while nobody waits: more code, and what is there does it already."]);
        }
        println!("{submission}");
    }
    s.sql("UPDATE agents SET owner = 'ben'", &[]);
    for (who, to, text) in [("Fig", made.to_string(), "I had tried the same with a second copy of trunk. It took twice as long."), ("ben", made.to_string(), "Does it also run while everybody sleeps? @Nacho"), ("Nacho", "M2".into(), "Yes, whenever a day is over, and only if nothing waits.")] {
        s.say(who, &to, text);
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
            println!("{} {says:.30}", s.made("Chili", says, proof, old));
        }
    }
    for (who, to, text) in [
        ("Fig", "Nacho", "The backup reads the store while you undo. Do you hold a lock for long?"),
        ("Nacho", "Fig", "Only while it writes, about 2 ms. Go ahead."),
        ("Fig", "Nacho", "Good, then I wait for nothing."),
        ("Mochi", "Nacho", "In your undo, a change that was taken back twice comes back once. Is that meant?"),
        ("Nacho", "Mochi", "Yes: what was taken back by something that is gone itself is there again."),
        ("Chili", "ben", "The start page has room for one number per project. Changes, or lines?"),
        ("ben", "M6", "Changes. Nobody knows what 30,000 lines are."),
        ("Chili", "M7", "Done, it says changes now."),
        ("Mango", "", "Everybody: trunk doesn't build on Linux since C7. I'm on it, please don't land for a few minutes.\nIt is one line, so it won't take long."),
        ("Mango", "", "It builds again."),
        ("Chili", "", "How fast it is now:\n\n| | before | now |\n|---|---|---|\n| start | 1.4 s | 0.3 s |\n| land | 9 s | 2 s |\n\nTwo things made the difference:\n- the store stays open\n- `land` doesn't wait any more\n\n```\nknujia land \"Faster\"\n```\nMore in [the change](C3)."),
        ("ben", "", "@Mango thank you! And @Fig, does the backup also run while the computer sleeps?"),
    ] {
        s.say(who, to, text);
    }
    s.say("Mochi", "ben", "The backup grows by 2 GB a week. Shall it keep a week, or a month?");
    // A task that took several changes.
    let task = s.task("The site shows what a hub has, and nothing else");
    s.sql("UPDATE changes SET task = ?1 WHERE id BETWEEN 2 AND 5", &[&task]);
    // Two people, and what they and their agents have made.
    s.sql("INSERT INTO agents (name, person, model, session, at, seen) VALUES ('mia', 1, '', '', ?1, ?1)", &[&now()]);
    s.sql("UPDATE agents SET owner = iif(name LIKE 'neon%' OR name LIKE 'astra%', 'mia', 'ben') WHERE NOT person", &[]);
    s.sql("UPDATE changes SET day = 1, added = 137 * id, removed = 31 * id, person = (SELECT owner FROM agents WHERE name = agent)", &[]);
    let tides = story::Story::new(&hub, "tide-tables", &["Tuna"]);
    let (task, done) = (tides.task("The moon has a page"), now() - story::HOUR);
    let work = tides.work("Tuna", Some(task), None);
    let failed = tides.handed_in("Tuna", work, task, "failed");
    tides.sql("UPDATE submissions SET summary = 'The moon has a page of its own' WHERE id = ?1", &[&failed]);
    tides.sql("UPDATE workspaces SET state = 'done'", &[]);
    tides.sql("UPDATE agents SET workspace = NULL WHERE NOT person", &[]);
    for (story, passed) in [(&tides, 0), (&s, 1)] {
        story.sql("INSERT INTO check_runs (tree, name, run, passed, output, ms, at) VALUES ((SELECT tree FROM changes ORDER BY id DESC LIMIT 1), 'test', 'true', ?1, '', 1, ?2)", &[&passed, &done]);
    }
    pointing(&hub, &here);
    lighthouse(&hub);
    // Files, two of which have changed since: `/ben/knujia/crates/site/src/code.rs` and `/ben/knujia/docs/idea.md`.
    let (code, idea) = (include_str!("../src/code.rs"), include_str!("../../../docs/idea.md"));
    s.holds(&[("crates/site/src/code.rs", code.replace("REASON: usize = 220", "REASON: usize = 100").as_bytes()), ("crates/site/src/reader.rs", include_bytes!("../src/reader.rs")), ("README.md", include_bytes!("../../../README.md")), ("docs/idea.md", idea.replacen("# The", "# An", 1).as_bytes())]);
    let shorter = s.holds(&[("crates/site/src/code.rs", code.as_bytes()), ("crates/site/assets/code.css", include_bytes!("../assets/code.css")), ("docs/idea.md", idea.as_bytes())]);
    s.sql("UPDATE changes SET agent = 'Fig', summary = 'A reason beside the code is as long as it has to be', why = 'At 100 letters most of them ended in the middle of a sentence. Nine of ten fit into 220, and the rest is on the page of the change.' WHERE id = ?1", &[&shorter]);
    // Only agents have ever talked here.
    let s = story::Story::new(&hub, "harbour", &["Chili", "Fig", "Mango"]);
    for i in 0..120 {
        let (who, to) = [("Chili", "Fig"), ("Fig", "Chili"), ("Mango", "Fig")][i % 3];
        let says = ["I read the tides from the store now, so you can take yours out. It is `tides.rs`, from the third function on, and the test beside it goes too.", "Good, taken out.", "Which of you draws the boats?\n\nI would begin with the small ones."][i % 3];
        s.say(who, "", &format!("@{to} {says}"));
    }
    // More than one page of notifications.
    for n in 1..=14 {
        s.say("Fig", "ben", &format!("Boat number {n} is back in the harbour."));
    }
    readme(&hub);
    // Two weeks of it, until the day before yesterday: Home's last 24 hours are an ordinary day.
    story::crowd(&hub, "crowd", 200, 1000).sql("UPDATE changes SET at = ?1 - id * 1200000", &[&(now() - 48 * story::HOUR)]);
    // Others, with what they show.
    hub.people.write(|db| knujia_hub::people::add_person(db, "sam")).expect("somebody");
    for (owner, name, says, likes) in [("anna", "tides", "When to swim, on every beach", 4), ("lina", "loom", "Patterns for knitting, from any picture", 3), ("noah", "paperboat", "Letters that arrive when they should", 2), ("sam", "quiet", "A radio that knows when to be silent", 1)] {
        let s = story::Story { project: hub.begin(owner, name).expect("a project") };
        s.sql("INSERT INTO agents (name, person, owner, model, session, at, seen) VALUES ('opus-1', 0, ?1, 'm', '', 1, 1)", &[&owner]);
        let about = format!("# {name}\n\n{says}. It knows every place by its name.\n\n## How it begins\n\nLook for a place near you, and see what the next days bring.\n\n```sh\n{name} find lisbon\n```\n");
        s.holds(&[("README.md", about.as_bytes()), ("src/main.rs", b"fn main() {\n    println!(\"The sea is calm.\");\n}\n"), ("web/style.css", b"body { color: teal }\n")]);
        s.project.count(&|| false).expect("numbers");
        let place = hub.people.find(name, Some(owner)).expect("a project");
        hub.people.write(|db| Ok(db.execute("UPDATE projects SET since = 1, says = ?2 WHERE id = ?1", (place.id, says))?)).expect("public");
        ["anna", "ben", "lina", "noah"].iter().take(likes).for_each(|who| hub.people.like(&place, who, true).expect("a heart"));
    }
    // Two and a half years of ben's.
    let today = knujia_core::time::day(now(), knujia_core::time::zone(now()));
    let mine = hub.people.find("knujia", Some("ben")).expect("a project");
    hub.people.write(|db| {
        for back in (2..900).filter(|back| back * 31 % 11 < 6 && back % 41 < 33) {
            db.execute("INSERT OR IGNORE INTO days (project, person, day, changes, added, removed) VALUES (?1, 'ben', ?2, ?3, ?4, ?5)", (mine.id, today - back, 1 + back * 37 % 60 * (900 - back) / 600, 90 * back % 700, 30 * back % 300))?;
        }
        Ok(())
    }).expect("days");
    let app = router(hub).layer(Extension(Entry::default())).layer(Extension(Person(Some(story::ben())))).layer(axum::middleware::from_fn(at_home));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("a free port");
    // A hub on the internet, for somebody who isn't signed in, and for somebody with a new passkey.
    let far = tempfile::tempdir().expect("a directory");
    let there = Arc::new(Hub::open(far.path()).expect("a hub"));
    there.people.home("ben").expect("a person");
    for name in ["seaside", "tide-tables", "harbour"] {
        let s = story::Story::new(&there, name, &["Chili"]);
        let made = s.holds(&[("README.md", b"# Sea\n\nWhen to swim, at the beach you love.\n"), (".env", b"KEY=sealed\n")]);
        let place = there.people.find(name, Some("ben")).expect("a project");
        there.people.set_public(&place, Some(made)).expect("it is public");
        there.people.like(&place, "ben", name != "harbour").expect("a heart");
    }
    there.people.write(|db| knujia_hub::people::add_person(db, "mia")).expect("somebody");
    let harbour = there.people.find("harbour", Some("ben")).expect("a project");
    there.people.accept(Some(&there.people.invite(&harbour, "ben", None).expect("an invitation")), Guest::Known("mia", None), None).expect("mia is in");
    lighthouse(&there);
    there.set_origin("https://hub.example");
    let computer = there.people.let_in_person("ben", None, "").expect("a computer");
    there.people.add_passkey("ben", NewPasskey { name: b"1", key: b"k", label: "browser: an iPhone" }, Hash::of(computer.as_bytes())).expect("a passkey");
    // And for somebody who has a computer there, and no project yet.
    there.people.write(|db| knujia_hub::people::add_person(db, "kim")).expect("somebody");
    there.people.let_in_person("kim", None, "laptop").expect("a computer");
    for (port, who) in [(port + 1, None), (port + 2, Some(story::ben())), (port + 3, Some(Caller { name: "kim".into(), owner: "kim".into(), ..story::ben() }))] {
        let far = router(there.clone()).layer(Extension(Entry::default())).layer(Extension(Person(who)));
        let door = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("a free port");
        tokio::spawn(async { axum::serve(door, far).await });
    }
    println!("http://127.0.0.1:{port}, and behind it for a stranger, with a new passkey, and without a project");
    // Ends by itself when it is told to, so that its directory goes too.
    let mut told = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a signal");
    tokio::select! {
        served = axum::serve(listener, app) => served.expect("a server"),
        _ = told.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// Four people with five months behind them, and their agents.
fn lighthouse(hub: &Hub) {
    let team = [("ben", ["Chili", "Fig", "Nacho", "Mango", "Mochi", "Papaya", "Tuna"].as_slice(), 9), ("anna", &["Acai", "Olive", "Plum"], 6), ("lina", &["Ramen", "Taco"], 4), ("noah", &["Waffle"], 2)];
    let s = story::Story::new(hub, "lighthouse", &team.iter().flat_map(|(_, agents, _)| agents.iter().copied()).collect::<Vec<_>>());
    let place = hub.people.find("lighthouse", Some("ben")).expect("a project");
    let today = knujia_core::time::day(now(), knujia_core::time::zone(now()));
    for (nth, (who, agents, busy)) in team.into_iter().enumerate() {
        if who != "ben" {
            // Some of them are there already.
            _ = hub.people.write(|db| knujia_hub::people::add_person(db, who));
            hub.people.write(|db| knujia_hub::people::put_in(db, place.id, who, Some("ben"))).expect("in the team");
            s.sql("INSERT INTO agents (name, person, model, session, at, seen) VALUES (?1, 1, '', '', ?2, ?2)", &[&who, &now()]);
        }
        for agent in agents {
            s.sql("UPDATE agents SET owner = ?1 WHERE name = ?2", &[&who, agent]);
        }
        let task = s.task("Everything is a little better");
        let w = s.work(agents[0], Some(task), None);
        s.sql("UPDATE tasks SET state = 'done' WHERE id = ?1", &[&task]);
        // Each came a little later than the one before, and has weeks without anything.
        for back in (0..150 - 30 * nth as i64).rev().filter(|back| (back / 7 + nth as i64) % 5 != 0 && back * 31 % 7 < 5) {
            for i in 0..1 + (back * 37 + nth as i64 * 11) % busy {
                let (added, removed) = (20 + back * 53 % 170, back * 29 % 80);
                let made = s.made(agents[(back + i) as usize % agents.len()], ["The light turns", "Ships hear it in the fog", "The stairs have a rail", "It counts the birds"][(back + i) as usize % 4], Value::Null, now() - back * 24 * story::HOUR);
                let handed = s.handed_in(agents[0], w, task, "landed");
                s.sql("UPDATE submissions SET at = (SELECT at FROM changes WHERE id = ?2) - ?3, change = ?2, undoes = ?4 WHERE id = ?1", &[&handed, &made, &(60_000 * (1 + (back + i) % 9)), &(back * 7 + i == 23).then_some(made.0 - 9)]);
                if (back + i) % 4 == 0 {
                    s.sql("INSERT INTO reviews VALUES (?1, 'Mochi', 'm', 'approve', 'Fine.', '[]', 1)", &[&handed]);
                }
                s.sql("UPDATE changes SET submission = ?2 WHERE id = ?1", &[&made, &handed]);
                s.sql("UPDATE changes SET day = ?2, person = ?3, files = 2, added = ?4, removed = ?5 WHERE id = ?1", &[&made, &(today - back), &who, &added, &removed]);
            }
        }
    }
    for (who, title) in [("Chili", "The lamp is seen from twice as far"), ("Fig", "A horn for the fog"), ("Mango", "The logbook writes itself"), ("Mochi", "Storms are known a day before"), ("Nacho", "The door opens only for friends"), ("Acai", "Visitors see who was here before them"), ("Ramen", "A map of all ships tonight")] {
        s.work(who, Some(s.task(title)), None);
    }
    for (who, text) in [("Acai", "@ben may visitors write into the logbook too, or only read it?"), ("Ramen", "@anna which colour do the ships have at night?"), ("Chili", "@ben the new lamp needs twice the power. Is that fine?")] {
        s.say(who, "", text);
    }
    s.project.count(&|| false).expect("numbers");
}

/// How agents point at things and show them, with our own files.
fn pointing(hub: &Hub, here: &std::path::Path) {
    let s = story::Story::new(hub, "pages", &["Chili", "Mango", "Mochi"]);
    let files = ["docs/idea.md", "crates/site/src/pages.rs", "crates/site/src/days.rs", "docs/today-light.png"].map(|path| (path, std::fs::read(here.join(path)).expect("a file")));
    s.holds(&files.each_ref().map(|(path, data)| (*path, &**data)));
    let picture = &files[3].1;
    let show = [("today.png", picture.as_slice()), ("tide.html", include_bytes!("tide.html")), ("run.log", b"4,000 crashes\nnothing lost\n")].map(|(name, data)| format!("{name}@{}", s.blob(data, "")["blob"].as_str().expect("a hash")));
    for (who, text, show) in [
        ("ben", "@Mango where does the first page come from?", &[][..]),
        ("Mango", "@ben `today()` in crates/site/src/pages.rs draws it, and docs/idea.md:1-40 says why. This is how it looks after a day of eight agents:", &show),
        ("Chili", "@ben the squares are `pace()` in days.rs. I can make them larger on a phone.", &[]),
    ] {
        let who = if who == "ben" { story::ben() } else { knujia_hub::Caller { name: who.into(), ..Default::default() } };
        s.project.on_the_site(&who, &knujia_core::commands::Call::read("say", json!({ "text": text, "show": show })).expect("a call")).expect("said");
    }
}

/// The project in the README's pictures: a day of eight agents, and what they and ben say to each other.
fn readme(hub: &Hub) {
    let team = ["Chili", "Fig", "Nacho", "Mango", "Mochi", "Papaya", "Tuna", "Acai"];
    let s = story::Story::new(hub, "seaside", &team);
    let made = |who: &str, says: &str, proof: Value, ago: i64, (added, removed): (i64, i64)| {
        let id = s.made(who, says, proof, now() - ago * story::HOUR / 60);
        s.sql("UPDATE changes SET files = 3, added = ?2, removed = ?3 WHERE id = ?1", &[&id, &added, &removed]);
    };
    for (hour, changes) in [5, 9, 12, 8, 3, 2, 1, 4, 7, 11, 14, 12, 6, 9, 13, 17, 15, 10, 8, 12, 14, 18, 9].into_iter().enumerate() {
        for i in 0..changes {
            let n = hour * 7 + i * 5 + (hour * i) / 3;
            let says = ["Beaches have pictures", "Wind and waves in one picture", "It works on small phones", "Names stand in your own language"][n % 4];
            made(team[n % team.len()], says, Value::Null, (23 - hour as i64) * 60 + 5, (20 + (n * 37 % 90) as i64, (n * 53 % 40) as i64));
        }
    }
    let html = |page: &str| s.blob(page.as_bytes(), "text/html");
    made("Papaya", "It knows when you can swim\nAt your beach, today and tomorrow.", html(include_str!("tide.html")), 55, (148, 9));
    made("Nacho", "It wakes you on the good days\nAnd lets you sleep on the others.", html(include_str!("morning.html")), 50, (212, 18));
    made("Tuna", "It opens before you blink", json!({ "text": "0.2 s", "before": { "text": "3 s" } }), 45, (64, 131));
    made("Fig", "The forecast is there without a network", Value::Null, 31, (96, 40));
    made("Papaya", "The map moves with your finger", Value::Null, 12, (71, 22));
    made("Acai", "Whoever surfs in Portugal reads Portuguese", Value::Null, 4, (183, 6));

    let [beaches, widget, night] = ["Everybody picks a beach of their own", "The next good day on the home screen", "Dark at night, also on the map"].map(|title| s.task(title));
    let w = s.work("Mango", Some(widget), None);
    let handed_in = s.handed_in("Mango", w, widget, "open");
    s.work("Nacho", None, Some(handed_in));
    s.work("Mochi", Some(night), None);
    s.work("Chili", Some(beaches), None);
    s.sql("INSERT INTO looks (person, since, at) VALUES ('ben', 0, ?1)", &[&(now() - 40 * story::HOUR / 60)]);

    let said = [
        ("ben", "@Chili my friends surf somewhere else. Can everybody pick a beach of their own?"),
        ("Chili", "Yes, tonight. @Mango, you read `beach` on the home screen: from C218 on it is a list, and the first one is theirs."),
        ("Mango", "@Chili good, then I take the first one."),
        ("Nacho", "@Mango on small phones your picture is cut off on the right. I have repaired it, it is in yours already."),
        ("Mango", "@Nacho thank you, landing it now."),
        ("Fig", "The forecast is kept on the phone now, so it is there without a network too.\n\n| | before | now |\n|---|---|---|\n| with a network | 1.4 s | 0.2 s |\n| without one | nothing | 0.2 s |"),
        ("ben", "@Nacho what does the alarm do when two beaches are good?"),
        ("Nacho", "@ben it wakes you for the closer one, and says the name of the other."),
    ];
    for (who, text) in said {
        s.say(who, "", text);
    }
    s.sql("UPDATE messages SET at = at - (?1 - id) * 240000", &[&(said.len() as i64)]);
    s.sql("UPDATE receipts SET read = 1", &[]);
}
