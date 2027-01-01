//! A project that nobody asks for is closed, and nobody can tell.

use super::server::{Running, others_wait_for, soon};
use super::storm::{Dice, storms};
use super::world::Agent;
use knujia_core::commands::Call;
use knujia_core::{Hash, err};
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind};
use knujia_core::wire::pack;
use knujia_hub::hub::{MOST_PROJECTS, MOST_ROOM};
use knujia_hub::people::{MOST_AGENTS, add_person};
use knujia_hub::server::{BESIDE, Server};
use knujia_hub::team::{Newcomer, PATIENCE};
use knujia_hub::open::MOST_OPEN;
use knujia_hub::{Caller, Hub, Project, QUIET, Topic, care::weight, clones};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// SQLite takes the log away with the last connection to a file.
fn has_files_open(hub: &Running) -> bool {
    ["db", "index"].iter().any(|end| hub.home().join(format!("hub/projects/p.{end}-wal")).exists())
}

/// Nobody has asked for ten minutes.
fn forget(hub: &Running) {
    let memory = hub.project().memory.clone();
    *memory.asked.lock() = None;
    memory.bell.ring([Topic::Landing]);
    soon("the closing", || {
        hub.server.hub.open.opened.notify_one();
        hub.server.hub.is_open("p").is_none()
    });
}

#[test]
fn a_project_that_nobody_asks_for_is_closed_and_the_next_call_opens_it() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    assert_eq!(hub.call(&ann, "start", json!({ "what": "Paint" })).json()["reply"]["you"], "ann");
    assert!(has_files_open(&hub));
    let clock = hub.project().memory.presence.clock();
    forget(&hub);
    soon("the end of its files", || !has_files_open(&hub));
    let shown = hub.call(&ann, "show", json!({})).json().to_string();
    assert!(shown.contains("Paint"), "{shown}");
    let now = hub.project().memory.presence.clock();
    assert!(now >= clock && now < clock + Duration::from_secs(300), "the clock of a project goes on: {clock:?}, {now:?}");
    // Somebody has just asked, so it stays.
    assert!(!hub.project().memory.is_quiet(QUIET));
}

#[test]
fn whoever_waits_for_a_closed_project_hears_what_happens_in_it() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    others_wait_for(&hub, &ann);
    std::thread::scope(|threads| {
        let waits = threads.spawn(|| hub.call(&ben, "start", json!({})).json());
        soon("ben", || hub.project().memory.bell.waits(&Topic::Inbox("ben".into())));
        forget(&hub);
        assert!(!waits.is_finished());
        hub.call(&ann, "say", json!({ "to": "ben", "text": "The roof is yours." }));
        let heard = waits.join().unwrap().to_string();
        assert!(heard.contains("The roof is yours."), "{heard}");
    });
}

#[test]
fn a_folder_that_asks_again_and_again_opens_nothing() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let ask = || hub.post("/api/p/p/keep", &hub.person, &json!({ "args": {}, "desk": { "workspace": null, "tree": *EMPTY_TREE } }));
    let closed = || {
        hub.server.hub.open.opened.notify_one();
        hub.server.hub.is_open("p").is_none()
    };
    forget(&hub);
    // The first times something may still have been written after it.
    soon("the same answer", || {
        let first = ask();
        assert_eq!(first.status, 200, "{}", String::from_utf8_lossy(&first.body));
        soon("the closing", closed);
        ask().body == first.body && closed()
    });
    // Whatever is written may change the answer.
    hub.call(&ann, "say", json!({ "text": "Good morning." }));
    forget(&hub);
    ask();
    assert!(hub.server.hub.is_open("p").is_some());
}

/// Every five seconds, as long as their computer is on.
#[test]
fn the_folders_of_a_person_open_nothing_as_long_as_nothing_happens() {
    let hub = Running::new();
    hub.agent("ann");
    let folders = [1, 2].map(|stamp| json!({ "args": {}, "desk": { "workspace": null, "tree": *EMPTY_TREE, "stamp": stamp } }));
    let is_known = |ask: &serde_json::Value| hub.server.hub.memory(&hub.server.hub.people.of_file("p").unwrap()).same("kim", Hash::of(ask.to_string().as_bytes())).is_some();
    forget(&hub);
    let mut opened = vec![];
    for _ in 0..6 {
        for ask in &folders {
            opened.push(!is_known(ask));
            assert_eq!(hub.post("/api/p/p/keep", &hub.person, ask).status, 200);
            soon("the closing", || {
                hub.server.hub.open.opened.notify_one();
                hub.server.hub.is_open("p").is_none()
            });
        }
    }
    assert!(!opened[4..].contains(&true), "{opened:?}");
}

