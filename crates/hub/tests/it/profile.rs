//! What people see of each other, and of projects that aren't theirs.

use super::world::World;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, FileRef, Kind};
use knujia_core::time::now;
use knujia_hub::people::add_person;
use knujia_hub::rows::{Change, ChangeKind};
use knujia_hub::team::Newcomer;
use knujia_hub::view::about::first_words;

/// Somebody's project with a README, and three changes on day 0 by their agent.
fn with(world: &World, owner: &str, name: &str) {
    let project = world.hub.begin(owner, name).unwrap();
    project.join(&Newcomer { name: Some(format!("{owner}s-bob")), model: String::new(), program: String::new(), session: String::new(), owner: owner.into(), person: false }).unwrap();
    for n in 1..=3 {
        project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                let file = FileRef { kind: Kind::File, hash: draft.put_blob(format!("# {name}\n\nThe {name} of {owner}. It is good.\n{n}\n").as_bytes()) };
                let tree = draft.apply(tx.head()?.tree, &[("README.md".into(), Some(file))].into())?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                tx.add_change(Change { agent: format!("{owner}s-bob"), summary: format!("Change {n}"), at: 0, ..Change::new(ChangeKind::Land, tree) })
            })
            .unwrap();
    }
    project.count(&|| false).unwrap();
}

#[test]
fn whoever_looks_finds_only_what_they_may_see() {
    let world = World::new();
    let people = &world.hub.people;
    people.write(|db| ["ben", "eve", "ida"].iter().try_for_each(|name| add_person(db, name))).unwrap();
    [("ben", "site"), ("ben", "diary"), ("eve", "site"), ("eve", "loom")].iter().for_each(|(owner, name)| with(&world, owner, name));
    let place = |address: &str| people.find(address, address.split('/').next()).unwrap();
    let names = |by| people.explore(by, "").unwrap().iter().map(|p| format!("{} {} {}", p.place.address(), p.hearts, p.is_liked)).collect::<Vec<_>>();
    assert_eq!(names(Some("ben")), [""; 0], "one's own private projects are no news to anybody");
    // Of ben's site everybody sees the last change, of eve's all of them.
    people.set_public(&place("ben/site"), Some(ChangeId(3))).unwrap();
    people.set_public(&place("eve/site"), Some(ChangeId(1))).unwrap();
    ["ben/site", "eve/site"].iter().for_each(|address| world.hub.enter(&place(address)).unwrap().count(&|| false).unwrap());
    people.like(&place("ben/site"), "ida", true).unwrap();
    people.like(&place("ben/site"), "ida", true).unwrap();
    people.like(&place("ben/diary"), "ben", true).unwrap();
    assert_eq!(names(Some("ida")), ["ben/site 1 true", "eve/site 0 false"]);
    assert_eq!(people.explore(None, "").unwrap()[0].says, "The site of ben");
    for (search, n) in [("SITE of", 1), ("@ben", 1), ("ben/si", 1), ("  ", 1), ("site nothing", 0), ("%", 0), ("\"'\0", 0), (&"a ".repeat(1000), 0)] {
        assert_eq!(people.explore(None, search).unwrap().iter().filter(|p| p.says == "The site of ben").count(), n, "{search}");
    }
    // Two hearts from long ago are less than a new one.
    people.write(|db| Ok(db.execute("INSERT INTO hearts SELECT p.id, people.name, 0 FROM people, projects p WHERE p.owner = 'eve' AND p.name = 'site' AND people.name IN ('ben', 'eve', 'ida')", ())?)).unwrap();
    assert_eq!(names(None), ["ben/site 1 false", "eve/site 3 false"]);
    people.like(&place("eve/site"), "ben", false).unwrap();
    assert_eq!(names(Some("ben")), ["ben/site 1 false", "eve/site 2 false"]);

    let seen = |by| {
        let p = world.hub.profile("ben", by).unwrap();
        let day: Vec<_> = world.hub.day("ben", 0, by).unwrap().iter().map(|(place, made)| (place.name.clone(), made.len())).collect();
        let projects: Vec<_> = p.projects.iter().map(|(p, sum)| (p.place.name.clone(), sum.changes)).collect();
        (projects, day, p.agents.iter().map(|(face, n)| (face.name.clone(), *n)).collect::<Vec<_>>(), p.likes.len(), p.days[0].1.changes)
    };
    let (site, diary) = ("site".to_string(), "diary".to_string());
    for by in [None, Some("eve")] {
        assert_eq!(seen(by), (vec![(site.clone(), 1)], vec![(site.clone(), 1)], vec![("bens-bob".into(), 1)], 0, 1), "{by:?}");
    }
    assert_eq!(seen(Some("ben")), (vec![(diary.clone(), 3), (site.clone(), 3)], vec![(diary, 3), (site, 3)], vec![("bens-bob".into(), 6)], 1, 6));
    assert!(now() - world.hub.profile("ida", Some("ben")).unwrap().since < 600_000);
    let nobody = |name, by| world.hub.profile(name, by).unwrap_err().to_string().replace(name, "x");
    assert_eq!(nobody("ida", None), nobody("nobody", None), "a stranger hears who is here");
    assert_eq!(nobody("nobody", Some("ben")), nobody("nobody", None));
}

