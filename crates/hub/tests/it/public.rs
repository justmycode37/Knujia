//! What somebody reads before everybody sees their project, and what happens then.

use super::world::World;
use knujia_core::commands::Call;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, FileRef, Kind, Source, find};
use knujia_core::Hash;
use knujia_hub::people::{Place, add_person};
use knujia_hub::public::{Licence, Odd, What};
use knujia_hub::rows::{Change, ChangeKind};
use knujia_hub::view::Part;
use knujia_hub::{Caller, Project};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Drawn here, so that nobody takes this file for a leak.
fn key() -> String {
    format!("ghp_{}", Hash::of(b"key").to_string().chars().cycle().take(40).collect::<String>())
}

fn holds(project: &Project, files: &[(&str, &str)], why: &str) -> ChangeId {
    project
        .write(|tx| {
            let mut draft = Draft::new(&**tx);
            let edits = files.iter().map(|(path, text)| (path.to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text.as_bytes()) }))).collect();
            let tree = draft.apply(*EMPTY_TREE, &edits)?.tree;
            tx.put(&tx.pack(draft.new)?)?;
            Ok(tx.add_change(Change { agent: "ben".into(), summary: "It has files".into(), why: why.into(), ..Change::new(ChangeKind::Land, tree) })?.id)
        })
        .unwrap()
}

fn begun(world: &World) -> (Arc<Project>, Place) {
    world.hub.set_origin("https://hub.example");
    world.hub.people.write(|db| add_person(db, "ben")).unwrap();
    let project = world.hub.begin("ben", "site").unwrap();
    (project, world.hub.people.find("ben/site", Some("ben")).unwrap())
}

fn ben() -> Caller {
    Caller { name: "ben".into(), owner: "ben".into(), person: true, ..Caller::default() }
}

#[test]
fn what_looks_like_a_secret_or_an_address_is_named_before_everybody_sees_it() {
    let world = World::new();
    let (project, _) = begun(&world);
    let key = key();
    let old = holds(&project, &[("a.js", &format!("\nconst k = '{key}';\n")), (".env", "A=1"), ("b.md", "Ask anna@sea.pt.\n")], "Zoe (zoe@sea.pt) wanted it.");
    let new = holds(
        &project,
        &[
            ("a.js", "import x from 'pkg@1.2.3'; // git@github.com:a/b, you@example.com, icon@2x.png, a@b@c.de, @anna, x@y"),
            ("b.md", "Ask anna@sea.pt.\n"),
            ("c.md", "Or\nBen <Ben.H@Sea.pt>, anna@sea.pt, ben.h@sea.pt\n"),
            ("LICENSE.txt", "Do as you like.\n"),
        ],
        "",
    );
    let odd = |what, path: &str, line, change, others| Odd { what, path: path.into(), line, change, others };
    let (anna, bens) = (What::Address("anna@sea.pt".into()), What::Address("ben.h@sea.pt".into()));
    let now = project.ahead(false).unwrap();
    assert_eq!((now.files, now.past.0, now.licence.as_deref(), now.is_too_much), (4, new.0 as usize, Some("LICENSE.txt"), false));
    assert_eq!(now.odd, [odd(anna.clone(), "b.md", 1, None, 1), odd(bens.clone(), "c.md", 2, None, 0)]);
    // What was there before is only looked at if it is shown.
    let all = project.ahead(true).unwrap();
    assert!(Arc::ptr_eq(&all, &project.ahead(true).unwrap()) && Arc::ptr_eq(&now, &project.ahead(false).unwrap()), "nobody waits for it twice");
    assert_eq!(
        all.odd,
        [odd(What::Key("GitHub"), "a.js", 2, Some(old), 0), odd(What::Secret, ".env", 0, Some(old), 0), odd(anna, "b.md", 1, None, 1), odd(bens, "c.md", 2, None, 0), odd(What::Address("zoe@sea.pt".into()), "", 2, Some(old), 0)]
    );
}

