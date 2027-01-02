//! The hub is away for longer than anybody waits: a train, a tunnel that is shut, a month that is used up. Agents go
//! on, and what they have asked for gets there by itself.

use crate::player::{Player, wait_for};
use crate::world::{Tunnel, Weather, World};
use knujia_core::objects::{Source, find};
use knujia_hub::Hub;
use knujia_hub::rows::Change;
use std::collections::HashMap;
use std::fs;

/// What an agent's changes are called, with what a file of its had in each, and what it said. Oldest first.
fn arrived(world: &World, name: &str) -> (Vec<(String, String)>, Vec<String>) {
    let project = Hub::open(&world.home()).unwrap().project("p").unwrap();
    project.read(|view| {
        let mut changes = vec![];
        for change in view.all::<Change>("WHERE agent = ?1 ORDER BY id", (name,))? {
            let file = find(view, change.tree, &format!("{name}.txt"))?.map(|file| view.blob(file.hash)).transpose()?.unwrap_or_default();
            changes.push((change.summary, String::from_utf8_lossy(&file).into_owned()));
        }
        Ok((changes, view.column("SELECT text FROM messages WHERE sender = ?1 ORDER BY id", (name,))?))
    })
    .unwrap()
}

/// What it asked for while the hub was away.
fn waiting(player: &Player) -> usize {
    fs::read_dir(player.dir.join(".knujia/desk/later")).map_or(0, |all| all.flatten().filter(|entry| entry.file_name().len() == 45).count())
}

fn is_kept(player: &Player, words: &[&str]) {
    let before = waiting(player);
    let said = player.ok(words);
    assert!(said["away"].as_str().is_some_and(|away| away.contains("kept here")), "{words:?}: {said}");
    assert_eq!(waiting(player), before + 1, "{words:?}");
}

fn news(player: &Player) -> String {
    player.ok(&["show"])["news"].to_string()
}

fn pairs(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter().map(|(summary, text)| (summary.to_string(), text.to_string())).collect()
}

#[test]
fn what_was_asked_for_while_the_hub_was_away_gets_there_once_and_in_order() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (far.agent("kim"), far.agent("ben"));
    kim.start("One");
    ben.start("Three");
    tunnel.close();

    let picture = far.dir.with_file_name("proof.png");
    fs::write(&picture, b"\x89PNG\r\n\x1a\nwhatever").unwrap();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["land", "One", "Because.", "--proof", picture.to_str().unwrap()]);
    kim.write("kim.txt", "2\n");
    is_kept(&kim, &["say", "One is on its way.", "--show", picture.to_str().unwrap()]);
    ben.write("ben.txt", "3\n");
    is_kept(&ben, &["land", "Three", "Because."]);
    // Its computer fails, and nobody types anything after that.
    far.ok(&["stop"]);
    far.serve("");
    far.kill();
    far.serve("");
    is_kept(&kim, &["land", "Two", "Because."]);
    kim.write("kim.txt", "half of what comes next\n");
    // There is nothing to land here. That holds nobody up.
    is_kept(&ben, &["land", "Nothing", "Because."]);
    is_kept(&ben, &["say", "Three is on its way."]);
    // Whoever needs an answer hears what works.
    let said = kim.say(&["start"]);
    assert!(!said.ok && said.reply.to_string().contains("Go on in this directory"), "{}", said.reply);
    assert_eq!(arrived(&world, "kim"), (vec![], vec![]));

    tunnel.open();
    wait_for("everything", || waiting(&kim) + waiting(&ben) == 0);
    assert_eq!(arrived(&world, "kim"), (pairs(&[("One", "1\n"), ("Two", "2\n")]), vec!["One is on its way.".into()]));
    assert_eq!(arrived(&world, "ben"), (pairs(&[("Three", "3\n")]), vec!["Three is on its way.".into()]));
    let proof: Vec<String> = Hub::open(&world.home()).unwrap().project("p").unwrap().read(|view| view.column("SELECT proof FROM submissions WHERE summary = 'One'", ())).unwrap();
    assert!(proof.len() == 1 && proof[0].contains("image/png"), "{proof:?}");
    let shown: Vec<String> = Hub::open(&world.home()).unwrap().project("p").unwrap().read(|view| view.column("SELECT said || ' ' || name FROM points", ())).unwrap();
    assert_eq!(shown, ["proof.png image/png"]);

    let (kims, bens) = (news(&kim), news(&ben));
    assert!(["One", "Two"].iter().all(|title| kims.contains(&format!("land \\\"{title}\\\": it is on trunk as C"))), "{kims}");
    assert!(bens.contains("land \\\"Three\\\"") && bens.matches("No edits to land").count() == 1, "{bens}");
    assert_eq!(kim.read("kim.txt"), "half of what comes next\n");
    kim.land("Next");
    assert_eq!(world.trunk()["kim.txt"], "half of what comes next\n");
}

