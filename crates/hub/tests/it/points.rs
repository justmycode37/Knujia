//! What a message points at comes with it, as its writer sees it.

use super::world::{Agent, World};
use knujia_core::Hash;
use knujia_core::objects::NewObjects;
use serde_json::json;

const QUEUE: &str = "/// Gives the next one.\nfn next() -> u8 {\n    let a = 1;\n    a\n}\n\nfn stop() {}\n";

/// Ann and Ben, who both have this file.
fn two() -> (World, Agent, Agent) {
    let world = World::with(&[("src/queue.rs", QUEUE), ("src/work.rs", "fn next() {}\n\nfn go() {\n    next()\n}\n"), ("docs/a.md", "# A\n\nText\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.save();
    (world, ann, ben)
}

fn say(who: &mut Agent, to: &str, text: &str) -> String {
    who.ok("say", json!({ "to": to, "text": text }))["sent"].as_str().unwrap().into()
}

/// What Ben gets of something that Ann says, without the text itself.
fn gets(ann: &mut Agent, ben: &mut Agent, text: &str) -> String {
    say(ann, "ben", text);
    let news = ben.news();
    news.split_once(text).unwrap_or_else(|| panic!("{news}")).1.trim().into()
}

/// All that was understood: `said = path:first-last name`.
fn understood(world: &World) -> Vec<String> {
    world.column("SELECT said || ' = ' || path || ':' || first || '-' || last || ' ' || name FROM points ORDER BY said")
}

#[test]
fn whoever_is_addressed_gets_the_lines_that_were_pointed_at() {
    let (_world, mut ann, mut ben) = two();
    assert_eq!(gets(&mut ann, &mut ben, "Why is it 1 in queue.rs:3-4?"), "src/queue.rs:3-4:\n    let a = 1;\n    a");
    assert_eq!(gets(&mut ann, &mut ben, "stop() in src/queue.rs does nothing."), "src/queue.rs:7-7 stop:\nfn stop() {}");
    assert_eq!(gets(&mut ann, &mut ben, "See docs/a.md, all of it."), "");
}

#[test]
fn a_reader_sees_what_the_writer_saw_and_takes_it_over_with_the_command_it_is_told() {
    let (_world, mut ann, mut ben) = two();
    ann.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 2;"));
    let got = gets(&mut ann, &mut ben, "I'd do it like in queue.rs:2-5.");
    assert_eq!(got, "src/queue.rs:2-5, - yours, + theirs. To take it over: undo src/queue.rs --at ann:\n fn next() -> u8 {\n-    let a = 1;\n+    let a = 2;\n     a\n }");
    ben.ok("undo", json!({ "what": "src/queue.rs", "at": "ann" }));
    assert_eq!(ben.read("src/queue.rs"), ann.read("src/queue.rs"));
}

#[test]
fn save_is_only_promised_to_bring_what_it_brings() {
    let (_world, mut ann, mut ben) = two();
    ben.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 7;"));
    assert_eq!(gets(&mut ann, &mut ben, "Why queue.rs:3?"), "src/queue.rs:3-3, - yours, + theirs. You have changed this yourself:\n-    let a = 7;\n+    let a = 1;");
    ben.remove("src/queue.rs");
    assert_eq!(gets(&mut ann, &mut ben, "Why queue.rs:7?"), "src/queue.rs:7-7, which you have deleted:\nfn stop() {}");
}

#[test]
fn a_place_is_only_where_it_was_said_to_be() {
    let world = World::with(&[("README.md", "# A\n\nText\n"), ("Cargo.toml", "[package]\nname = 1\n"), ("src/queue.rs", QUEUE), ("src/work.rs", "fn next() {}\n"), ("src/long.rs", &"a\n".repeat(30))]);
    let mut ann = world.agent("ann");
    ann.save();
    for text in ["node_modules/foo/README.md:3", "/Users/x/other/Cargo.toml:2", "github.com/a/b/README.md:3", "stop() in work.rs is missing", "work.rs stop() is missing"] {
        say(&mut ann, "all", text);
        assert!(understood(&world).iter().all(|said| said.starts_with("work.rs = ")), "{text}: {:?}", understood(&world));
    }
    world.project.write(|tx| tx.run("DELETE FROM points", ()).map(drop)).unwrap();
    say(&mut ann, "all", "next() in queue.rs and next() in work.rs, README.md:1, and long.rs lines 10 to 20");
    assert_eq!(understood(&world), [
        "README.md:1 = README.md:1-1 ", "lines 10 to 20 = src/long.rs:10-20 ", "long.rs = src/long.rs:0-0 ",
        "next() = src/queue.rs:1-5 next", "next() = src/work.rs:1-1 next", "queue.rs = src/queue.rs:0-0 ", "work.rs = src/work.rs:0-0 ",
    ]);
}

#[test]
fn of_the_same_words_the_right_ones_are_meant() {
    let (world, mut ann, _ben) = two();
    say(&mut ann, "all", "next() is slow, but next() in work.rs is fine, and work.rs:1 too. See queue.rs line 3, work.rs line 3.");
    let which: Vec<String> = world.column("SELECT said || ' ' || which || ' ' || path FROM points WHERE first > 0 ORDER BY said, which");
    assert_eq!(which, ["line 3 0 src/queue.rs", "line 3 1 src/work.rs", "next() 1 src/work.rs", "work.rs:1 0 src/work.rs"]);
}

#[test]
fn what_nobody_may_say_nobody_shows_or_points_at() {
    let (world, mut ann, _ben) = two();
    let key = ["xoxp", "-", "48Tz1Qw6Yn3Hd5Jf9Gs2Vx7Lk0Mb4Rc8Pa1Ze6Uo"].concat();
    ann.write("run.log", &format!("It ran\ntoken {key}\n"));
    for (text, show) in [("Look", vec!["run.log"]), ("See run.log:2", vec![]), ("See run.log", vec![])] {
        let error = ann.fails("say", json!({ "to": "ben", "text": text, "show": show }));
        assert!(error.is("holds_a_key") && error.message.starts_with("run.log:2 ") && !error.message.contains(&key), "{text}: {error:?}");
    }
    // The line above it is nobody's secret, and neither is what everybody has already.
    say(&mut ann, "ben", "See run.log:1");
    let mut kim = world.person("kim");
    kim.write("old.log", &format!("{key}\n"));
    kim.land("A log of mine");
    world.settled();
    ann.save();
    say(&mut ann, "ben", "See old.log:1");
}

#[test]
fn of_something_wholly_different_the_reader_gets_what_was_meant() {
    let line = |who: &str, i: usize| format!("{who} {i} {}\n", "x".repeat(40));
    let text = |who: &str| (0..900).map(|i| line(who, i)).collect::<String>();
    let world = World::with(&[("b.rs", &text("old"))]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.write("b.rs", &text("ben"));
    ben.save();
    ann.write("b.rs", &text("ann"));
    let got = gets(&mut ann, &mut ben, "See b.rs:100-120.");
    let wanted = format!("b.rs:100-120, and yours has something else there. To take it over: undo b.rs --at ann:\n{}{}", line("ann", 99), line("ann", 100));
    assert!(got.starts_with(&wanted) && !got.contains("ben "), "{got}");
    // What doesn't fit is named as it was pointed at.
    ben.write("b.rs", &(0..900).map(|i| line(if i < 400 { "ben" } else { "old" }, i)).collect::<String>());
    let got = gets(&mut ann, &mut ben, "See b.rs:1-900.");
    assert!(got.contains("more lines: show M"), "{got}");
    let id = world.column("SELECT 'M' || max(id) FROM messages WHERE sender = 'ann'").remove(0);
    let all = ben.ok("show", json!({ "what": id }))["points_at"].as_str().unwrap().to_string();
    assert!(all.lines().last().unwrap().ends_with("more lines: show b.rs:1-900 --at ann"), "{all}");
}

/// Two files of so many lines without anything in common, and as many places in them as one message can name.
#[test]
fn one_message_holds_nobody_up() {
    let lines = |who: &str| (0..20_000).map(|i| format!("{who} {i}\n")).collect::<String>();
    let world = World::with(&[("b.rs", &lines("old"))]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.write("b.rs", &lines("ben"));
    ben.save();
    ann.write("b.rs", &lines("ann"));
    let places: Vec<String> = (1..=40).map(|i| format!("b.rs:{}-20000", i * 7)).collect();
    say(&mut ann, "ben", &places.join(" and "));
    // So long as one comparison takes, and not forty. The processor's time, as the computer may be busy.
    let time = |f: &mut dyn FnMut()| {
        let from = knujia_core::time::worked();
        f();
        (knujia_core::time::worked() - from).as_secs_f64()
    };
    let (theirs, yours) = (lines("ann"), lines("ben"));
    let one = time(&mut || _ = std::hint::black_box(knujia_core::diff::hunks(&knujia_core::diff::lines(theirs.as_bytes()), &knujia_core::diff::lines(yours.as_bytes()))));
    let mut news = String::new();
    let all = time(&mut || news = ben.news());
    assert!(news.contains("30 more places") && news.len() < 20_000, "{news}");
    assert!(all < 15.0 * one + 1.0, "{all} s, and comparing once takes {one} s");
}

#[test]
fn a_place_that_has_moved_or_is_gone_for_the_reader_says_so() {
    let (_world, mut ann, mut ben) = two();
    ben.write("src/queue.rs", &format!("// One.\n// Two.\n{QUEUE}"));
    assert_eq!(gets(&mut ann, &mut ben, "Look at queue.rs:7."), "src/queue.rs:7-7, in yours 9-9:\nfn stop() {}");
    ben.remove("src/queue.rs");
    assert_eq!(gets(&mut ann, &mut ben, "And queue.rs:7?"), "src/queue.rs:7-7, which you have deleted:\nfn stop() {}");
    ann.write("src/new.rs", "fn new() {}\n");
    assert_eq!(gets(&mut ann, &mut ben, "Use new() in new.rs."), "src/new.rs:1-1 new, which you don't have. To take it over: undo src/new.rs --at ann:\nfn new() {}");
    ben.ok("undo", json!({ "what": "src/new.rs", "at": "ann" }));
    assert_eq!(ben.read("src/new.rs"), "fn new() {}\n");
}

#[test]
fn what_landed_since_comes_with_save_as_the_reader_is_told() {
    let (world, mut ann, mut ben) = two();
    let _line = world.line();
    ann.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 2;"));
    say(&mut ann, "ben", "It is 2 now, queue.rs:3.");
    ann.land("Two");
    world.settled();
    let id = world.count("SELECT max(message) FROM points");
    let seen = ben.ok("show", json!({ "what": format!("M{id}") }));
    let told = seen["points_at"].as_str().unwrap();
    assert!(told.contains("It is on trunk: save brings it") || told == "src/queue.rs:3-3:\n    let a = 2;", "{told}");
    ben.save();
    assert!(ben.read("src/queue.rs").contains("let a = 2;"));
}

#[test]
fn only_what_is_there_is_a_place() {
    let (world, mut ann, _ben) = two();
    // Both files have next(), so nobody knows which one is meant. Of work.rs it is said.
    say(&mut ann, "ben", "next() is wrong, go() and stop() are fine. next() in work.rs, gone() in work.rs, other.rs:3, queue.rs:900, ../queue.rs:1, /etc/hosts.txt:1.");
    assert_eq!(understood(&world), ["go() = src/work.rs:3-5 go", "next() = src/work.rs:1-1 next", "stop() = src/queue.rs:7-7 stop", "work.rs = src/work.rs:0-0 "]);
}

#[test]
fn everybody_else_gets_only_the_text() {
    let (world, mut ann, mut ben) = two();
    let mut eve = world.agent("eve");
    eve.save();
    say(&mut ann, "all", "I am changing queue.rs:3-4.");
    let news = ben.news();
    assert!(news.contains("queue.rs:3-4") && !news.contains("let a"), "{news}");
    let id = say(&mut ann, "ben", "And queue.rs:3-4 again.");
    // Whoever wants to know asks.
    assert_eq!(eve.ok("show", json!({ "what": id }))["points_at"], "src/queue.rs:3-4:\n    let a = 1;\n    a");
}

#[test]
fn a_long_place_is_cut_and_says_where_the_rest_is() {
    let (_world, mut ann, mut ben) = two();
    let long: String = (0..400).map(|i| format!("// Line {i} of many lines.\n")).collect();
    ann.write("src/long.rs", &(long + &"x".repeat(100_000)));
    let id = say(&mut ann, "ben", "All of long.rs:1-500, please.");
    let news = ben.news();
    assert!(news.len() < 3_000 && news.contains(&format!("more lines: show {id}")), "{news}");
    let all = ben.ok("show", json!({ "what": id }))["points_at"].as_str().unwrap().len();
    assert!((10_000..30_000).contains(&all), "{all}");
}

#[test]
fn a_private_file_or_that_of_another_agent_is_no_place() {
    let (world, mut ann, _ben) = two();
    ann.write(".env", "KEY=1\n");
    say(&mut ann, "ben", "See .env:1, /tmp/p/.knujia/agents/ben/src/queue.rs:1 and /tmp/p/.knujia/agents/ann/src/work.rs:1.");
    assert_eq!(understood(&world), ["/tmp/p/.knujia/agents/ann/src/work.rs:1 = src/work.rs:1-1 "]);
}

#[test]
fn a_file_is_what_is_in_it_and_only_what_can_be_looked_at_is_shown() {
    let (_world, mut ann, mut ben) = two();
    let show = |file: &str| json!({ "to": "ben", "text": "Look", "show": [file] });
    ann.write("fake.png", "MZ\u{0}\u{1}");
    ann.write("run.log", "All is well\n");
    ann.write("net.html", "<main><script src='https://example.com/a.js'></script></main>");
    ann.write("page.html", "<main>Hello</main>");
    ann.write(".env", "KEY=1\n");
    for (file, code) in [("fake.png", "bad_file"), ("net.html", "bad_proof"), ("gone.png", "bad_proof"), (".env", "private"), ("../../etc/hosts", "bad_proof")] {
        let error = ann.fails("say", show(file));
        assert!(error.is(code), "{file}: {error:?}");
    }
    let many: Vec<String> = (0..11).map(|_| "run.log".into()).collect();
    assert!(ann.fails("say", json!({ "text": "Look", "show": many })).is("too_many"));
    for (file, kind) in [("run.log", "text/plain"), ("page.html", "text/html")] {
        let id = ann.ok("say", show(file))["sent"].clone();
        assert!(ben.news().contains(&format!("It shows {file}: show ")));
        assert_eq!(ben.ok("show", json!({ "what": id }))["files"][0]["type"], kind);
    }
}

#[test]
fn what_was_said_to_a_place_reaches_whoever_changes_it_later_and_only_once() {
    let (world, mut ann, mut ben) = two();
    say(&mut ann, "ben", "next() in queue.rs must stay quick.");
    say(&mut ann, "ben", "stop() in queue.rs is empty.");
    ben.news();
    let mut eve = world.agent("eve");
    eve.start("Two");
    eve.write("src/queue.rs", &format!("// Above.\n{}", QUEUE.replace("let a = 1;", "let a = 2;")));
    let news = eve.news();
    assert!(news.contains("You are changing next in src/queue.rs, and M") && news.contains("must stay quick") && !news.contains("is empty"), "{news}");
    eve.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 3;"));
    assert!(!eve.news().contains("You are changing"));
    // Ben has read it, and Ann has said it.
    for who in [&mut ann, &mut ben] {
        who.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 4;"));
        let news = who.news();
        assert!(!news.contains("You are changing"), "{news}");
    }
}

#[test]
fn a_page_gets_what_the_writer_saw_and_whether_it_is_still_so() {
    let (world, mut ann, _ben) = two();
    let _line = world.line();
    ann.write("run.log", "All is well\n");
    ann.write("src/new.rs", "fn new() {}\n");
    let id = ann.ok("say", json!({ "to": "ben", "text": "See queue.rs:3 and new.rs", "show": ["run.log"] }))["sent"].as_str().unwrap().parse().unwrap();
    let see = |n: usize| world.project.pointed(id, n).map(|p| (p.kind, String::from_utf8_lossy(&p.data).into_owned(), p.now));
    assert_eq!(see(1).unwrap(), ("text/plain", "let a = 1;\n".into(), ""));
    assert_eq!(see(0).unwrap(), ("text/plain", "All is well\n".into(), ""));
    assert_eq!(see(2).unwrap(), ("text/plain", "fn new() {}\n".into(), "This file is not in the project now."));
    assert!(see(3).unwrap_err().is("not_found"));
    ann.write("src/queue.rs", &QUEUE.replace("let a = 1;", "let a = 2;"));
    ann.land("Two");
    world.settled();
    assert_eq!(see(1).unwrap(), ("text/plain", "let a = 1;\n".into(), "It is different in the project now."));
}

#[test]
fn lines_out_of_their_file_begin_at_the_left() {
    let (world, mut ann, _ben) = two();
    ann.write("src/deep.rs", "fn deep() {\n    if a {\n\n        /* one\n           two */\n        b(1);\n    }\n}\n\tx();\n    y();\n");
    let id = ann.ok("say", json!({ "to": "ben", "text": "See deep.rs:2-7, deep.rs:3-6, deep.rs:3, deep.rs:9-10 and deep.rs:1-7" }))["sent"].as_str().unwrap().parse().unwrap();
    for (n, is) in ["if a {\n\n    /* one\n       two */\n    b(1);\n}\n", "\n/* one\n   two */\nb(1);\n", "\n", "\tx();\n    y();\n", "fn deep() {\n    if a {\n\n        /* one\n           two */\n        b(1);\n    }\n"].iter().enumerate() {
        let it = world.project.pointed(id, n).unwrap();
        let drawn: String = it.lines.iter().flat_map(|line| line.iter().map(|(_, text)| &**text).chain(["\n"])).collect();
        assert_eq!((&*String::from_utf8_lossy(&it.data), &*drawn), (*is, *is), "{n}");
    }
}

#[test]
fn what_was_shown_or_pointed_at_can_be_taken_out_for_good() {
    let (world, mut ann, mut ben) = two();
    let _line = world.line();
    let picture = b"\x89PNG, with a password on it".as_slice();
    let mut new = NewObjects::default();
    new.blobs.insert(Hash::of(picture), picture.into());
    world.project.write(|tx| tx.put(&tx.pack(new)?)).unwrap();
    ann.write("src/keys.rs", "\n\nconst KEY: &str = \"hunter2\";\n");
    let shot = format!("shot.png@{}", Hash::of(picture));
    let id = ann.ok("say", json!({ "to": "ben", "text": "See keys.rs:3", "show": [shot] }))["sent"].as_str().unwrap().parse().unwrap();
    ann.write("src/keys.rs", "");
    ann.save();
    for path in ["src/keys.rs", "shot.png"] {
        world.person("eva").ok("forget", json!({ "path": path, "for_good": true }));
    }
    for n in 0..2 {
        let it = world.project.pointed(id, n).unwrap();
        assert_eq!((it.kind, &*it.data), ("text/plain", b"eva has taken out for good what was here.\n".as_slice()));
    }
    let told = format!("{} {}", ben.news(), ben.ok("show", json!({ "what": "M1" })));
    assert!(told.contains("See keys.rs:3") && !told.contains("hunter2") && !told.contains("image/png"), "{told}");
}