#[test]
fn only_its_owner_shows_a_project_to_everybody_and_says_what_they_may_do_with_it() {
    let world = World::new();
    let (project, mine) = begun(&world);
    let head = holds(&project, &[("a.txt", "a\n")], "");
    let people = &world.hub.people;
    people.write(|db| add_person(db, "eve")).unwrap();
    let begins = || people.find("ben/site", None).map(|place| place.begins());
    let show = |place: &Place, by: &Caller, past, licence| world.hub.make_public(place, by, project.read(|view| view.head()).unwrap().hash, past, licence);
    assert_eq!(show(&mine, &Caller { person: false, name: "bob".into(), ..ben() }, false, Some(Licence::Nothing)).unwrap_err().status, 403);
    assert!(show(&mine, &ben(), false, None).unwrap_err().is("bad_input"));
    assert_eq!(begins().unwrap_err().status, 404);
    show(&mine, &ben(), false, Some(Licence::Nothing)).unwrap();
    assert_eq!(begins().unwrap(), Some(head));
    let eves = people.find("ben/site", Some("eve")).unwrap();
    assert!(show(&eves, &ben(), true, Some(Licence::Mit)).is_err() && world.hub.make_private(&eves, &ben()).is_err());
    world.hub.make_private(&mine, &ben()).unwrap();
    assert_eq!(begins().unwrap_err().status, 404);
    // The licence is a change of the person, and goes the way of all work.
    show(&mine, &ben(), true, Some(Licence::Mit)).unwrap();
    assert_eq!(begins().unwrap(), Some(ChangeId(0)));
    let last = || {
        project
            .read(|view| {
                let (by, tree) = view.rows::<(String, Hash)>("SELECT agent, tree FROM submissions ORDER BY id", ())?.pop().unwrap();
                Ok((by, view.blob(find(view, tree, "LICENSE")?.unwrap().hash)?))
            })
            .unwrap()
    };
    let (by, text) = last();
    let text = String::from_utf8_lossy(&text);
    assert!(by == "ben" && text.contains(" ben\n") && !text.contains('{'), "{text}");
    // This one nobody may change, not even by a byte.
    show(&mine, &ben(), true, Some(Licence::Agpl)).unwrap();
    assert_eq!(Hash::of(&last().1).to_string(), "0d96a4ff68ad6d4b6f1f30f713b18d5184912ba8dd389f86aa7710db079abcb0");
    // A project that says it itself isn't asked.
    let asks = |path: &str| {
        holds(&project, &[(path, "Do as you like.\n")], "");
        show(&mine, &ben(), true, None).is_err()
    };
    for path in ["licenses/MIT.txt", "license_check.py", "license-check.py", "LICENSE-MIT.py", "licensed", "docs/LICENSE", "LICENSE/a.txt", "COPYING-", "license.rs"] {
        assert!(asks(path), "{path}");
    }
    for path in ["copying", "LICENSE.md", "Licence.txt", "LICENSE-MIT", "LICENSE-APACHE-2.0.txt", "COPYING.rst"] {
        assert!(!asks(path), "{path}");
    }
    // A licence that somebody has chosen is there, or nothing is public.
    world.hub.make_private(&mine, &ben()).unwrap();
    for path in ["LICENSE/a.txt", "license/a.txt"] {
        holds(&project, &[(path, "Do as you like.\n")], "");
        let refused = show(&mine, &ben(), true, Some(Licence::Mit)).unwrap_err();
        assert!(refused.is("bad_input") && refused.message.contains(path.split('/').next().unwrap()), "{refused:?}");
        assert_eq!(begins().unwrap_err().status, 404);
    }
    // What lands while they read is nothing that they have seen.
    let read = project.ahead(false).unwrap().at;
    holds(&project, &[("LICENSE", "Do as you like.\n"), ("k.js", &key())], "");
    assert!(world.hub.make_public(&mine, &ben(), read, false, None).unwrap_err().is("moved"));
    assert_eq!(begins().unwrap_err().status, 404);
}