#[test]
fn a_changed_env_stays_here_while_the_hub_is_away_and_holds_nothing_up() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    kim.write(".env", "KEY=made-up-1\n");
    kim.land("A key");
    tunnel.close();
    // What its values were before is only known to the hub, so it can't be sealed now.
    kim.write(".env", "KEY=made-up-2\n");
    kim.write("kim.txt", "1\n");
    let said = kim.ok(&["land", "Two", "Because."]);
    assert!(said["away"].is_string() && said["not_saved"][0].as_str().is_some_and(|file| file.starts_with(".env: stays on this computer")), "{said}");
    tunnel.open();
    wait_for("the landing", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim").0.last().unwrap(), &("Two".to_string(), "1\n".to_string()));
    assert_eq!(kim.read(".env"), "KEY=made-up-2\n");
    let said = kim.land("The key too");
    assert!(said.get("landed").is_some() && said.get("not_saved").is_none(), "{said}");
}

#[test]
fn what_isnt_an_answer_to_a_kept_call_leaves_it_where_it_is_and_is_shown() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (far.agent("kim"), far.agent("ben"));
    kim.start("One");
    ben.start("Three");
    tunnel.close();
    // One has a proof, and the other one doesn't.
    let picture = far.dir.with_file_name("proof.png");
    fs::write(&picture, b"\x89PNG\r\n\x1a\nwhatever").unwrap();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["land", "One", "Because.", "--proof", picture.to_str().unwrap()]);
    ben.write("ben.txt", "3\n");
    is_kept(&ben, &["land", "Three", "Because."]);
    let all = |player: &Player| {
        let mut names: Vec<_> = fs::read_dir(player.dir.join(".knujia/desk/later")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let kept = [all(&kim), all(&ben)];
    tunnel.is(Weather::Says(409, "unsure"));
    tunnel.open();
    for (weather, why) in [
        (Weather::Says(409, "unsure"), "unsure"),
        (Weather::Says(500, "damaged"), "damaged"),
        (Weather::Says(404, "no_project"), "no_project"),
        (Weather::Says(408, "slow"), "slow"),
        (Weather::Says(507, "no_room"), "no_room"),
        (Weather::Stranger(404), "Something else"),
        (Weather::Stranger(200), "Something else"),
    ] {
        tunnel.is(weather);
        for (player, kept) in [&kim, &ben].into_iter().zip(&kept) {
            for words in [&["show"][..], &["land", "Two", "Because."], &["say", "Two."]] {
                let said = player.say(words);
                let text = said.reply.to_string();
                assert!(!said.ok && text.contains(why) && text.contains("is still kept here") && !text.contains("gets there by itself"), "{weather:?} {words:?}: {text}");
                assert_eq!(all(player), *kept, "{weather:?} {words:?}: {text}");
            }
        }
    }
    tunnel.is(Weather::Clear);
    wait_for("everything", || [&kim, &ben].iter().all(|player| player.say(&["show"]).ok && waiting(player) == 0));
    assert_eq!(arrived(&world, "kim"), (pairs(&[("One", "1\n")]), vec![]));
    assert_eq!(arrived(&world, "ben"), (pairs(&[("Three", "3\n")]), vec![]));
}

#[test]
fn a_line_that_breaks_off_is_told_in_plain_words() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    tunnel.is(Weather::Deaf);
    let said = kim.say(&["show"]).reply.to_string();
    assert!(said.contains("does not answer: the connection broke off."), "{said}");
}