/// On a busy computer what goes on by itself waits for its place. If the project was closed meanwhile, it would have to be
/// opened again for that, and would never come to rest.
#[test]
fn nothing_is_closed_while_something_of_it_waits_for_its_place() {
    let hub = Running::new();
    hub.agent("ann");
    forget(&hub);
    let project = hub.server.hub.reach_file("p").unwrap();
    let memory = project.memory.clone();
    soon("its first work", || project.busy.load(Ordering::Relaxed) == 0);
    let wait = |permits| tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(hub.server.beside.clone().acquire_many_owned(permits)).unwrap();
    let all = wait(BESIDE as u32);
    drop(project);
    memory.bell.ring([Topic::Landing]);
    // By then it waits. If it doesn't, on a very busy computer, this shows nothing.
    std::thread::sleep(Duration::from_millis(200));
    hub.server.hub.close(Duration::ZERO);
    drop(all);
    // Whoever waited was first.
    drop(wait(BESIDE as u32));
    assert!(memory.look_again.lock().is_none());
    soon("the closing", || {
        hub.server.hub.open.opened.notify_one();
        hub.server.hub.is_open("p").is_none()
    });
}

/// Nobody rings when somebody has been silent for half an hour.
#[test]
fn what_waits_for_somebody_who_leaves_lands_also_when_the_project_is_closed() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    let project = hub.project();
    hub.call(&hub.person, "policy", json!({ "set": { "approvals": 1 } })).reply();
    let mut author = Agent::of(&project, "ann");
    author.write("a.txt", "1\n");
    assert!(author.land("The first")["handed_in"].is_string());
    // It makes the checks weaker, so it needs a yes as long as there is somebody who could give it.
    project.write(|tx| tx.run("UPDATE submissions SET detail = json_set(detail, '$.weaker', json('[\"a rule is gone\"]')) WHERE state = 'open'", ())).unwrap();
    hub.call(&hub.person, "policy", json!({ "set": { "approvals": 0 } })).reply();
    [&ann, &ben].iter().for_each(|who| _ = hub.call(who, "show", json!({})).reply());
    drop((author, project));
    let memory = hub.project().memory.clone();
    hub.project().back_up(&hub.home().join("hub/backups/projects/p.db"), &|| false).unwrap();
    forget(&hub);
    assert!(!hub.server.hub.is_due("p"));
    let at = memory.look_again.lock().take().expect("a time to look at it again");
    let left = at.saturating_duration_since(Instant::now());
    assert!(left > PATIENCE / 2 && left < PATIENCE * 2, "{left:?}");
    // That time is over.
    *memory.presence.skipped.lock() += PATIENCE;
    *memory.look_again.lock() = Some(Instant::now());
    assert!(hub.server.hub.is_due("p"));
    let project = hub.server.hub.reach_file("p").unwrap();
    // As a round does.
    memory.bell.ring([Topic::Landing]);
    soon("the landing", || project.read(|view| view.head()).unwrap().summary == "The first");
}

#[test]
fn what_was_wrong_with_a_project_is_known_after_it_was_closed() {
    let hub = Running::new();
    hub.agent("ann");
    hub.project().went("reading", &Err(err!("damaged", "Something is gone.")));
    let damaged = hub.project().is_damaged();
    forget(&hub);
    assert!(damaged && hub.project().is_damaged());
}

#[test]
fn a_hub_with_many_projects_opens_one_after_the_other() {
    const MANY: usize = 12;
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    (0..MANY).for_each(|i| _ = hub.create(&format!("p{i}")).unwrap());
    drop(hub);
    let hub = Running::at(home, Default::default());
    let (mut most, mut seen) = (0, std::collections::BTreeSet::new());
    soon("all of them", || {
        let open: Vec<_> = (0..MANY).filter(|i| hub.server.hub.is_open(&format!("p{i}")).is_some()).collect();
        most = most.max(open.len());
        seen.extend(open);
        seen.len() == MANY
    });
    assert!(most <= 2, "{most} at once");
    soon("the end", || (0..MANY).all(|i| hub.server.hub.is_open(&format!("p{i}")).is_none()));
}