#[test]
fn nobody_shows_a_change_that_only_has_the_number_of_the_one_they_have_read() {
    let world = World::new();
    let (project, mine) = begun(&world);
    // As after the hub has gone back: there is another one in its place.
    let other = world.hub.begin("ben", "before").unwrap();
    let both = [(&other, "a\n"), (&project, "Ask anna@sea.pt.\n")].map(|(project, text)| holds(project, &[("LICENSE", "As you like.\n"), ("a.txt", text)], ""));
    assert_eq!(both[0], both[1]);
    let show = |read: &Project| world.hub.make_public(&mine, &ben(), read.ahead(false).unwrap().at, false, None);
    assert!(show(&other).unwrap_err().is("moved"));
    show(&project).unwrap();
}

#[test]
fn whoever_reads_what_is_odd_hears_of_secrets_in_drawings_and_of_twins_and_what_was_too_large() {
    let world = World::new();
    let (project, _) = begun(&world);
    let drawing = format!("<svg><!-- {} --></svg>", key());
    let files = [("a/b.txt", "A=1"), ("c/.env", "A=1"), ("d.svg", &*drawing)];
    holds(&project, &files, "");
    let named = |with_past| {
        let all = project.ahead(with_past).unwrap();
        (all.odd.iter().map(|odd| (odd.what.clone(), odd.path.clone())).collect::<Vec<_>>(), all.is_too_much)
    };
    let odd = vec![(What::Key("GitHub"), "d.svg".to_string()), (What::Secret, "c/.env".to_string())];
    assert_eq!((named(false), named(true)), ((odd.clone(), false), (odd.clone(), false)), "and each once");
    let large = "a line\n".repeat(200_000);
    holds(&project, &[&files[..], &[("a.txt", &large)]].concat(), "");
    let (found, is_too_much) = named(false);
    assert!(is_too_much && found.contains(&odd[1]), "{found:?}");
}

#[test]
fn everybody_in_it_hears_once_that_a_project_is_public_and_that_it_is_not() {
    let world = World::new();
    let place = world.hub.people.find("test", Some(&world.hub.people.home("").unwrap())).unwrap();
    let ben = Caller { name: place.owner.clone(), owner: place.owner.clone(), person: true, ..Caller::default() };
    let mut ann = world.agent("ann");
    ann.write("a.txt", "a\n");
    ann.land("It has a file");
    let tries = |past| world.hub.make_public(&place, &ben, world.project.ahead(past).unwrap().at, past, Some(Licence::Nothing));
    let show = |past| tries(past).unwrap();
    // On one's own computer there is nobody.
    assert!(tries(false).unwrap_err().is("no_others"));
    world.hub.set_origin("https://hub.example");
    show(false);
    // Once more is nothing new.
    show(false);
    let head = world.project.read(|view| view.head()).unwrap().id;
    let news = ann.news();
    assert_eq!(news.matches("has made this project public").count(), 1, "{news}");
    assert!(news.contains(&format!("{} has", ben.name)) && news.contains(&format!("as they were at {head}")), "{news}");
    assert!(!ann.news().contains("public"));
    // Whoever comes later today hears it too, and it stands in the chat.
    assert!(world.agent("bob").news().contains("has made this project public"));
    world.hub.make_private(&place, &ben).unwrap();
    show(true);
    let chat = world.project.talk(&ben.name, None).unwrap();
    let said: Vec<String> = chat.parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).map(|line| line.text.clone()).collect();
    assert!(said.len() == 3 && said[1].contains("private again") && said[2].contains("from its first change on"), "{said:?}");
    // Whoever has read it there has heard it.
    let chat = ann.ok("show", json!({ "what": "chat" })).to_string();
    assert!(chat.contains("private again") && !ann.news().contains("has made this project"), "{chat}");
}