#[test]
fn a_landing_that_a_full_hub_does_not_take_holds_up_nobody_who_only_reads() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (far.agent("kim"), far.agent("ben"));
    kim.start("One");
    ben.start("Two");
    tunnel.close();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["land", "One", "Because."]);
    tunnel.is(Weather::Full);
    tunnel.open();
    ben.ok(&["say", "@kim How is it going?"]);
    let said = kim.ok(&["show"]);
    assert!(said["news"].to_string().contains("How is it going") && said["directory"].as_str().unwrap().contains("no_room"), "{said}");
    for words in [&["say", "@ben Well."][..], &["start"]] {
        let said = kim.say(words);
        assert!(!said.ok && said.reply["error"]["code"] == "no_room", "{}", said.reply);
    }
    assert_eq!(waiting(&kim), 1);
    tunnel.is(Weather::Clear);
    wait_for("the landing", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim").0, pairs(&[("One", "1\n")]));
}

#[test]
fn a_proof_stays_here_until_its_landing_has_an_answer() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (far.agent("kim"), far.agent("ben"));
    let proof = |name: &str| {
        let picture = far.dir.with_file_name(format!("{name}.png"));
        fs::write(&picture, format!("\x7fPNG of {name}")).unwrap();
        picture.to_str().unwrap().to_owned()
    };
    let later = |player: &Player| -> Vec<String> {
        let all = fs::read_dir(player.dir.join(".knujia/desk/later")).map_or(vec![], |all| all.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect());
        all.into_iter().filter(|name| name.starts_with("named-")).collect()
    };
    for player in [&kim, &ben] {
        player.start("One");
        player.write("a.txt", "one\n");
    }
    // One is asked for while nobody is there, and of the other one the answer gets lost.
    tunnel.is(Weather::Deaf);
    ben.write("ben.txt", "1\n");
    is_kept(&ben, &["land", "Ben", "Because.", "--proof", &proof("ben")]);
    tunnel.close();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["land", "Kim", "Because.", "--proof", &proof("kim")]);
    tunnel.is(Weather::Full);
    tunnel.open();
    for player in [&kim, &ben] {
        // The hub takes the picture, and not what it belongs to.
        assert_eq!(player.say(&["say", "Well?"]).reply["error"]["code"], "no_room");
        assert_eq!((waiting(player), later(player).len()), (1, 1));
    }
    tunnel.is(Weather::Clear);
    wait_for("both", || [&kim, &ben].iter().all(|player| waiting(player) == 0 && later(player).is_empty()));
    let project = Hub::open(&world.home()).unwrap().project("p").unwrap();
    let proofs: Vec<String> = project.read(|view| view.column("SELECT json_extract(detail, '$.proof') FROM changes WHERE id > 2 ORDER BY id", ())).unwrap();
    assert!(proofs.len() == 2 && proofs.iter().all(|proof| proof.contains("image/png")), "{proofs:?}");
}

#[test]
fn a_call_that_can_not_be_read_any_more_holds_up_nothing_and_its_agent_hears_of_it_once() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    tunnel.close();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["land", "One", "Because."]);
    is_kept(&kim, &["say", "One is on its way."]);
    let picture = far.dir.with_file_name("proof.png");
    fs::write(&picture, b"\x89PNG\r\n\x1a\nwhatever").unwrap();
    kim.write("kim.txt", "2\n");
    is_kept(&kim, &["land", "Two", "Because.", "--proof", picture.to_str().unwrap()]);
    is_kept(&kim, &["say", "And this is the end."]);
    let later = kim.dir.join(".knujia/desk/later");
    let second = fs::read_dir(&later).unwrap().map(|entry| entry.unwrap().path()).find(|path| path.file_name().unwrap().to_string_lossy().starts_with("00000000000000000002-")).unwrap();
    fs::write(&second, &fs::read(&second).unwrap()[..20]).unwrap();
    let proof = fs::read_dir(&later).unwrap().map(|entry| entry.unwrap().path()).find(|path| path.file_name().unwrap().to_string_lossy().starts_with("named-")).unwrap();
    fs::remove_file(proof).unwrap();
    tunnel.open();
    wait_for("the rest", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim"), (pairs(&[("One", "1\n")]), vec!["And this is the end.".into()]));
    let said = kim.ok(&["show"]);
    // The proof of the third one is gone, and that one says so as an answer.
    assert!(said["news"].to_string().contains("land \\\"Two\\\": ") && !said["news"].to_string().contains("Two\\\": it is on trunk"), "{said}");
    assert!(said["lost"].as_str().is_some_and(|lost| lost.starts_with("1 of the calls")), "{said}");
    assert!(kim.ok(&["show"]).get("lost").is_none());
    assert_eq!(fs::read_dir(&later).unwrap().count(), 0);
}

