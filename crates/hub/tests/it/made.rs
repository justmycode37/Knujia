//! Who made a project, and in which languages.

use super::world::World;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, FileRef, Kind};
use knujia_hub::rows::{Change, ChangeKind};
use knujia_hub::view::Face;
use knujia_hub::view::made::share_out;

/// A project with these files, and what its languages are then.
fn languages(files: &[(&str, Kind, &str)]) -> Vec<(&'static str, u64)> {
    let world = World::new();
    world.project.write(|tx| {
        let mut draft = Draft::new(&**tx);
        let edits = files.iter().map(|(path, kind, text)| (path.to_string(), Some(FileRef { kind: *kind, hash: draft.put_blob(text.as_bytes()) }))).collect();
        let tree = draft.apply(*EMPTY_TREE, &edits)?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        tx.add_change(Change { agent: "ann".into(), ..Change::new(ChangeKind::Land, tree) })
    }).unwrap();
    world.project.made(None).unwrap().languages.iter().map(|l| (l.name, l.share)).collect()
}

fn add(world: &World, kind: ChangeKind, agent: &str, person: Option<&str>) {
    world.project.write(|tx| {
        let change = tx.add_change(Change { agent: agent.into(), ..Change::new(kind, *EMPTY_TREE) })?;
        tx.run("UPDATE changes SET person = ?1 WHERE id = ?2", (person, change.id))
    }).unwrap();
}

#[test]
fn only_what_somebody_wrote_for_a_computer_is_a_language() {
    let ten = "0123456789";
    let script = "#!/usr/bin/env -S python3.12 -u\n\nprint()\n........."; // 50 bytes
    assert_eq!(script.len(), 50);
    assert_eq!(languages(&[
        ("src/a.rs", Kind::File, &ten.repeat(10)),
        ("src/deep/B.RS", Kind::File, &ten.repeat(3)),
        ("bin/tool", Kind::Executable, script),
        ("Makefile", Kind::File, &ten.repeat(2)),
        // Prose, data, what a program made, what others wrote, what nobody may read, and what is only a way to something.
        ("README.md", Kind::File, &ten.repeat(50)),
        ("data.json", Kind::File, &ten.repeat(50)),
        ("Cargo.lock", Kind::File, &ten.repeat(50)),
        ("web/a.min.js", Kind::File, &ten.repeat(50)),
        ("api/a.pb.go", Kind::File, &ten.repeat(50)),
        ("api/a_pb2.py", Kind::File, &ten.repeat(50)),
        ("web/node_modules/a/b.js", Kind::File, &ten.repeat(50)),
        ("tests/samples/a.go", Kind::File, &ten.repeat(50)),
        ("vendor/c.c", Kind::File, &ten.repeat(50)),
        ("secret.py", Kind::Sealed, &ten.repeat(50)),
        ("link.py", Kind::Link, &ten.repeat(50)),
        ("notes", Kind::File, script),
        ("bin/other", Kind::Executable, "\0\u{fffd}ELF"),
        ("bin/empty", Kind::Executable, "#!"),
    ]), [("Rust", 650), ("Python", 250), ("Makefile", 100)]);
    assert_eq!(languages(&[("README.md", Kind::File, "Hello"), ("empty.rs", Kind::File, "")]), []);
}

#[test]
fn a_header_belongs_to_the_language_that_the_project_has_most_of() {
    let shares = |files: &[(&str, usize)]| {
        let text = "0".repeat(100);
        languages(&files.iter().map(|(path, n)| (*path, Kind::File, &text[..*n])).collect::<Vec<_>>())
    };
    assert_eq!(shares(&[("a.h", 50), ("src/a.cpp", 30), ("b.c", 20)]), [("C++", 800), ("C", 200)]);
    assert_eq!(shares(&[("a.h", 50), ("src/a.m", 30), ("b.c", 20)]), [("Objective-C", 800), ("C", 200)]);
    assert_eq!(shares(&[("a.h", 50), ("src/a.cpp", 20), ("b.c", 30)]), [("C", 800), ("C++", 200)]);
    assert_eq!(shares(&[("a.h", 50), ("a.rs", 50)]), [("C", 500), ("Rust", 500)]);
}

