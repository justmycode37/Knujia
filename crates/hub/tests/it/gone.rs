//! A project that its owner has taken off the hub, and what is left of it when nobody brings it back.

use super::world::World;
use knujia_core::plug::PULLED;
use knujia_core::time::now;
use knujia_hub::doors::needs_touch;
use knujia_hub::gone::WEEK;
use knujia_hub::people::{Place, add_person, put_in};
use knujia_hub::{Caller, Hub};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

const HOME: &str = "KNUJIA_TEST_GONE";

/// Not a test, but a hub that loses its power while it deletes.
#[test]
#[ignore = "another test runs it"]
fn hub() {
    if let Some(home) = std::env::var_os(HOME) {
        Hub::open(home.as_ref()).unwrap().delete_old().unwrap();
    }
}

fn pat() -> Caller {
    Caller { name: "pat".into(), owner: "pat".into(), person: true, ..Caller::default() }
}

fn find(hub: &Hub, project: &str) -> Place {
    hub.people.find(project, Some("pat")).unwrap()
}

/// Every file of the hub that isn't for all projects.
fn files(home: &Path) -> BTreeSet<String> {
    fn below(dir: &Path, all: &mut BTreeSet<String>) {
        for path in fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
            if path.is_dir() { below(&path, all) } else { all.insert(path.display().to_string()); }
        }
    }
    let mut all = BTreeSet::new();
    below(&home.join("hub"), &mut all);
    all.retain(|file| !file.contains("/hub.db") && !file.ends_with("/hub/seal") && !file.ends_with("-wal") && !file.ends_with("-shm"));
    all.into_iter().map(|file| file.strip_prefix(home.to_str().unwrap()).unwrap().to_string()).collect()
}

/// A project with all that a hub ever keeps of one. Two others are called nearly the same.
fn full() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    hub.people.home("pat").unwrap();
    for name in ["p", "p-1", "p.db"] {
        hub.begin("pat", name).unwrap();
        let place = find(&hub, name);
        hub.people.write(|db| {
            if name == "p" {
                add_person(db, "ben")?;
            }
            put_in(db, place.id, "ben", Some("pat"))?;
            db.execute("INSERT INTO invitations (hash, project, inviter, at, until) VALUES (randomblob(32), ?1, 'pat', 1, 2)", (place.id,))?;
            db.execute("INSERT INTO once (hash, until, person, project) VALUES (randomblob(32), 2, 'pat', ?1)", (place.address(),))?;
            db.execute("INSERT INTO agents (project, name, person) VALUES (?1, 'ann', 'pat')", (place.id,))?;
            Ok(db.execute("INSERT INTO days (project, person, day, changes, added, removed) VALUES (?1, 'pat', 1, 1, 1, 1)", (place.id,))?)
        }).unwrap();
        hub.people.like(&place, "ben", true).unwrap();
        for file in [format!("projects/{name}.part"), format!("projects/open/{name}/1-0.git/x"), format!("backups/projects/{name}.db"), format!("git/{name}.git/refs/main"), format!("git/{name}.past/HEAD"), format!("git/{name}.sent"), format!("damaged/{name}-99/{name}.db"), format!("slots/{name}/1/x"), format!("slots/pat@{name}/1/x")] {
            let file = home.path().join("hub").join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, name).unwrap();
        }
    }
    home
}

fn rows(home: &Path, file: &str, id: i64) -> i64 {
    let file = home.join("hub").join(file);
    // Stopped between the last row and the new copy, there is none until the hub makes one.
    if !file.exists() {
        return 0;
    }
    let db = rusqlite::Connection::open(file).unwrap();
    let of = ["members", "agents", "hearts", "days", "invitations", "tokens"].map(|table| format!("(SELECT count(*) FROM {table} WHERE project = ?1)")).join(" + ");
    db.query_row(&format!("SELECT {of} + (SELECT count(*) FROM projects WHERE id = ?1) + (SELECT count(*) FROM once WHERE project = 'pat/p')"), (id,), |row| row.get(0)).unwrap()
}

#[test]
fn nothing_is_left_of_a_deleted_project_wherever_the_hub_was_stopped() {
    let home = full();
    let hub = Hub::open(home.path()).unwrap();
    let place = find(&hub, "p");
    hub.take_off(&place, &pat()).unwrap();
    // As if they had asked for it in the moment in which the power went.
    hub.people.write(|db| Ok(db.execute("UPDATE projects SET gone = 0 WHERE id = ?1", (place.id,))?)).unwrap();
    drop(hub);
    let others: BTreeSet<String> = files(home.path()).into_iter().filter(|file| file.contains("p-1") || file.contains("p.db/") || file.contains("p.db.") || file.contains("p.db-99") || file.contains("@p.db")).collect();
    assert_eq!(others.len(), 2 * 11, "{others:#?}");
    let mut stops = 0;
    loop {
        stops += 1;
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "it::gone::hub", "--ignored"]).env(HOME, home.path()).env("KNUJIA_PLUG", format!("--exact {stops}")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let ended = command.status().unwrap();
        let left = files(home.path());
        assert!(others.is_subset(&left), "stop {stops}: {:?}", others.difference(&left));
        // As long as anything is left, something says that it has to go.
        assert!(left == others || rows(home.path(), "hub.db", place.id) > 0, "stop {stops}: {:?}", left.difference(&others));
        if ended.success() {
            break;
        }
        assert_eq!(ended.code(), Some(PULLED));
    }
    assert!(stops > 15, "{stops}");
    assert_eq!(files(home.path()), others);
    assert_eq!([rows(home.path(), "hub.db", place.id), rows(home.path(), "backups/hub.db", place.id)], [0, 0]);
    // The name is free, and what has it now is another one.
    let hub = Hub::open(home.path()).unwrap();
    hub.begin("pat", "p").unwrap();
    assert!(find(&hub, "p").id > place.id);
    assert_eq!(hub.people.team(find(&hub, "p").id).unwrap(), ["pat"]);
}