#[test]
fn what_is_edited_for_a_task_that_began_while_the_hub_was_away_lands_with_it() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    tunnel.close();
    for (title, text) in [("One", "1\n"), ("Two", "2\n"), ("Three", "3\n")] {
        if title != "One" {
            is_kept(&kim, &["task", "--title", title]);
        }
        kim.write("kim.txt", text);
        is_kept(&kim, &["land", title, "Because."]);
    }
    // One that needed no edits, and one more.
    is_kept(&kim, &["task", "--title", "Four"]);
    is_kept(&kim, &["task", "--state", "done", "--note", "Nothing to do."]);
    is_kept(&kim, &["task", "--title", "Five"]);
    kim.write("kim.txt", "5\n");
    is_kept(&kim, &["land", "Five", "Because."]);
    tunnel.open();
    wait_for("everything", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim").0, pairs(&[("One", "1\n"), ("Two", "2\n"), ("Three", "3\n"), ("Five", "5\n")]));
    let states: Vec<String> = Hub::open(&world.home()).unwrap().project("p").unwrap().read(|view| view.column("SELECT title || ': ' || state FROM tasks WHERE id > 1 ORDER BY id", ())).unwrap();
    assert_eq!(states, ["One", "Two", "Three", "Four", "Five"].map(|title| format!("{title}: done")));
}

/// `STORMS=100` has more, and `SEED=17` only that one.
#[test]
fn whatever_comes_in_between_every_landing_gets_to_trunk_or_comes_back_with_a_reason_once() {
    let number = |name: &str| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
    for seed in number("SEED").map_or(0..number("STORMS").unwrap_or(1), |seed| seed..seed + 1) {
        comes_and_goes(seed);
    }
}

const WEATHER: [Weather; 10] = [
    Weather::Clear,
    Weather::Says(409, "unsure"),
    Weather::Says(500, "internal"),
    Weather::Says(507, "no_room"),
    Weather::Says(404, "no_project"),
    Weather::Stranger(404),
    Weather::Stranger(200),
    Weather::Full,
    Weather::Half,
    Weather::Deaf,
];