#[test]
fn whoever_is_silent_or_comes_late_hears_that_a_project_is_public_too() {
    let world = World::new();
    world.hub.set_origin("https://hub.example");
    let place = world.hub.people.find("test", Some(&world.hub.people.home("").unwrap())).unwrap();
    let ben = Caller { name: place.owner.clone(), owner: place.owner.clone(), person: true, ..Caller::default() };
    let mut ann = world.agent("ann");
    ann.write("a.txt", "a\n");
    ann.land("It has a file");
    let show = || world.hub.make_public(&place, &ben, world.project.ahead(false).unwrap().at, false, Some(Licence::Nothing));
    world.project.let_pass(Duration::from_secs(3600));
    show().unwrap();
    for text in ["One.", "Two.", "Three.", "Four."] {
        world.project.on_the_site(&ben, &Call::read("say", json!({ "text": text })).unwrap()).unwrap();
    }
    for agent in [&mut ann, &mut world.agent("bob")] {
        let news = agent.news();
        assert_eq!(news.matches("has made this project public").count(), 1, "{news}");
    }
    // Only what holds is news, for those who were away as for those who are new.
    let mut eve = world.agent("eve");
    world.hub.make_private(&place, &ben).unwrap();
    show().unwrap();
    for agent in [&mut ann, &mut eve] {
        let news = agent.news();
        assert!(news.contains("has made this project public") && !news.contains("private again"), "{news}");
    }
}

#[test]
fn nobody_shows_a_project_to_everybody_without_its_team_hearing_of_it() {
    let world = World::new();
    world.hub.set_origin("https://hub.example");
    let find = |who: Option<&str>| world.hub.people.find(&format!("{}/test", world.hub.people.home("").unwrap()), who);
    let owner = world.hub.people.home("").unwrap();
    let place = find(Some(&owner)).unwrap();
    let ben = Caller { name: owner.clone(), owner, person: true, ..Caller::default() };
    let mut ann = world.agent("ann");
    ann.write("a.txt", "a\n");
    ann.land("It has a file");
    let show = || world.hub.make_public(&place, &ben, world.project.ahead(false).unwrap().at, false, Some(Licence::Nothing));
    let sql = |sql: &str| world.project.write(|tx| tx.run(sql, ())).unwrap();
    // What was never public isn't private again.
    world.hub.make_private(&place, &ben).unwrap();
    assert!(!ann.news().contains("private again"));
    // As if there was no room left on the disk.
    let full = || sql("CREATE TRIGGER no_room BEFORE INSERT ON messages BEGIN SELECT RAISE(ABORT, 'no room'); END");
    full();
    assert!(show().is_err() && find(None).is_err());
    sql("DROP TRIGGER no_room");
    show().unwrap();
    assert!(find(None).is_ok() && ann.news().contains("has made this project public"));
    // Hidden it is at once, and whoever tries it again tells the others.
    full();
    assert!(world.hub.make_private(&place, &ben).is_err() && find(None).is_err());
    sql("DROP TRIGGER no_room");
    assert!(!ann.news().contains("private again"));
    world.hub.make_private(&place, &ben).unwrap();
    world.hub.make_private(&place, &ben).unwrap();
    assert_eq!(ann.news().matches("private again").count(), 1);
}

#[test]
fn what_was_private_for_a_moment_counts_again_for_everybody() {
    let world = World::new();
    let (project, mine) = begun(&world);
    project.meet(&ben(), true).unwrap();
    holds(&project, &[("a.txt", "a\n")], "");
    let show = || {
        world.hub.make_public(&mine, &ben(), project.ahead(true).unwrap().at, true, Some(Licence::Nothing)).unwrap();
        project.count(&|| false).unwrap();
        world.hub.people.contributed("ben", None).unwrap().0.iter().map(|(_, sum)| sum.changes).sum::<i64>()
    };
    assert_eq!(show(), 1);
    world.hub.make_private(&mine, &ben()).unwrap();
    assert!(world.hub.people.contributed("ben", None).unwrap().0.is_empty());
    assert_eq!(show(), 1);
}

#[test]
fn whoever_wants_to_show_a_very_long_past_gets_an_answer() {
    let world = World::new();
    let (project, _) = begun(&world);
    holds(&project, &[("a.md", "Ask anna@sea.pt.\n")], "");
    holds(&project, &[("b.txt", &"a line\n".repeat(200_000))], "");
    holds(&project, &[("a.md", "Ask us.\n")], "Zoe (zoe@sea.pt) wanted it.");
    let all = project.ahead(true).unwrap();
    assert!(all.is_too_much && all.odd.len() == 1, "it goes on when there is no room any more: {:?}", all.odd);
}