#[test]
fn what_explains_a_project_counts_only_if_there_is_nothing_else() {
    let file = |path| (path, Kind::File, "0123456789");
    assert_eq!(languages(&[file("a.rs"), file("Docs/a.js"), file("doc/a.py"), file("examples/deep/a.go"), file("example/a.h")]), [("Rust", 1000)]);
    assert_eq!(languages(&[file("README.md"), file("docs/a.js"), file("examples/a.js")]), [("JavaScript", 1000)]);
    // Only right at the top.
    assert_eq!(languages(&[file("a.rs"), file("src/docs/a.rs"), file("src/examples/a.go"), file("docs.rs")]), [("Rust", 750), ("Go", 250)]);
}

#[test]
fn what_is_hardly_there_is_other() {
    let text = "0".repeat(10_000);
    let few = |path, n: usize| (path, Kind::File, &text[..n]);
    assert_eq!(languages(&[few("a.rs", 10_000), few("a.go", 10), few("a.c", 5), few("a.rb", 4)]), [("Rust", 998), ("Go", 1), ("Other", 1)]);
    assert_eq!(languages(&[few("a.rs", 10_000), few("a.c", 4)]), [("Rust", 1000)]);
    // A long list says less than a short one.
    let many = ["a.rs", "a.go", "a.c", "a.rb", "a.py", "a.js", "a.ts", "a.css", "a.html", "a.sh"].map(|path| few(path, 100));
    let found = languages(&many);
    assert_eq!((found.len(), found[8]), (9, ("Other", 200)));
}

#[test]
fn shares_always_add_up() {
    let mut state = 7u64;
    let mut r = |max: u64| { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state % max };
    for round in 0..2_000 {
        let sizes: Vec<u64> = (0..1 + r(9)).map(|_| { let most = 1 << (1 + r(45)); 1 + r(most) }).collect();
        for parts in [100, 1000] {
            let given = share_out(parts, &sizes);
            assert_eq!(given.iter().sum::<u64>(), parts, "round {round}: {sizes:?}");
            assert!(given.iter().all(|n| *n > 0), "round {round}: {sizes:?}");
            assert!((1..sizes.len()).all(|n| (sizes[n - 1] < sizes[n]) || given[n - 1] >= given[n]), "round {round}: {sizes:?} {given:?}");
        }
    }
    assert!(share_out(100, &[]).is_empty());
}

#[test]
fn whoever_did_most_stands_first_and_no_agent_without_its_person() {
    let world = World::new();
    for name in ["pat", "eve"] {
        world.person(name).save();
    }
    for name in ["ann", "bob", "cat", "idle"] {
        world.agent(name).save();
    }
    let begins = world.project.read(|view| view.head()).unwrap().id;
    add(&world, ChangeKind::Land, "pat", None);
    for (agent, person) in [("ann", Some("eve")), ("bob", Some("eve")), ("bob", Some("eve")), ("cat", Some("pat"))] {
        add(&world, ChangeKind::Land, agent, person);
    }
    // Authors in Git, whatever they are called, and an agent of nobody.
    for name in ["Linus", "pat", "cat"] {
        add(&world, ChangeKind::Import, name, None);
    }
    add(&world, ChangeKind::Land, "ann", None);
    let seen = |begins| {
        let made = world.project.made(begins).unwrap();
        let names = |all: &[(Face, i64)]| all.iter().map(|(face, n)| format!("{} {n}", face.name)).collect::<Vec<_>>().join(", ");
        (made.changes, names(&made.people), names(&made.agents))
    };
    assert_eq!(seen(None), (5, "eve 3, pat 2".into(), "bob 2, ann 1, cat 1".into()));
    // An outsider learns nothing of what was before they could see it, not even who was there.
    assert_eq!(seen(Some(ChangeId(begins.0 + 3))), (2, "eve 1, pat 1".into(), "bob 1, cat 1".into()));
    assert_eq!(seen(Some(ChangeId(begins.0 + 5))), (0, String::new(), String::new()));
    // Team says the same, and has everybody who may be in it, also if they have made nothing yet.
    let team: Vec<_> = world.project.members().unwrap().into_iter().map(|m| (m.person.map(|face| face.name), m.sum.changes)).collect();
    assert_eq!(team, [(Some("eve".into()), 3), (Some("pat".into()), 2), (None, 1), (Some("owner".into()), 0)]);
}
