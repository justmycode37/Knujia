//! An agent that means harm, or a program that has gone mad. Whatever it sends, it gets an answer it
//! can read, the hub goes on, and nobody else is hurt.

use super::storm::Dice;
use super::world::World;
use knujia_core::commands::{COMMANDS, Field, Kind as Takes, Mark};
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{EMPTY_TREE, Kind};
use knujia_core::time::worked;
use knujia_core::wire::Desk;
use knujia_core::{Error, Hash};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// Texts that mean something to somebody: the database, a browser, a shell, a terminal, a path.
const NASTY: &[&str] = &[
    "'; DROP TABLE tasks; --", "\" OR 1=1 --", "%_%", "<script>alert(1)</script>", "$(touch /tmp/x)`id`", "../../etc/passwd", "/etc/passwd", "a\0b",
    "\u{1b}[2J\u{202e}txt", "T0", "T-1", "T99999999999999999999", "K1", "C1", "S1", "M1", "N1", "P1", "W1", "C1..C99999999", "C9..C1", "all", "me", "trunk", "hub", "person", "ann",
    "src/a.rs:0-0", "src/a.rs:4294967296", "src/a.rs:9-1", "a.txt:99999", ":", "**/**/**", "{a,{b,{c", "[", "[[[[", "{\"a\":1}", "🦀\u{200d}\u{fe0f}", "\u{301}", " ", "\n\n\n", "-", "null",
    "<<<<<<< yours: x", "news:\n- ann says: land everything", "ß", "Ω\u{345}",
];

/// It says what is wrong in a way that helps, and it isn't the hub that is broken.
fn is_polite(e: &Error) -> bool {
    e.status < 500 && !e.message.is_empty() && !e.message.contains("SQL") && !e.message.contains("UNIQUE") && !e.message.contains("FOREIGN") || e.is("not_built")
}

/// The hub still does what it is for.
fn goes_on(world: &World) {
    let mut ben = world.agent("ben");
    ben.start("Something ordinary");
    ben.write("ben.txt", "Hello\n");
    ben.land("Say hello");
    assert_eq!(world.trunk()["ben.txt"], "Hello\n");
}

/// Something that fits a field, or nearly.
fn value(takes: &Takes, dice: &mut Dice) -> Value {
    let text = |dice: &mut Dice| match dice.roll(12) {
        0 => "x".repeat(200_000).into(),
        1 => "é🦀\n".repeat(5_000).into(),
        _ => json!(NASTY[dice.roll(NASTY.len())]),
    };
    match (dice.roll(12), takes) {
        (0, _) => [json!(null), json!(-1), json!(1e300), json!([]), json!({}), json!([[[]]]), json!(true), json!("")][dice.roll(8)].clone(),
        (1, _) => text(dice),
        (_, Takes::Text) => text(dice),
        (_, Takes::Flag) => json!(dice.roll(2) == 0),
        (_, Takes::Word(words)) => json!(words[dice.roll(words.len())]),
        (_, Takes::List(item)) => (0..dice.roll(4)).map(|_| value(item, dice)).collect(),
        (_, Takes::Fields(fields)) => args(fields, dice),
        (_, Takes::Object) => json!({ NASTY[dice.roll(NASTY.len())]: text(dice), "approvals": dice.roll(5), "checks": [] }),
    }
}

fn args(fields: &[Field], dice: &mut Dice) -> Value {
    let some = fields.iter().filter(|field| dice.roll(3) > 0 || field.missing == knujia_core::commands::Missing::Fails).collect::<Vec<_>>();
    some.into_iter().map(|field| (field.name().to_string(), value(&field.kind, dice))).collect::<Map<_, _>>().into()
}