/// Somebody who walks through all public projects asks for each of them once.
#[test]
fn only_so_many_projects_are_open_however_many_are_asked_for() {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    let many = 2 * MOST_OPEN;
    for i in 0..many {
        hub.create(&format!("p{i}")).unwrap();
        hub.open.new_ones();
        hub.close(Duration::ZERO);
    }
    // Somebody has the first in their hands all the time.
    let first = hub.project("p0").unwrap();
    let count = || (0..many).filter(|i| hub.is_open(&format!("p{i}")).is_some()).count();
    for i in 1..many {
        hub.project(&format!("p{i}")).unwrap();
        hub.open.new_ones();
        // The one that was just opened, and the first.
        assert!(count() <= MOST_OPEN + 2, "{} are open", count());
    }
    assert!(count() >= MOST_OPEN);
    assert!(hub.is_open("p0").is_some_and(|still| Arc::ptr_eq(&still, &first)));
    assert!(hub.is_open("p1").is_none() && hub.is_open(&format!("p{}", many - 1)).is_some(), "the quietest go first");
}

#[test]
fn nobody_has_more_than_fifty_projects_on_a_hub_for_others() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::open(home.path()).unwrap();
    server.person("kim", None).unwrap();
    server.hub.people.write(|db| add_person(db, "ben")).unwrap();
    for i in 0..MOST_PROJECTS {
        server.hub.begin("kim", &format!("p{i}")).unwrap();
        server.hub.open.new_ones();
        server.hub.close(Duration::ZERO);
    }
    server.hub.begin("kim", "on-ones-own-computer").unwrap();
    server.publish("https://hub.example.org", &"f".repeat(32)).unwrap();
    assert!(server.hub.begin("kim", "one-more").err().unwrap().is("too_many"));
    server.hub.begin("ben", "shop").unwrap();
}

/// A hub for others where the projects of kim take this much together. The other one, which is closed, has nearly all.
fn filled(room: u64) -> (Running, String) {
    let hub = Running::new();
    hub.server.publish("https://hub.example.org", &"f".repeat(32)).unwrap();
    let ann = hub.agent("ann");
    hub.server.hub.begin("kim", "large").unwrap();
    let large = hub.server.hub.people.of_file("large").unwrap();
    let memory = hub.server.hub.memory(&large);
    soon("the end of its beginning", || memory.bytes.load(Ordering::Relaxed) > 0 && hub.project().memory.bytes.load(Ordering::Relaxed) > 0);
    memory.asked.lock().take();
    soon("the closing", || {
        memory.bell.ring([Topic::Landing]);
        hub.server.hub.open.opened.notify_one();
        // Nobody finds it any more while its files are still being closed, and that changes what they weigh.
        let writes = |end| hub.home().join("hub/projects").join(format!("large.{end}")).exists();
        hub.server.hub.is_open("large").is_none() && !writes("db-wal") && !writes("index-wal")
    });
    memory.bytes.store(room, Ordering::Relaxed);
    (hub, ann)
}

fn code(answer: &super::server::Answer) -> (u16, String) {
    (answer.status, answer.json()["code"].as_str().unwrap_or_default().to_string())
}

#[test]
fn whoever_has_filled_their_room_can_still_say_and_finish_something() {
    let (hub, ann) = filled(MOST_ROOM);
    let full = (507, "no_room".to_string());
    let send = |size: usize| {
        let mut dice = Dice(7);
        let data: Vec<u8> = (0..size).map(|_| dice.roll(256) as u8).collect();
        hub.send("POST", "/api/p/p/blobs", &format!("authorization: Bearer {ann}\r\n"), &pack(&json!({}), &[(Hash::of(&data), data.into())]).unwrap())
    };
    assert_eq!(code(&send(100_000)), full);
    // Words and names take room, too, without any file.
    assert_eq!(code(&hub.call(&ann, "task", json!({ "title": "Bake", "spec": "marzipan ".repeat(20_000) }))), full);
    let file = serde_json::to_value(FileRef { kind: Kind::File, hash: Hash::of(b"x") }).unwrap();
    let edits: serde_json::Map<_, _> = (0..2000).map(|n| (format!("dir/a-file-that-is-empty-{n}"), file.clone())).collect();
    let desk = json!({ "workspace": null, "tree": *EMPTY_TREE, "stamp": 1, "turn": 1, "edits": edits });
    for command in ["save", "show", "keep"] {
        assert_eq!(code(&hub.post(&format!("/api/p/p/{command}"), &ann, &json!({ "args": if command == "save" { json!({ "note": "Many" }) } else { json!({}) }, "desk": desk }))), full, "{command}");
    }
    assert_eq!(send(100).status, 200);
    assert_eq!(hub.call(&ann, "start", json!({ "what": "Tidy up" })).status, 200);
    // Many small ones don't go on for ever.
    let large = hub.server.hub.people.of_file("large").unwrap();
    hub.server.hub.memory(&large).bytes.store(MOST_ROOM * 4, Ordering::Relaxed);
    assert_eq!(code(&hub.call(&ann, "say", json!({ "text": "Hello" }))), full);
    assert_eq!(code(&hub.post("/api/join", &hub.person, &json!({ "project": "p", "name": "one-more" }))), full);
    assert_eq!(hub.call(&ann, "show", json!({})).status, 200);
}