#[test]
fn of_very_many_projects_those_with_the_most_work_are_shown() {
    let world = World::new();
    let people = &world.hub.people;
    people.write(|db| ["ben", "eve"].iter().try_for_each(|name| add_person(db, name))).unwrap();
    // The oldest has all the work. Of the newest somebody else doesn't see any.
    people
        .write(|db| {
            for n in 0..70 {
                db.execute("INSERT INTO projects (owner, name, since, file, at) VALUES ('ben', ?1, ?2, ?1, 0)", (format!("p{n}"), (n < 69).then_some(1)))?;
                let id = db.last_insert_rowid();
                db.execute("INSERT INTO members (project, person, at) VALUES (?1, 'ben', 0)", (id,))?;
                let (all, open) = [(9, 2), (0, 0), (100, 0)][if n == 0 { 0 } else { 1 + usize::from(n == 69) }];
                for day in [3, 5] {
                    db.execute("INSERT INTO days (project, person, day, changes, added, removed, open_changes, open_added, open_removed) VALUES (?1, 'ben', ?2, ?3, 1, 0, ?4, 0, 0)", (id, day, all, open))?;
                }
            }
            Ok(())
        })
        .unwrap();
    let first = |by| {
        let p = world.hub.profile("ben", by).unwrap();
        let days: Vec<_> = p.days.iter().map(|(day, sum)| (*day, sum.changes)).collect();
        (p.projects.len(), p.projects[..2].iter().map(|(p, sum)| (p.place.name.clone(), sum.changes)).collect::<Vec<_>>(), days)
    };
    assert_eq!(first(Some("ben")), (60, vec![("p69".into(), 200), ("p0".into(), 18)], vec![(3, 109), (5, 109)]));
    assert_eq!(first(Some("eve")), (60, vec![("p0".into(), 4), ("p68".into(), 0)], vec![(3, 2), (5, 2)]));
}

#[test]
fn a_project_is_what_its_readme_says_first() {
    for (readme, says) in [
        ("# Tides\n\nWhen to swim, on **every** <b>beach</b>. And more.\n", "When to swim, on every beach"),
        ("<h1><img src=x></h1>\n\n[![build](https://ci/x.svg)](https://ci)\n\nIt reads [the sea](https://sea.example/a_b),\nv1.2 of it", "It reads the sea, v1.2 of it"),
        ("Tides\n=====\n\nWhen to swim!", "When to swim"),
        ("It answers in < 5 ms, on any computer.", "It answers in < 5 ms, on any computer"),
        ("If a <= b, it <!-- maybe --><i class='x'>stops</i>.", "If a <= b, it stops"),
        ("It is <3 for the <sea", "It is <3 for the <sea"),
        ("# Only a headline\n\n- a list\n", ""),
        ("", ""),
    ] {
        assert_eq!(first_words(readme), says, "{readme}");
    }
    assert!(first_words(&"[a](".repeat(1_000_000)).chars().count() <= 140);
    assert_eq!(first_words(&"ü".repeat(1_000)).chars().count(), 140);
}