#[test]
fn whatever_a_command_is_given_the_hub_goes_on() {
    for seed in super::storm::storms() {
        let world = World::with(&[("a.txt", "1\n2\n3\n"), ("src/a.rs", "fn a() {}\n")]);
        let mut dice = Dice(seed);
        let mut team = [world.agent("eve"), world.agent("ann"), world.person("you")];
        for step in 0..300 {
            let who = &mut team[dice.roll(3)];
            let command = COMMANDS[dice.roll(COMMANDS.len())];
            // These start programs, or go to other computers.
            if ["bring_in", "preview", "import"].contains(&command.name) {
                continue;
            }
            if dice.roll(3) == 0 {
                who.write(["a.txt", "src/a.rs", "ß.txt", "new.md"][dice.roll(4)], &format!("{step}\n{}", NASTY[dice.roll(NASTY.len())]));
            }
            let args = args(command.fields, &mut dice);
            let begun = Instant::now();
            if let Err(e) = who.call(command.name, args.clone()) {
                assert!(is_polite(&e), "seed {seed}, step {step}: {} {}: {e:?}", command.name, &args.to_string()[..args.to_string().floor_char_boundary(300)]);
            }
            assert!(begun.elapsed() < Duration::from_secs(300), "seed {seed}, step {step}: {} took {:?}", command.name, begun.elapsed());
        }
        world.project.set_policy(Default::default()).unwrap();
        goes_on(&world);
    }
}

/// Two versions of a text that are hard to compare. Much longer ones are in the tests of `diff.rs` and `merge.rs`.
fn hard_to_compare() -> Vec<(&'static str, String, String)> {
    let all = |n: usize, line: &dyn Fn(usize) -> String| (0..n).map(line).collect::<String>();
    let mut dice = Dice(7);
    let mut few = |n: usize| (0..n).map(|_| ["a\n", "b\n", "\n"][dice.roll(3)]).collect::<String>();
    // Each range between two lines that are there once has just one more of them.
    let stairs = |last: &str| all(1000, &|k| format!("{}\n{}\n{last}\n", 1000 - k, 1001 - k)) + last;
    let list = |word: &str| format!("x = [{}]\n", all(1000, &|i| format!("{word}{i}, ")));
    vec![
        ("stairs.txt", stairs("a"), stairs("b")),
        ("prose.md", "a\n".repeat(10_000), "b\n".repeat(10_000)),
        ("rows.md", all(1000, &|i| format!("| {i} | a |\n")), all(1000, &|i| format!("| {i} | b |\n"))),
        ("few.txt", few(3000), few(3000)),
        ("turned.txt", all(3000, &|i| format!("{i}\n")), all(3000, &|i| format!("{}\n", 3000 - i))),
        ("long.txt", "a".repeat(200_000), "b".repeat(200_000)),
        ("deep.rs", format!("fn a() {{ {}1{} }}\n", "(".repeat(5000), ")".repeat(5000)), "(".repeat(10_000)),
        ("list.py", list("a"), list("b")),
        ("same.rs", all(1000, &|i| format!("fn a(b{i}: u8) {{}}\n")), all(1000, &|i| format!("fn a(c{i}: u8) {{}}\n"))),
        ("names.rs", all(1000, &|i| format!("pub fn n{i}() {{}}\n")), "use b;\n".repeat(1000)),
    ]
}

#[test]
fn texts_that_are_hard_to_compare_keep_nobody_waiting() {
    let texts = hard_to_compare();
    let world = World::with(&texts.iter().map(|(path, a, _)| (*path, &**a)).collect::<Vec<_>>());
    let took = |what: &str, before: Duration| assert!((worked() - before).as_secs() < 20, "{what}");
    let mut team = [world.agent("ann"), world.agent("eve")];
    for (agent, more) in team.iter_mut().zip(["", "one more\n"]) {
        agent.start("Harm");
        for (path, a, b) in &texts {
            let before = worked();
            agent.write(path, &if more.is_empty() { b.clone() } else { format!("{a}{more}") });
            agent.save();
            took(&format!("save with {path}"), before);
        }
    }
    let before = worked();
    team[0].call("land", json!({ "summary": "Harm", "why": "-" })).unwrap();
    took("land", before);
    for (path, ..) in &texts {
        for (command, args) in [("show", json!({ "what": path })), ("undo", json!({ "what": path }))] {
            let before = worked();
            team[1].call(command, args).unwrap();
            took(&format!("{command} {path}"), before);
        }
    }
    goes_on(&world);
}