#[test]
fn nothing_outside_of_the_hub_is_deleted_whatever_lies_in_it() {
    let home = full();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir(outside.path().join("p")).unwrap();
    fs::write(outside.path().join("p/mine"), "mine").unwrap();
    let hub = Hub::open(home.path()).unwrap();
    let place = find(&hub, "p");
    hub.take_off(&place, &pat()).unwrap();
    let slots = home.path().join("hub/slots");
    fs::rename(&slots, home.path().join("aside")).unwrap();
    std::os::unix::fs::symlink(outside.path(), &slots).unwrap();
    // The folder is a link, and then something in it is one.
    assert!(hub.delete_now(&place, &pat()).is_err());
    fs::remove_file(&slots).unwrap();
    fs::create_dir(&slots).unwrap();
    std::os::unix::fs::symlink(outside.path().join("p"), slots.join("p")).unwrap();
    hub.delete_old().unwrap();
    assert_eq!((rows(home.path(), "hub.db", place.id), fs::read_dir(&slots).unwrap().count()), (0, 0));
    assert_eq!(fs::read_to_string(outside.path().join("p/mine")).unwrap(), "mine");
    // No name leads anywhere else either.
    let other = find(&hub, "p-1");
    for name in ["../p", "/tmp/p", "..", "a/b"] {
        hub.people.write(|db| Ok(db.execute("UPDATE projects SET gone = 0, file = ?2 WHERE id = ?1", (other.id, name))?)).unwrap();
        assert!(hub.delete_old().is_err(), "{name}");
    }
}

#[test]
fn a_hub_that_deletes_by_itself_is_in_nobodys_way_and_never_takes_the_next_project_of_that_name() {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    hub.people.home("pat").unwrap();
    std::thread::scope(|scope| {
        let person = scope.spawn(|| {
            for round in 0..30 {
                hub.begin("pat", "p").unwrap();
                let place = find(&hub, "p");
                assert!(hub.enter(&place).is_ok(), "round {round}");
                hub.take_off(&place, &pat()).unwrap();
                hub.delete_now(&place, &pat()).unwrap();
            }
        });
        // Also if something goes wrong there, or this would never end.
        while !person.is_finished() {
            hub.delete_old().unwrap();
        }
    });
}

#[test]
fn for_seven_days_only_its_owner_brings_a_project_back_and_then_nobody() {
    let world = World::with(&[("a.txt", "one")]);
    let (hub, owner) = (&world.hub, world.hub.people.home("").unwrap());
    let me = Caller { name: owner.clone(), owner: owner.clone(), person: true, ..Caller::default() };
    world.shared_with("ben");
    let find = |who: &str| hub.people.find(&format!("{owner}/test"), Some(who));
    let (mine, bens) = (find(&owner).unwrap(), find("ben").unwrap());
    let agent = Caller { name: "ann".into(), person: false, ..me.clone() };
    let refused = hub.take_off(&mine, &agent).unwrap_err();
    assert!(refused.is("only_people") && refused.message.contains("on its page"), "{refused:?}");
    assert!(hub.take_off(&bens, &Caller { name: "ben".into(), owner: "ben".into(), ..me.clone() }).unwrap_err().is("only_owner"));
    hub.take_off(&mine, &me).unwrap();
    // Also whoever has found it before.
    for place in [&mine, &bens] {
        assert!(hub.enter(place).err().unwrap().is("taken_off"));
    }
    assert!(find("ben").unwrap_err().is("taken_off"));
    assert!(hub.begin(&owner, "test").err().unwrap().is("exists"));
    assert!(hub.projects().unwrap().is_empty() && hub.people.projects_of("ben").unwrap().is_empty());
    hub.delete_old().unwrap();
    let days_ago = |days: i64| hub.people.write(|db| Ok(db.execute("UPDATE projects SET gone = ?1", (now() - days * WEEK / 7 + 60_000,))?)).unwrap();
    days_ago(7);
    hub.bring_back(&find(&owner).unwrap(), &me).unwrap();
    assert_eq!(world.hub.enter(&find("ben").unwrap()).unwrap().read(|view| view.head()).unwrap().summary, "The first files");
    hub.take_off(&mine, &me).unwrap();
    days_ago(8);
    assert!(hub.bring_back(&mine, &me).unwrap_err().is("no_project"));
    assert!(find(&owner).unwrap_err().is("no_project") && find("ben").unwrap_err().is("no_project"));
}

#[test]
fn whoever_only_has_a_token_takes_nothing_off_and_deletes_nothing() {
    for (what, touch) in [("off", true), ("delete", true), ("on", false)] {
        assert_eq!(needs_touch("POST", &format!("/ben/site/{what}")), touch, "{what}");
    }
}