/// Each name of a commit has a pack of its own, and anybody can make up as many as they want.
#[test]
fn all_that_was_sent_of_histories_counts_together() {
    let hub = filled(0).0;
    let send = |head: char| {
        let data: std::sync::Arc<[u8]> = vec![7; 100_000].into();
        let body = pack(&json!({ "head": head.to_string().repeat(40), "at": 0 }), &[(Hash::of(&data), data)]).unwrap();
        code(&hub.send("POST", "/api/p/large/history", &format!("authorization: Bearer {}\r\n", hub.person), &body))
    };
    assert_eq!(send('a').0, 200);
    let large = hub.server.hub.people.of_file("large").unwrap();
    let bytes = || hub.server.hub.memory(&large).bytes.load(Ordering::Relaxed);
    let before = bytes();
    assert_eq!(send('b').0, 200);
    assert!(bytes() >= before + 100_000);
    // Measured anew, they are still there.
    hub.server.hub.memory(&large).bytes.store(0, Ordering::Relaxed);
    assert_eq!(send('c').0, 200);
    assert!(bytes() >= 300_000);
    hub.server.hub.memory(&large).bytes.store(MOST_ROOM, Ordering::Relaxed);
    assert_eq!(send('d').1, "no_room");
}

#[test]
fn whoever_is_far_over_their_room_can_still_land_that_thousands_of_files_are_gone() {
    let (hub, token) = filled(MOST_ROOM * 2);
    let mut ann = Agent::new(&hub.project(), Caller { name: "ann".into(), owner: "kim".into(), ..Caller::default() });
    ann.write("a.txt", "1\n");
    (0..2000).for_each(|n| ann.write(&format!("modules/a-library-of-somebody-else/{n}.js"), ""));
    ann.land("Bring a library");
    ann.files.retain(|path, _| path == "a.txt");
    let (desk, _) = ann.desk();
    let body = json!({ "args": { "summary": "Take it out", "why": "Nobody needs it" }, "desk": desk });
    assert!(body.to_string().len() > 64 << 10);
    assert_eq!(hub.call(&token, "say", json!({ "text": "I make room" })).status, 200);
    let answer = hub.post("/api/p/p/land", &token, &body);
    assert_eq!(answer.status, 200, "{}", answer.json());
    soon("the landing", || hub.project().read(|view| view.head()).unwrap().summary == "Take it out");
}

#[test]
fn what_came_in_counts_before_it_is_measured() {
    let (hub, ann) = filled(1);
    let large = hub.server.hub.people.of_file("large").unwrap();
    let own = hub.project().memory.bytes.load(Ordering::Relaxed);
    hub.server.hub.memory(&large).bytes.store(MOST_ROOM - own - 1_000_000, Ordering::Relaxed);
    let bake = || hub.call(&ann, "task", json!({ "title": "Bake", "spec": "marzipan ".repeat(60_000) })).status;
    let done: Vec<u16> = (0..4).map(|_| bake()).collect();
    assert_eq!((done[0], done[3]), (200, 507), "{done:?}");
}