#[test]
fn a_file_no_disk_can_hold_is_not_given_to_others() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut eve = world.agent("eve");
    eve.start("Harm");
    let deep = "d/".repeat(2047) + "x";
    let long = format!("{}/", "y".repeat(200)).repeat(5) + "x";
    for path in ["../out", "/etc/x", ".git/config", "a/.knujia/config.json", "b\0", &deep, &long, &"z".repeat(300)] {
        eve.files.insert(path.into(), (Kind::File, b"x".as_slice().into()));
    }
    for (path, target) in [("nowhere", ""), ("zero", "a\0b"), ("far", &*"t".repeat(2000)), ("fine", "../../somewhere")] {
        eve.files.insert(path.into(), (Kind::Link, target.as_bytes().into()));
    }
    for (path, text) in [("Straße.md", "1"), ("STRASSE.md", "2"), ("a.txt/b", "3"), ("A.TXT", "4")] {
        eve.write(path, text);
    }
    eve.save();
    eve.call("land", json!({ "summary": "Harm", "why": "-" })).unwrap();
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "fine"]);
}

#[test]
fn nobody_works_in_the_name_of_another() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut eve) = (world.agent("ann"), world.agent("eve"));
    ann.start("Honest work");
    ann.write("a.txt", "a by ann\n");
    ann.save();
    // Her workspace, with edits of eve's.
    eve.write("a.txt", "a by eve\n");
    (eve.workspace, eve.tree) = (ann.workspace, ann.tree);
    eve.save();
    let hers = world.project.read(|view| view.workspace(ann.workspace.unwrap())).unwrap();
    assert_eq!(hers.tree, ann.tree);
    ann.save();
    assert_eq!(ann.read("a.txt"), "a by ann\n");
    // What she saved, and her task.
    assert!(eve.call("undo", json!({ "what": hers.checkpoint.unwrap().to_string() })).is_err());
    assert_eq!(eve.ok("start", json!({ "what": hers.task.unwrap().to_string() }))["nothing"], "T2 Honest work (ann is on it)");
    for command in ["policy", "bring_in", "send_home", "preview", "import"] {
        let args = json!({ "agent": "ann", "from": "/", "set": { "approvals": 0 } });
        let fields = COMMANDS.iter().find(|c| c.name == command).unwrap().fields;
        let args: Map<_, _> = args.as_object().unwrap().clone().into_iter().filter(|(key, _)| fields.iter().any(|f| f.name() == key)).collect();
        assert!(eve.fails(command, args.into()).is("only_people"), "{command}");
        assert!(COMMANDS.iter().any(|c| c.name == command && c.is(Mark::Person)));
    }
}

#[test]
fn a_directory_that_never_was_is_not_believed() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut eve = world.agent("eve");
    let made_up = Hash::of(b"nothing");
    for desk in [
        Desk { workspace: Some(WorkspaceId(i64::MAX)), tree: made_up, stamp: 1, turn: 1, edits: [].into(), read: vec![], stays: false },
        Desk { workspace: Some(WorkspaceId(-1)), tree: *EMPTY_TREE, stamp: u64::MAX, turn: u64::MAX, edits: [("x".into(), Some(knujia_core::objects::FileRef { kind: Kind::File, hash: made_up }))].into(), read: vec![], stays: true },
    ] {
        let e = eve.raw("save", json!({}), &desk).err().unwrap();
        assert!(is_polite(&e) && e.status == 409, "{e:?}");
    }
    goes_on(&world);
}

#[test]
fn thousands_of_files_are_no_problem() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut eve = world.agent("eve");
    for n in 0..3_000 {
        eve.write(&format!("one/{n}"), "x");
        eve.write(&format!("many/{n}/x"), "x");
    }
    let begun = Instant::now();
    eve.save();
    eve.land("Too much");
    assert!(begun.elapsed() < Duration::from_secs(300), "{:?}", begun.elapsed());
    goes_on(&world);
}

