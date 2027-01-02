//! What must go is gone: from every version, and from every file that the hub has.

use super::mirror::{came, git};
use super::storm::{Dice, storms};
use super::world::{Agent, World};
use crate::forget;
use knujia_core::Hash;
use knujia_core::commands::Forget;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{FileRef, Kind, find};
use knujia_core::sealed::{Keys, in_the_open};
use knujia_core::time::now;
use serde_json::{Value, json};
use std::path::Path;

/// It doesn't get smaller when it is packed, so whatever has it has it word for word.
const WORD: &str = "wq7Zk2Vn9Tb4Lx8RpY3sHd6JfC5mGa1EuQoWiKtBzXrNvMcPlDyShFgUjA0eIqOw";

fn has(dir: &Path, word: &str) -> Vec<String> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(has(&path, word));
        } else if std::fs::read(&path).unwrap().windows(word.len()).any(|part| part == word.as_bytes()) {
            found.push(path.display().to_string());
        }
    }
    found
}

fn forgets(world: &World, for_good: bool) -> Value {
    world.person("eva").ok("forget", json!({ "path": "new.txt", "for_good": for_good }))
}

/// The word has landed in old.txt, which is called new.txt now and holds something else.
fn leaked() -> World {
    let world = World::with(&[("a.txt", "1\n2\n3\n")]);
    let mut ann = world.agent("ann");
    ann.start("Settings");
    ann.write("old.txt", WORD);
    ann.land("Settings");
    ann.start("Move them");
    ann.remove("old.txt");
    ann.write("new.txt", WORD);
    ann.land("Move them");
    ann.start("Without it");
    ann.write("new.txt", "nothing\n");
    ann.land("Without it");
    world
}

/// Where a text is in the database.
fn rows(world: &World, text: &str) -> Vec<String> {
    let mut found = vec![];
    for table in world.column("SELECT name FROM sqlite_master WHERE type = 'table'") {
        for column in world.column(&format!("SELECT name FROM pragma_table_info('{table}')")) {
            if world.count(&format!("SELECT count(*) FROM \"{table}\" WHERE instr(CAST(\"{column}\" AS BLOB), CAST('{text}' AS BLOB)) > 0")) > 0 {
                found.push(format!("{table}.{column}"));
            }
        }
    }
    found
}

#[test]
fn what_a_check_has_printed_goes_too() {
    let world = World::with(&[("new.txt", "none\n"), ("other.txt", "1\n")]);
    world.check("cat new.txt other.txt; test ! -e bad.txt");
    let _line = world.line();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    // Before there is anything to hide.
    ben.start("Something else");
    ben.write("bad.txt", "1\n");
    ben.write("other.txt", "nothing secret\n");
    ben.land("Something else");
    world.settled();
    ann.start("Settings");
    ann.write("new.txt", "my secret word\n");
    ann.land("Settings");
    world.settled();
    ann.start("More");
    ann.write("bad.txt", "1\n");
    ann.land("More");
    world.settled();
    ann.remove("bad.txt");
    ann.write("new.txt", "nothing\n");
    ann.land("Without it");
    world.settled();
    assert!(rows(&world, "my secret word").contains(&"check_runs.output".to_string()), "{:?}", rows(&world, "my secret word"));
    world.person("eva").ok("forget", json!({ "path": "new.txt", "for_good": true }));
    assert_eq!(rows(&world, "my secret word"), Vec::<String>::new());
    assert!(ann.ok("show", json!({ "what": "S3" })).to_string().contains("What was printed here is gone"));
    assert_eq!(rows(&world, "nothing secret"), ["objects.data", "submissions.detail", "check_runs.output", "messages.text"], "the others stay");
}