fn comes_and_goes(seed: u64) {
    let mut dice = seed;
    let mut roll = |sides: u64| {
        dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (dice >> 33) % sides
    };
    let world = World::with(&[("a.txt", "one\n"), ("both.txt", "nobody\n"), ("both.bin", "\0nobody\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    far.ok(&["stop"]);
    far.serve("");
    let names = ["kim", "ben"];
    let players = names.map(|name| far.agent(name));
    players.iter().for_each(|player| _ = player.ok(&["save"]));
    // What was asked for and went well, or was kept: landings and what was said.
    let mut asked: [(Vec<String>, Vec<String>); 2] = Default::default();
    // What each has read, and how much of that before it asked for a landing.
    let mut read: [String; 2] = Default::default();
    let mut knew: HashMap<String, usize> = HashMap::new();
    let mut is_open = true;
    let mut did = vec![];
    for step in 0..24 {
        let i = roll(2) as usize;
        let (player, name, text) = (&players[i], names[i], format!("{} {step:02}", names[i]));
        let what = roll(13);
        did.push(format!("{step}: {what} by {name}"));
        read[i] += &player.read("both.bin");
        let before = read[i].len();
        let mut call = |words: &[&str]| {
            let said = player.say(words);
            read[i] += &said.reply.to_string();
            // Not every answer says whose version the other one is.
            if said.reply.to_string().contains("both.bin") {
                read[i] += &world.trunk()["both.bin"];
            }
            did.push(said.reply.to_string());
            said
        };
        match what {
            0..=3 => {
                player.write(&format!("{name}.txt"), &text);
                if roll(2) == 0 {
                    player.write("both.txt", &text);
                } else if player.read("both.txt").contains("<<<") {
                    player.write("both.txt", "settled\n");
                }
                if roll(2) == 0 {
                    player.write("both.bin", &format!("\0{text}\n"));
                }
                knew.insert(text.clone(), before);
                let said = call(&["land", &text, "Because."]);
                if said.reply.get("landed").or(said.reply.get("away")).is_some() {
                    asked[i].0.push(text);
                } else {
                    assert!(!said.ok || said.reply.get("not_landed").is_some(), "seed {seed}, {did:#?}");
                }
            }
            4 => {
                if call(&["say", &text]).ok {
                    asked[i].1.push(text);
                }
            }
            // The next landing brings something else.
            5 => player.write(&format!("{name}.txt"), "half"),
            6 => _ = call(&["save"]),
            7 => _ = call(&["task", "--title", &text]),
            8 => _ = call(&["task", "--state", "done", "--note", "Nothing to do."]),
            9 => {
                far.kill();
                far.serve("");
            }
            10 => {
                let weather = WEATHER[roll(WEATHER.len() as u64) as usize];
                did.push(format!("{weather:?}"));
                tunnel.is(weather);
            }
            _ => {
                if is_open { tunnel.close() } else { tunnel.open() }
                is_open = !is_open;
                did.push(format!("open: {is_open}"));
            }
        }
    }
    tunnel.is(Weather::Clear);
    if !is_open {
        tunnel.open();
    }
    wait_for("everything", || players.iter().all(|player| player.say(&["show"]).ok && waiting(player) == 0));
    let came = names.map(|name| arrived(&world, name));
    let project = Hub::open(&world.home()).unwrap().project("p").unwrap();
    let back: Vec<String> = project.read(|view| view.column("SELECT text FROM messages WHERE text LIKE 'From when the hub was away, land%' AND text NOT LIKE '%it is on trunk as%'", ())).unwrap();
    // What can't be merged is replaced only by somebody who has heard of it.
    let versions: Vec<(String, String)> = project
        .read(|view| {
            let all = view.all::<Change>("WHERE id > 1 ORDER BY id", ())?;
            all.into_iter().map(|change| Ok((change.summary, String::from_utf8_lossy(&view.blob(find(view, change.tree, "both.bin")?.unwrap().hash)?).trim_matches(['\0', '\n']).to_owned()))).collect()
        })
        .unwrap();
    for pair in versions.windows(2) {
        let [(_, old), (summary, new)] = pair else { unreachable!() };
        let i = if summary.starts_with(names[0]) { 0 } else { 1 };
        let is_fine = old == new || old == "nobody" || old.starts_with(names[i]) || read[i][..knew[summary]].contains(old.as_str());
        assert!(is_fine, "seed {seed}, {did:#?}: \"{summary}\" replaced \"{old}\" without a word");
    }
    drop(project);
    for (((landed, said), (landings, words)), name) in came.iter().zip(&asked).zip(names) {
        assert_eq!(said, words, "seed {seed}, {did:#?}");
        // With what it had when it was asked for, in the order in which it was.
        let came: Vec<&String> = landed.iter().map(|(summary, _)| summary).collect();
        assert!(landed.iter().all(|(summary, text)| summary == text), "seed {seed}, {did:#?}: {landed:?}");
        let (on_trunk, rest): (Vec<&String>, Vec<&String>) = landings.iter().partition(|text| came.contains(text));
        assert_eq!(came, on_trunk, "seed {seed}, {did:#?}");
        for text in rest {
            let reasons: Vec<&String> = back.iter().filter(|news| news.contains(&format!("land \"{text}\":"))).collect();
            assert!(reasons.len() == 1 && ["not landed", "both versions"].iter().any(|why| reasons[0].contains(why)), "seed {seed}, {did:#?}: {text} of {name} came back as {reasons:?}");
        }
    }
    // They go on from there.
    for (name, player) in names.iter().zip(&players) {
        let end = format!("the end of {name}");
        let is_on_trunk = (0..4).any(|_| {
            player.ok(&["save"]);
            player.write(&format!("{name}.txt"), &end);
            player.write("both.txt", &end);
            let said = player.say(&["land", &end, "Because."]);
            did.push(said.reply.to_string());
            said.reply.get("landed").is_some()
        });
        assert!(is_on_trunk, "seed {seed}, {did:#?}");
        assert_eq!(world.trunk()[&format!("{name}.txt")], end);
    }
    crate::truth::check(&world, &[]);
}

#[test]
fn nothing_with_a_secret_in_it_waits_for_a_hub_that_is_away() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    // Put together here, so that nobody takes this file for a leak.
    let key = ["sk", "9f3Kq2Lm8Xz4", "Bv7Nc1Rt6Wp5"].join("_");
    kim.write(".env", &format!("KEY={key}\n"));
    kim.ok(&["save"]);
    tunnel.close();

    let said = kim.say(&["say", &format!("It is {key}.")]);
    assert!(!said.ok && said.reply.to_string().contains("has the value of KEY in it"), "{}", said.reply);
    kim.write("kim.txt", &format!("{key}\n"));
    kim.write("other.txt", "1\n");
    assert!(!kim.say(&["land", "One", "Because."]).ok);
    let said = kim.ok(&["save", "Nearly"]);
    assert!(said["not_saved"].to_string().contains("kim.txt:1 has the value of KEY in it"), "{said}");
    assert_eq!(waiting(&kim), 1);
    for entry in fs::read_dir(kim.dir.join(".knujia/desk/later")).unwrap() {
        let kept = fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&kept).contains(&key));
    }
}