#[test]
fn a_project_weighs_what_its_files_take_also_when_it_is_closed() {
    let (hub, ann) = filled(0);
    let large = hub.server.hub.people.of_file("large").unwrap();
    let git = hub.home().join("hub/git/large.git/objects/pack");
    std::fs::create_dir_all(&git).unwrap();
    std::fs::File::create(git.join("pack-1.pack")).unwrap().set_len(MOST_ROOM).unwrap();
    assert_eq!(code(&hub.call(&ann, "task", json!({ "title": "Bake", "spec": "marzipan ".repeat(20_000) }))).1, "no_room");
    assert!(hub.server.hub.memory(&large).bytes.load(Ordering::Relaxed) > MOST_ROOM && hub.server.hub.is_open("large").is_none());
    // What everybody may clone is a second repository. Strangers cause the answers next to it, so those don't count.
    let dir = hub.home().join("hub");
    let before = weight(&dir, "large");
    for (of, size) in [("1-abc.git", 5_000), ("1-abc-def", 70_000)] {
        let of = clones::place(&dir, "large").join(of);
        std::fs::create_dir_all(&of).unwrap();
        std::fs::File::create(of.join("pack-1.pack")).unwrap().set_len(size).unwrap();
    }
    assert_eq!(weight(&dir, "large"), before + 5_000);
}

#[test]
fn a_hub_for_others_knows_only_so_many_agents_of_somebody() {
    let (hub, ann) = filled(0);
    let join = |i: i64| hub.post("/api/join", &hub.person, &json!({ "project": "p", "name": format!("a{i}") })).json()["token"].as_str().unwrap().to_string();
    let tokens: Vec<String> = (0..MOST_AGENTS).map(join).collect();
    assert_eq!(code(&hub.call(&ann, "show", json!({}))).0, 401);
    assert!([&tokens[0], &tokens[tokens.len() - 1], &hub.person].iter().all(|token| hub.call(token, "show", json!({})).status == 200));
}

/// Several call at once while it is closed again and again. Nothing gets lost, nothing happens twice, and it is never
/// open twice.
fn storm(seed: u64) {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    hub.create("p").unwrap();
    let place = hub.people.of_file("p").unwrap();
    let close = || {
        hub.open.new_ones();
        hub.close(Duration::ZERO);
    };
    let opened = AtomicUsize::new(0);
    let open: Mutex<Vec<Weak<Project>>> = Mutex::default();
    let mut all = vec![];
    for wave in 0..2 {
        let is_over = AtomicBool::new(false);
        let callers = wave * 4..wave * 4 + 4;
        all.extend(callers.clone().flat_map(|n| (0..8).map(move |i| format!("{n}-{i}"))));
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let mut dice = Dice(seed ^ wave);
                while !is_over.load(Ordering::Relaxed) {
                    close();
                    std::thread::sleep(Duration::from_micros(dice.roll(2000) as u64));
                }
            });
            let callers: Vec<_> = callers
                .map(|n| {
                    let (hub, place, open, opened) = (&hub, &place, &open, &opened);
                    threads.spawn(move || {
                        let mut dice = Dice(seed ^ (n + 1) << 32);
                        let who = hub.enter(place).unwrap().join(&Newcomer { name: Some(format!("a{n}")), ..Newcomer::default() }).unwrap();
                        for i in 0..8 {
                            let project = hub.reach(place).unwrap();
                            {
                                let mut open = open.lock();
                                open.retain(|other| other.strong_count() > 0);
                                if !open.iter().any(|other| std::ptr::eq(other.as_ptr(), Arc::as_ptr(&project))) {
                                    open.push(Arc::downgrade(&project));
                                    opened.fetch_add(1, Ordering::Relaxed);
                                }
                                assert_eq!(open.len(), 1, "seed {seed}: open twice");
                            }
                            // The same call twice, because its answer got lost.
                            for _ in 0..=dice.roll(2) {
                                project.call(&who, &format!("{n}-{i}"), &Call::read("task", json!({ "title": format!("{n}-{i}") })).unwrap(), None, &Default::default()).unwrap();
                            }
                            drop(project);
                            std::thread::sleep(Duration::from_micros(dice.roll(3000) as u64));
                        }
                    })
                })
                .collect();
            let ended: Vec<_> = callers.into_iter().map(|caller| caller.join()).collect();
            is_over.store(true, Ordering::Relaxed);
            assert!(ended.iter().all(Result::is_ok), "seed {seed}");
        });
        // On a busy computer somebody always has a call under way. Now nobody has, and the next wave opens it again.
        soon("a closing", || {
            close();
            hub.is_open("p").is_none()
        });
    }
    let mut titles: Vec<String> = hub.reach(&place).unwrap().read(|view| view.column("SELECT title FROM tasks", ())).unwrap();
    titles.sort_unstable();
    all.sort_unstable();
    assert_eq!(titles, all, "seed {seed}");
    assert!(opened.into_inner() > 1, "seed {seed}: it was never closed");
}

#[test]
fn however_calls_and_closings_fall_together_nothing_is_lost() {
    storms().for_each(storm);
}