#[test]
fn whoever_is_at_such_a_file_keeps_their_edits_on_top_of_what_trunk_has() {
    let world = World::with(&[("keys.txt", "KEY=my secret\nPORT=1\nHOST=here\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    for (who, from, to) in [(&mut ben, "HOST=here\n", "HOST=here\nMORE=2\n"), (&mut cid, "my secret", "my secret too")] {
        who.start("Edit it");
        who.write("keys.txt", &who.read("keys.txt").replace(from, to));
        who.write("other.txt", to);
        who.save();
    }
    lands(&mut ann, "keys.txt", Some("KEY=another\nPORT=1\nHOST=here\n"));
    world.person("eva").ok("forget", json!({ "path": "keys.txt", "for_good": true }));
    for (who, text, other) in [(&mut ben, "KEY=another\nPORT=1\nHOST=here\nMORE=2\n", "HOST=here\nMORE=2\n"), (&mut cid, "KEY=another\nPORT=1\nHOST=here\n", "my secret too")] {
        assert!(who.save().to_string().contains("was taken out of the project for good"));
        assert_eq!([who.read("keys.txt"), who.read("other.txt")], [text, other]);
    }
    assert!(ben.land("More")["not_landed"].as_str().unwrap().contains("keys.txt"));
    assert_eq!(ben.land("More")["landed"], "C4");
}

#[test]
fn whoever_takes_something_out_hears_that_another_file_still_shows_it() {
    let world = World::with(&[("a.txt", "1\n")]);
    let (mut ann, mut eva) = (world.agent("ann"), world.person("eva"));
    let mut land = |files: &[(&str, &str)]| {
        ann.start("Settings");
        files.iter().for_each(|(path, text)| ann.write(path, text));
        ann.land("Settings");
    };
    land(&[("new.txt", "my secret\n"), ("copy.txt", "my secret\n")]);
    land(&[("new.txt", "nothing\n")]);
    let error = eva.call("forget", json!({ "path": "new.txt", "for_good": true })).unwrap_err();
    assert!(error.is("still_there") && error.message.contains("copy.txt now"), "{error:?}");
    land(&[("new.txt", "something else\n")]);
    let said = eva.ok("forget", json!({ "path": "new.txt", "for_good": true }));
    assert!(said["gone"].as_str().unwrap().starts_with("one content") && said["stays"][0].as_str().unwrap().contains("copy.txt now"), "{said}");
    land(&[("copy.txt", "without it\n")]);
    eva.ok("forget", json!({ "path": "new.txt", "also": ["copy.txt"], "for_good": true }));
    assert_eq!(rows(&world, "my secret"), Vec::<String>::new());
}

#[test]
fn what_is_forgotten_is_in_no_file_of_the_hub_and_everything_else_can_still_be_proven() {
    let world = leaked();
    world.project.index.catch_up(&world.project, std::time::Duration::from_secs(60)).unwrap();
    world.project.back_up(&world.home().join("hub/backups/projects/test.db"), &|| false).unwrap();
    assert!(!has(world.home(), WORD).is_empty());
    let log = world.column("SELECT hex(hash) || hex(tree) FROM changes ORDER BY id");
    let trunk = world.trunk();

    let said = forgets(&world, false);
    assert_eq!(said["would_be_gone"], "one content of new.txt, old.txt, from C3 to C4");
    assert!(!has(world.home(), WORD).is_empty(), "nobody has said that it is for good");
    forgets(&world, true);

    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
    assert_eq!(world.column("SELECT hex(hash) || hex(tree) FROM changes ORDER BY id"), log);
    assert_eq!(world.project.problems(&|| false).unwrap(), Vec::<String>::new());
    assert_eq!(world.trunk(), trunk);
    let world = world.restart();
    let was = world.files_of(world.project.read(|view| Ok(view.get_change(knujia_core::ids::ChangeId(3))?.tree)).unwrap());
    assert_eq!(was["old.txt"], "eva has taken out for good what was here.\n");
    for path in ["new.txt", "old.txt"] {
        assert!(world.person("eva").fails("forget", json!({ "path": path })).is("still_there"));
    }
    assert!(world.person("eva").fails("forget", json!({ "path": "never.txt" })).is("not_found"));
}

/// Lands one version of a file, and says which change that is.
fn lands(who: &mut Agent, path: &str, text: Option<&str>) -> Value {
    who.start(&format!("Change {path}"));
    match text {
        Some(text) => who.write(path, text),
        None => who.remove(path),
    }
    who.land(&format!("Change {path}"))["landed"].clone()
}

const LICENSE: &str = "Everybody may do everything with it.\n";

#[test]
fn what_other_files_have_stays_unless_they_are_named_too() {
    let world = World::with(&[("keys.txt", ""), ("license.txt", LICENSE)]);
    let (mut ann, mut eva) = (world.agent("ann"), world.person("eva"));
    for text in ["  \n\n", LICENSE, WORD, "none"] {
        lands(&mut ann, "keys.txt", Some(text));
    }
    lands(&mut ann, "my copy.txt", Some(WORD));
    lands(&mut ann, "my copy.txt", Some("nothing here\n"));

    // All that it has held is somewhere else, too.
    let e = eva.fails("forget", json!({ "path": "keys.txt", "for_good": true }));
    assert!(e.is("also_elsewhere") && e.next[0].ends_with("knujia forget keys.txt --also 'my copy.txt'") && e.message.contains("my copy.txt since C7"), "{e:?}");
    let both = |for_good: bool| json!({ "path": "keys.txt", "also": ["my copy.txt"], "for_good": for_good });
    let said = eva.ok("forget", both(false));
    assert_eq!(said["would_be_gone"], "one content of keys.txt, my copy.txt, from C5 to C7");
    assert!(said["stays"].to_string().contains("held is in license.txt now"), "{said}");
    eva.ok("forget", both(true));
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());

    // Nothing that many files have is in the way of anybody.
    lands(&mut ann, "empty.txt", Some(""));
    lands(&mut ann, "new.txt", Some(LICENSE));
    let trunk = world.trunk();
    assert_eq!((&*trunk["license.txt"], &*trunk["new.txt"], &*trunk["empty.txt"]), (LICENSE, LICENSE, ""));
}

#[test]
fn a_file_is_followed_under_its_other_names_but_not_what_had_them_before_or_after() {
    let world = leaked();
    let mut ann = world.agent("ann");
    for text in ["another file\n", "and how it went on\n"] {
        lands(&mut ann, "old.txt", Some(text));
    }
    // It is asked for by the name that it had at first.
    let said = world.person("eva").ok("forget", json!({ "path": "old.txt" }));
    assert!(said["would_be_gone"].as_str().unwrap().starts_with("2 contents of new.txt, old.txt"), "{said}");
    forgets(&world, true);
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
    let was = |change: i64| world.files_of(world.project.read(|view| Ok(view.get_change(ChangeId(change))?.tree)).unwrap());
    assert_eq!((&*was(6)["old.txt"], &*was(7)["old.txt"]), ("another file\n", "and how it went on\n"));
}

#[test]
fn whatever_ends_it_in_the_middle_the_housekeeping_gets_it_done() {
    let world = leaked();
    world.project.reflect().unwrap();
    world.project.care(&|| false).unwrap();
    let objects = world.home().join("hub/git/test.git/objects");
    let away = world.home().join("away");
    std::fs::rename(&objects, &away).unwrap();
    let said = forgets(&world, true);
    assert!(said["not_yet"].as_str().unwrap().contains("Nobody can read it any more") && said["stays"].to_string().contains("only branches in its Git"), "{said}");
    assert_eq!(world.files_of(world.project.read(|view| Ok(view.get_change(ChangeId(3))?.tree)).unwrap())["old.txt"], "eva has taken out for good what was here.\n");
    std::fs::rename(&away, &objects).unwrap();
    let world = world.restart();
    assert!(world.hub.is_due("test"), "it isn't done before tomorrow");
    world.project.care(&|| false).unwrap();
    assert_eq!(world.column("SELECT value FROM settings WHERE key = 'to_clean'"), Vec::<String>::new());
    assert!(!world.hub.is_due("test"));
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
    // Git has the rest.
    lands(&mut world.agent("ann"), "a.txt", Some("more\n"));
    world.project.reflect().unwrap();
}

#[test]
fn what_was_handed_in_with_it_is_out_of_the_line_although_its_author_has_gone_on() {
    let world = leaked();
    world.check("true");
    let (mut ben, mut cleo) = (world.agent("ben"), world.agent("cleo"));
    ben.start("Go on");
    ben.write("new.txt", WORD);
    ben.write("ben.txt", "ben\n");
    ben.ok("land", json!({ "summary": "Go on", "why": "Because.", "more": true }));
    ben.write("new.txt", "nothing\n");
    ben.save();
    cleo.start("Another");
    cleo.write("new.txt", WORD);
    cleo.write("cleo.txt", "cleo\n");
    cleo.land("Another");
    cleo.start("Something else");
    world.project.write(|tx| tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', 'x', ?1, ?2)", (json!({ "code": WORD }).to_string(), knujia_core::time::now()))).unwrap();

    forgets(&world, true);
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state = 'open'"), 0);
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
    assert!(ben.news().contains("land it again") && cleo.news().contains("start T"));
    assert_eq!((ben.read("new.txt"), ben.read("ben.txt")), ("nothing\n".into(), "ben\n".into()));
    let task = world.column("SELECT 'T' || id FROM tasks WHERE title = 'Another'").remove(0);
    cleo.ok("start", json!({ "what": task }));
    assert_eq!((cleo.read("new.txt"), cleo.read("cleo.txt")), ("nothing\n".into(), "cleo\n".into()));
}

#[test]
fn git_loses_what_stood_in_the_open_of_a_sealed_file_but_not_what_trunk_has_the_same() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    let keys = Keys::new(&[[1; 32]]);
    let mut sealed: Vec<Vec<u8>> = vec![];
    for text in [format!("PORT=1\n# public: PORT=1\nKEY=hunter1\nNAME={WORD}\n# public: NAME={WORD}\n"), "PORT=1\n# public: PORT=1\nKEY=hunter2\n".into(), "PORT=1\n# public: PORT=1\nKEY=hunter3\n".into()] {
        let before = sealed.last().cloned().unwrap_or_default();
        sealed.push(keys.seal(true, text.as_bytes(), &before).unwrap());
    }
    for (n, text) in sealed.iter().enumerate() {
        ann.start(&format!("Keys {n}"));
        ann.files.insert(".env".into(), (Kind::Sealed, text.as_slice().into()));
        ann.ok("land", json!({ "summary": format!("Keys {n}"), "why": "NAME goes." }));
        world.project.reflect().unwrap();
    }
    let git = |words: &[&str]| {
        let out = std::process::Command::new("/usr/bin/git").current_dir(world.home().join("hub/git/test.git")).env("HOME", world.home()).args(words).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(git(&["show", "main~2:.env"]).contains(WORD) && git(&["show", "main~1:.env"]).contains("PORT=1"));
    world.person("eva").ok("forget", json!({ "path": ".env", "for_good": true }));
    assert!(git(&["show", "main~2:.env"]).is_empty());
    assert_eq!(git(&["show", "main:.env"]).as_bytes(), in_the_open(&sealed[2]).unwrap());
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
    let now = world.project.read(|view| find(view, view.head()?.tree, ".env")).unwrap();
    assert_eq!(now, Some(FileRef { kind: Kind::Sealed, hash: Hash::of(&sealed[2]) }));
}

#[test]
fn what_is_forgotten_comes_back_on_no_way() {
    let world = leaked();
    let (mut ben, mut cleo, mut eva) = (world.agent("ben"), world.agent("cleo"), world.person("eva"));
    // It is in the open work of one, and in a folder that the hub hasn't seen yet.
    ben.start("Go on");
    ben.write("new.txt", WORD);
    ben.write("ben.txt", "ben\n");
    let checkpoint = ben.save()["saved"].clone();
    cleo.start("Another");
    cleo.write("cleo.txt", "cleo\n");
    cleo.save();
    cleo.write("new.txt", WORD);

    assert_eq!(forgets(&world, false)["somebody_edits_it"].as_str().unwrap().split_once('.').unwrap().0, "ben");
    forgets(&world, true);
    assert!(ben.news().contains("taken out of the project for good"));
    assert_eq!((ben.read("new.txt"), ben.read("ben.txt")), ("nothing\n".into(), "ben\n".into()));
    assert!(cleo.news().contains("taken out of the project for good"));
    assert_eq!((cleo.read("new.txt"), cleo.read("cleo.txt")), ("nothing\n".into(), "cleo\n".into()));

    ben.ok("undo", json!({ "what": checkpoint }));
    assert_eq!(ben.read("new.txt"), "nothing\n");
    // Taking back the change that took it out would bring it back.
    assert!(eva.fails("undo", json!({ "what": "C5", "why": "Because." })).is("nothing_to_undo"));
    ben.land("Ben");
    assert_eq!(world.trunk()["new.txt"], "nothing\n");
    assert_eq!(has(world.home(), WORD), Vec::<String>::new());
}

#[test]
fn what_is_in_line_with_it_is_out_of_the_line_and_only_the_owner_forgets() {
    let world = leaked();
    world.check("true");
    let mut ben = world.agent("ben");
    ben.start("Go on");
    ben.write("new.txt", WORD);
    ben.write("ben.txt", "ben\n");
    ben.land("Go on");
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state = 'open'"), 1);
    assert!(ben.fails("forget", json!({ "path": "new.txt", "for_good": true })).is("only_people"));
    forgets(&world, true);
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state = 'open'"), 0);
    let news = ben.news();
    assert!(news.contains("land it again"), "{news}");
    ben.land("Go on");
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state = 'open'"), 1);
}

#[test]
fn a_touch_takes_out_only_what_its_page_has_shown() {
    let world = leaked();
    let eva = world.person("eva").who;
    let a: Forget = serde_json::from_value(json!({ "path": "new.txt", "also": [], "for_good": true })).unwrap();
    let shown = || forget::ahead(&world.project, &a).unwrap().1;
    let seen = shown();
    let mut ben = world.agent("ben");
    ben.start("Move it");
    ben.write("new.txt", "ben is typing\n");
    ben.save();
    assert_eq!(shown(), seen, "only what has landed counts");
    ben.remove("new.txt");
    ben.land("Away with it");
    ben.start("And another one there");
    ben.remove("a.txt");
    ben.write("new.txt", "1\n2\n3\n");
    ben.land("And another one there");
    ben.start("Empty it");
    ben.write("new.txt", "nothing at all\n");
    ben.land("Empty it");
    for seen in [Some(seen), None] {
        assert!(world.project.forget_for_good(&eva, &a, seen).unwrap_err().is("moved"));
    }
    assert!(!rows(&world, WORD.trim()).is_empty());
    world.project.forget_for_good(&eva, &a, Some(shown())).unwrap();
}

#[test]
fn nobody_keeps_the_owner_from_it_with_edits_that_have_not_landed() {
    let world = leaked();
    let (eva, mut ann) = (world.person("eva").who, world.agent("ann"));
    for text in ["another secret\n", "once elsewhere\n", "a third secret\n", "nothing\n"] {
        lands(&mut ann, "new.txt", Some(text));
    }
    lands(&mut ann, "b.txt", Some("once elsewhere\n"));
    lands(&mut ann, "b.txt", Some("nothing else\n"));
    let a: Forget = serde_json::from_value(json!({ "path": "new.txt", "also": [], "for_good": true })).unwrap();
    let shown = || forget::ahead(&world.project, &a).unwrap();
    let seen = shown().1;
    let mut ben = world.agent("ben");
    ben.start("Copies");
    // Old versions of it, and in the file itself what others have.
    for (path, text) in [("copy.txt", WORD), ("copy.txt", "another secret\n"), ("copy.txt", "once elsewhere\n"), ("new.txt", "1\n2\n3\n"), ("new.txt", "nothing else\n")] {
        ben.write(path, text);
        ben.save();
        assert_eq!(shown().1, seen, "{text:?} in {path}");
    }
    assert!(Value::from(shown().0)["stays"].to_string().contains("copy.txt, in edits that haven't landed"));
    world.project.forget_for_good(&eva, &a, Some(seen)).unwrap();
    assert!(rows(&world, "a third secret").is_empty());
}

#[test]
fn what_is_forgotten_later_has_a_later_time_also_if_the_clock_was_ahead() {
    let world = leaked();
    let ahead = now() + 3_600_000;
    world.project.write(|tx| tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'b.txt', 'eva', ?2)", (Hash::of(b"b"), ahead))).unwrap();
    forgets(&world, true);
    // A computer that knows the first time throws its receipts away only for a later one.
    assert!(world.project.read(forget::last).unwrap() > ahead);
}

#[test]
fn whoever_has_it_in_their_own_edit_is_named_and_stopped_once_before_it_lands() {
    let world = World::with(&[("config.txt", "PORT=1\nHOST=here\n")]);
    let (mut ann, mut ben, mut eva) = (world.agent("ann"), world.agent("ben"), world.person("eva"));
    ann.start("A key");
    ann.write("config.txt", "PORT=1\nHOST=here\nKEY=my secret word\n");
    ann.save();
    lands(&mut ben, "config.txt", Some("PORT=2\nHOST=here\n"));
    let said = eva.ok("forget", json!({ "path": "config.txt", "for_good": true }));
    assert!(said["still_in_edits_of"].as_str().unwrap().starts_with("ann (config.txt). "), "{said}");
    ann.save();
    assert_eq!(ann.read("config.txt"), "PORT=2\nHOST=here\nKEY=my secret word\n", "no work is thrown away");
    let land = json!({ "summary": "A key", "why": "Because." });
    let no = ann.ok("land", land.clone());
    assert!(no["not_landed"].as_str().unwrap().contains("eva has taken something out of config.txt for good"), "{no}");
    assert!(!world.trunk()["config.txt"].contains("secret"));
    // They have looked, and it is theirs to say.
    ann.write("config.txt", "PORT=2\nHOST=here\nKEY=\n");
    assert_eq!(ann.ok("land", land)["landed"], "C4");
    assert_eq!(lands(&mut ann, "config.txt", Some("PORT=3\n")), "C5", "once is enough");
}

#[test]
fn who_has_renamed_it_in_open_work_keeps_their_edits_without_what_was_forgotten() {
    let long = "PORT=1\nHOST=here\nNAME=a program with a long name\nTIME=noon\nPLACE=somewhere in the north\n";
    let world = World::with(&[("config.txt", long)]);
    let (mut ann, mut ben, mut cid, mut eva) = (world.agent("ann"), world.agent("ben"), world.agent("cid"), world.person("eva"));
    let with = format!("{long}KEY=my secret word\n");
    lands(&mut ben, "config.txt", Some(&with));
    for (who, more) in [(&mut ann, "MORE=1\n"), (&mut cid, "")] {
        who.start("Move it");
        who.remove("config.txt");
        who.write("settings.txt", &format!("{more}{with}"));
        who.save();
    }
    lands(&mut ben, "config.txt", Some(long));
    let said = eva.ok("forget", json!({ "path": "config.txt", "for_good": true }));
    assert!(said["still_in_edits_of"].as_str().unwrap().contains("ann (settings.txt)"), "{said}");
    for (who, more) in [(&mut ann, "MORE=1\n"), (&mut cid, "")] {
        who.save();
        assert_eq!(who.files.get("settings.txt").map(|_| who.read("settings.txt")), Some(format!("{more}{long}")));
        assert!(!who.files.contains_key("config.txt"));
    }
    assert_eq!(rows(&world, "my secret word"), Vec::<String>::new());
}

#[test]
fn what_a_check_has_run_on_together_with_it_goes_too() {
    let text = |port: &str, host: &str| format!("PORT={port}\n\n\n\nHOST={host}\n");
    let world = World::with(&[("config.txt", &text("1", "here"))]);
    world.check("cat config.txt; test ! -e bad.txt");
    let _line = world.line();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.start("Another host");
    ben.write("config.txt", &text("1", "there"));
    ben.write("bad.txt", "1\n");
    ben.save();
    lands(&mut ann, "config.txt", Some(&text("my secret word", "here")));
    world.settled();
    // What is tried is both together, which is in nobody's work and in no change.
    ben.ok("land", json!({ "summary": "Another host", "why": "Because." }));
    world.settled();
    lands(&mut ann, "config.txt", Some(&text("2", "here")));
    world.settled();
    assert!(rows(&world, "my secret word").contains(&"submissions.detail".into()));
    world.person("eva").ok("forget", json!({ "path": "config.txt", "for_good": true }));
    assert_eq!(rows(&world, "my secret word"), Vec::<String>::new());
}

#[test]
fn what_git_has_of_it_on_a_branch_goes_too() {
    let from = tempfile::tempdir().unwrap();
    let dir = from.path();
    git(dir, &["init", "--quiet", "--initial-branch=main"]);
    let commit = |path: &str, text: &str| {
        std::fs::write(dir.join(path), text).unwrap();
        git(dir, &["add", path]);
        git(dir, &["commit", "--quiet", "-m", path]);
        git(dir, &["rev-parse", &format!("HEAD:{path}")])
    };
    commit("a.txt", "1\n");
    git(dir, &["checkout", "--quiet", "-b", "side"]);
    let secret = commit("config.txt", &format!("KEY={WORD}\n"));
    let same = commit("config.txt", LICENSE);
    commit("config.txt", "KEY=\n");
    git(dir, &["checkout", "--quiet", "main"]);
    commit("license.txt", LICENSE);
    git(dir, &["merge", "--quiet", "--no-ff", "-m", "Merge it", "side"]);
    // Nothing reaches this one any more, and it stays where it is.
    let aside = commit("config.txt", "KEY=another secret word\n");
    git(dir, &["reset", "--quiet", "--hard", "HEAD~1"]);

    let world = World::new();
    let mut kim = world.person("kim");
    kim.ok("import", came(dir));
    world.project.reflect().unwrap();
    let has = |name: &str| ["past", "git"].map(|end| {
        let repo = world.home().join("hub/git/test").with_extension(end);
        std::process::Command::new("git").current_dir(repo).args(["cat-file", "-e", name]).stderr(std::process::Stdio::null()).status().unwrap().success()
    });
    assert_eq!([has(&secret), has(&aside)], [[true; 2], [false; 2]]);
    let said = kim.ok("forget", json!({ "path": "config.txt" }));
    assert!(said["would_be_gone"].as_str().unwrap().starts_with("one content of config.txt, never on trunk"), "{said}");
    let seen = || forget::ahead(&world.project, &serde_json::from_value(json!({ "path": "config.txt", "also": [], "for_good": false })).unwrap()).unwrap().1;
    let (before, mut ben) = (seen(), world.agent("ben"));
    ben.start("A key");
    ben.write("config.txt", &format!("KEY={WORD}\n"));
    ben.save();
    assert_eq!(seen(), before, "only what has landed or is in Git counts");
    kim.ok("forget", json!({ "path": "config.txt", "for_good": true }));
    assert_eq!([has(&secret), has(&same)], [[false; 2], [true; 2]], "what another file has stays");
    lands(&mut world.agent("ann"), "a.txt", Some("2\n"));
    world.project.reflect().unwrap();
}

/// So that nobody who adds a table forgets it here.
#[test]
fn every_column_that_can_hold_a_snapshot_is_looked_at() {
    let other = [
        ("changes", "hash"), ("lost", "hash"), ("forgotten", "hash"), ("objects", "hash"), ("objects", "data"),
        // What trunk has had, and what was shown: `look` goes through both by themselves. What somebody has read is only its name.
        ("changes", "tree"), ("points", "file"), ("seen", "hash"),
    ];
    let world = World::new();
    for table in world.column("SELECT name FROM sqlite_master WHERE type = 'table'") {
        for column in world.column(&format!("SELECT name FROM pragma_table_info('{table}') WHERE type = 'BLOB'")) {
            let is_known = forget::STATES.iter().any(|(name, columns, ..)| *name == table && columns.contains(&&*column));
            assert!(is_known || other.contains(&(&*table, &*column)), "{table}.{column}: what it holds stays in the hub when somebody takes it out for good. Add it to STATES in forget.rs.");
        }
    }
}

/// Whatever everybody does before and after: what was forgotten is nowhere, and nothing else is missing.
#[test]
fn nobody_brings_it_back_and_nothing_else_gets_lost() {
    for seed in storms() {
        let mut dice = Dice(seed);
        let world = World::with(&[("license.txt", LICENSE), ("keys.txt", "none\n")]);
        let mut all = [world.agent("ann"), world.agent("ben"), world.agent("cleo")];
        let mut mine = [0; 3];
        let mut saves: Vec<Vec<Value>> = vec![vec![]; 3];
        let mut is_over = false;
        let word = Hash::of(WORD.as_bytes()).to_string().to_uppercase();
        for round in 0..40 {
            let n = dice.roll(3);
            let who = &mut all[n];
            match dice.roll(9) {
                0 | 1 => who.write(["keys.txt", "other.txt", "keys/main.txt"][dice.roll(3)], if is_over || dice.roll(2) == 0 { WORD } else { ["none\n", LICENSE][dice.roll(2)] }),
                2 => {
                    mine[n] += 1;
                    who.write(&format!("{n}.txt"), &format!("{}\n", mine[n]));
                }
                3 if who.files.contains_key("other.txt") => who.remove("other.txt"),
                4 => saves[n].extend(who.call("save", json!({})).ok().and_then(|said| said.get("saved").cloned())),
                5 => _ = who.call("land", json!({ "summary": format!("Round {round}"), "why": "Because." })),
                6 if !saves[n].is_empty() => {
                    let to = saves[n][dice.roll(saves[n].len())].clone();
                    let before = who.files.get(&format!("{n}.txt")).cloned();
                    _ = who.call("undo", json!({ "what": to }));
                    // It is what they wanted. The rest of the test counts what is there now.
                    if who.files.get(&format!("{n}.txt")) != before.as_ref() {
                        mine[n] = who.files.get(&format!("{n}.txt")).map_or(0, |file| String::from_utf8_lossy(&file.1).trim().parse().unwrap());
                    }
                }
                7 => {
                    // Not one with somebody's own file, or that would rightly be gone.
                    let last = world.count("SELECT ifnull(max(id), 0) FROM changes WHERE id > 2 AND id NOT IN (SELECT c.change FROM change_paths c JOIN paths p ON p.id = c.path WHERE p.path GLOB '[0-2].txt')");
                    _ = world.agent("dan").call("undo", json!({ "what": format!("C{last}"), "why": "Because." }));
                }
                8 if round > 15 => {
                    match world.person("eva").call("forget", json!({ "path": "keys.txt", "also": ["other.txt", "keys/main.txt"], "for_good": true })) {
                        Err(e) => assert!(["still_there", "not_found", "also_elsewhere"].iter().any(|code| e.is(code)), "seed {seed}: {e:?}"),
                        Ok(_) => is_over = world.column("SELECT hex(hash) FROM forgotten").contains(&word),
                    }
                    if is_over {
                        assert_eq!(has(world.home(), WORD), Vec::<String>::new(), "seed {seed}, round {round}");
                    }
                }
                _ => {}
            }
        }
        for who in &mut all {
            _ = who.call("save", json!({}));
        }
        if is_over {
            assert_eq!(has(world.home(), WORD), Vec::<String>::new(), "seed {seed}");
            assert!(all.iter().all(|who| who.files.values().all(|file| *file.1 != *WORD.as_bytes())), "seed {seed}");
        }
        for (n, who) in all.iter().enumerate().filter(|(n, _)| mine[*n] > 0) {
            let file = who.files.get(&format!("{n}.txt")).map(|file| String::from_utf8_lossy(&file.1).into_owned());
            assert_eq!(file, Some(format!("{}\n", mine[n])), "seed {seed}");
        }
        assert_eq!(world.trunk()["license.txt"], LICENSE, "seed {seed}");
        assert_eq!(world.project.problems(&|| false).unwrap(), Vec::<String>::new(), "seed {seed}");
    }
}