#[test]
fn what_became_a_secret_while_the_hub_was_away_stays_here_and_holds_nobody_up() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    tunnel.close();

    let key = ["sk", "4b8Tz1Qw6Yn3", "Hd5Jf9Gs2Vx7"].join("_");
    let picture = far.dir.with_file_name("proof.txt");
    fs::write(&picture, &key).unwrap();
    is_kept(&kim, &["say", &format!("It is {key}."), "--show", picture.to_str().unwrap()]);
    kim.write("kim.txt", &format!("{key}\n"));
    is_kept(&kim, &["land", "One", "Because.", "--proof", picture.to_str().unwrap()]);
    kim.write("kim.txt", "1\n");
    kim.write(".env", &format!("KEY={key}\n"));
    is_kept(&kim, &["land", "Two", "Because."]);
    tunnel.open();
    wait_for("the rest", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim"), (pairs(&[("Two", "1\n")]), vec!["It is [KEY].".into()]));
    assert_eq!(kim.read(".env"), format!("KEY={key}\n"));
}

#[test]
fn a_file_to_show_that_is_gone_holds_up_nothing() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    let gone = format!("shot.png@{}", knujia_core::Hash::of(b"nobody has this"));
    let said = kim.say(&["say", "Look.", "--show", &gone]);
    assert!(!said.ok && said.reply["error"]["code"] == "file_gone", "{}", said.reply);
    tunnel.close();
    kim.write("kim.txt", "1\n");
    is_kept(&kim, &["say", "Look.", "--show", &gone]);
    is_kept(&kim, &["land", "One", "Because."]);
    tunnel.open();
    wait_for("the landing", || waiting(&kim) == 0);
    assert_eq!(arrived(&world, "kim"), (pairs(&[("One", "1\n")]), vec![]));
    let said = kim.ok(&["show"]).to_string();
    assert!(said.contains("showed a file that is gone"), "{said}");
    assert!(!kim.ok(&["show"]).to_string().contains("showed a file that is gone"));
}

#[test]
fn the_same_picture_can_be_shown_again_while_what_named_it_before_gets_there() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let kim = far.agent("kim");
    kim.start("One");
    let picture = far.dir.with_file_name("shot.png");
    fs::write(&picture, b"\x89PNG\r\n\x1a\nwhatever").unwrap();
    let picture = picture.to_str().unwrap();
    tunnel.close();
    // There is nothing to land, so the hub never asks for its proof.
    is_kept(&kim, &["land", "Nothing", "Because.", "--proof", picture]);
    tunnel.open();
    kim.ok(&["say", "Look.", "--show", picture]);
    assert_eq!(arrived(&world, "kim").1, ["Look."]);
}
