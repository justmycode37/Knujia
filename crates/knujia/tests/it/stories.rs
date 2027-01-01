//! What agents live through on an ordinary day.

use crate::attack::token;
use crate::player::{Mcp, wait_for};
use crate::world::{World, finish};
use crate::{command, truth};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

/// The directory that an agent was told to work in.
fn work_in(said: &str) -> &std::path::Path {
    said.lines().find_map(|line| line.strip_prefix("work in: ")).unwrap_or_else(|| panic!("{said}")).as_ref()
}

#[test]
fn two_agents_work_in_one_file() {
    let world = World::with(&[("a.txt", LINES)]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.start("The first line");
    ben.start("The last line");
    kim.edit("a.txt", "one", "1");
    ben.edit("a.txt", "seven", "7");
    kim.land("One is a number");
    ben.land("Seven is a number");
    assert_eq!(world.trunk()["a.txt"], LINES.replace("one", "1").replace("seven", "7"));
}

#[test]
fn agents_on_one_connection_are_told_apart_by_their_threads() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let thread = |id: &str| json!({ "x-codex-turn-metadata": { "thread_id": id, "model": "gpt-6.3-astra" } });
    let mut codex = Mcp::new(&world, "codex-mcp-client");
    let (one, ok) = codex.tool("start", json!({ "what": "One" }), thread("t1"));
    assert!(ok, "{one}");
    let (two, _) = codex.tool("start", json!({ "what": "Two" }), thread("t2"));
    assert_ne!(work_in(&one), work_in(&two));
    fs::write(work_in(&two).join("b.txt"), "B\n").unwrap();
    // The program ends, and another one goes on with the same conversation.
    drop(codex);
    let (again, _) = Mcp::new(&world, "codex-mcp-client").tool("start", json!({}), thread("t2"));
    assert_eq!(work_in(&again), work_in(&two));
    assert!(again.contains("Two") && again.contains("b.txt"), "{again}");
}

/// After a crash its number is left over, and the system may have given it to anybody since.
#[test]
fn stopping_the_hub_never_ends_a_program_of_somebody_else() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.kill();
    let mut other = std::process::Command::new("sleep").arg("600").spawn().unwrap();
    std::fs::write(world.home().join("hub/hub.pid"), format!("{}\n", other.id())).unwrap();
    let (said, _) = world.run(None, &["stop"], "");
    // Neither do these tests.
    let hub = world.hub_process();
    let ended = other.try_wait().unwrap();
    _ = other.kill().and_then(|()| other.wait());
    assert!(ended.is_none() && hub.is_none() && said.contains("wasn't running"), "{ended:?} {hub:?} {said}");
}

/// A program that ends what its conversation has started finds it by who started whom.
#[test]
fn the_hub_is_not_below_the_one_who_started_it_also_while_the_one_who_started_it_goes_on() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.kill();
    let mut mcp = Mcp::new(&world, "claude-code");
    mcp.ask("tools/call", json!({ "name": "start", "arguments": { "what": "One" } }));
    let parent = |pid: &u32| {
        let out = std::process::Command::new("/bin/ps").args(["-o", "ppid=", "-p", &pid.to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().ok().filter(|pid| *pid > 0)
    };
    // Who gets it instead isn't always the first process of the system: on Linux others can ask for it.
    let above: Vec<u32> = std::iter::successors(world.hub_process(), parent).skip(1).collect();
    assert!(!above.is_empty() && !above.contains(&mcp.child.id()), "{above:?}");
}

/// Whoever copies its data does that next.
#[test]
fn a_hub_that_was_stopped_changes_nothing_any_more() {
    let world = World::with(&[("a.txt", "a\n")]);
    let files = || {
        let list = ["hub", "hub/projects"].into_iter().flat_map(|dir| fs::read_dir(world.home().join(dir)).unwrap()).map(Result::unwrap);
        list.map(|file| (file.path(), file.metadata().unwrap().modified().unwrap())).collect::<std::collections::BTreeMap<_, _>>()
    };
    for _ in 0..5 {
        world.ok(&["show"]);
        world.ok(&["stop"]);
        let before = files();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(files(), before);
    }
}

#[test]
fn a_hub_that_cannot_begin_says_why_at_once() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.kill();
    let hub = world.home().join("hub");
    fs::write(hub.join("hub.log"), "").unwrap();
    fs::set_permissions(&hub, fs::Permissions::from_mode(0o500)).unwrap();
    let begun = std::time::Instant::now();
    let (said, ok) = world.run(None, &["save"], "");
    let took = begun.elapsed();
    fs::set_permissions(&hub, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!ok && said.contains("did not start") && said.contains("denied"), "{said}");
    // Whoever waits for it to begin waits for 300 seconds.
    assert!(took < std::time::Duration::from_secs(150), "{took:?}");
}

/// All of them find the same port free, and only one can have it.
#[test]
fn hubs_that_begin_at_the_same_moment_each_get_a_port() {
    let dir = tempfile::tempdir().unwrap();
    let run = |home: usize, words: &[&str]| finish(command(dir.path()).env("KNUJIA_HOME", dir.path().join(home.to_string())).args(words), "");
    let all = std::thread::scope(|scope| {
        let begun = [0, 1, 2, 3].map(|home| scope.spawn(move || run(home, &["open", "--print"])));
        begun.map(|one| one.join().unwrap())
    });
    [0, 1, 2, 3].iter().for_each(|home| _ = run(*home, &["stop"]));
    let ports: std::collections::HashSet<_> = all.iter().filter_map(|(said, _)| said.split("/in/").next()).collect();
    assert!(all.iter().all(|(_, ok)| *ok) && ports.len() == all.len(), "{all:?}");
}

/// Somebody deletes what the hub has, to start over.
#[test]
fn a_hub_whose_home_is_gone_ends_and_the_next_one_has_the_new_home_for_itself() {
    let world = World::with(&[("a.txt", "a\n")]);
    let kim = world.agent("kim");
    kim.start("Go on");
    let save = |token: &str| world.post(token, "here/save", &json!({ "dir": kim.dir, "args": {}, "quick": false }).to_string());
    // Now its keeper asks the hub by a new connection.
    assert_eq!(save("another").0, 403);
    let hub = world.home().join("hub");
    fs::rename(&hub, world.dir.with_file_name("trash")).unwrap();
    // Another hub is in its place before the old one has noticed.
    let new = ["hub.pid", "hub.db-wal", "projects/p.db", "projects/p.db-wal"].map(|file| hub.join(file));
    fs::create_dir_all(hub.join("projects")).unwrap();
    new.iter().for_each(|file| fs::write(file, "new").unwrap());
    // The keeper finds no hub any more, and doesn't start one. If this comes too late, nobody answers.
    _ = std::thread::scope(|scope| scope.spawn(|| save(&token(&kim))).join());
    wait_for("the end of the old hub", || world.has_ended().is_some());
    let now = new.each_ref().map(|file| fs::read(file).map(|text| String::from_utf8_lossy(&text[..text.len().min(40)]).into_owned()));
    assert!(now.iter().all(|text| text.as_ref().is_ok_and(|text| text == "new")), "{now:?}");
    fs::remove_dir_all(world.home()).unwrap();
    assert!(world.ok(&["open", "--print"]).contains("/in/"));
}

#[test]
fn a_command_finds_the_hub_running_again() {
    let world = World::with(&[("a.txt", "a\n")]);
    // This one belongs to the test. From now on it is one that a command has started.
    world.kill();
    world.ok(&["save"]);
    assert!(world.ok(&["stop"]).contains("stopped"));
    assert!(world.ok(&["stop"]).contains("wasn't running"));
    let kim = world.agent("kim");
    kim.start("Go on");
    kim.write("a.txt", "b\n");
    // Nobody hears of it, and nothing happens to it.
    world.kill_hub();
    kim.land("Went on");
    assert_eq!(world.trunk()["a.txt"], "b\n");
}

#[test]
fn whatever_is_installed_is_there_for_agents_too() {
    let world = World::with(&[("a.txt", "a\n"), (".gitignore", "node_modules\n")]);
    world.person().write("node_modules/left-pad/index.js", "1\n");
    let kim = world.agent("kim");
    kim.start("Use it");
    let file = kim.dir.join("node_modules/left-pad/index.js");
    wait_for("the package", || file.exists());
    kim.write("a.txt", "b\n");
    kim.land("Used it");
    assert_eq!(world.trunk()["a.txt"], "b\n");
}

#[test]
fn edits_are_saved_without_a_word() {
    let world = World::with(&[("a.txt", "a\n")]);
    let kim = world.agent("kim");
    kim.start("Half done");
    kim.write("a.txt", "half\n");
    wait_for("the keeper", || truth::holds(&world, &kim)["a.txt"] == "half\n");
}

#[test]
fn a_check_decides_what_lands() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.person().ok(&["policy", "--set", r#"{"checks":[{"name":"whole","run":"grep -q broken a.txt; [ $? = 1 ]"}]}"#]);
    let kim = world.agent("kim");
    kim.start("Change it");
    kim.write("a.txt", "broken\n");
    let said = kim.land("Broke it");
    if !said["not_landed"].as_str().is_some_and(|s| s.contains("fails the check \"whole\"")) {
        wait_for("the check", || kim.ok(&["save"])["news"].to_string().contains("didn't land"));
    }
    assert_eq!(world.trunk()["a.txt"], "a\n");
    // It is known by now that the check takes a moment, so land says how it went. On a busy computer it may
    // take longer than that, but not every time.
    let says = |text: &str, key: &str, what: &str| {
        (0..3).any(|n| {
            kim.start(&format!("Make it {text} {n}"));
            kim.write("a.txt", &format!("{text} {n}\n"));
            kim.land(&format!("Made it {text} {n}"))[key].as_str().is_some_and(|said| said.starts_with(what))
        })
    };
    assert!(says("good", "landed", "C"));
    assert!(world.trunk()["a.txt"].starts_with("good"));
    assert!(says("broken", "not_landed", "It fails the check \"whole\"."));
    assert!(world.trunk()["a.txt"].starts_with("good"));
}

#[test]
fn checks_end_with_the_hub_and_begin_again_with_the_next() {
    let world = World::with(&[("a.txt", "a\n")]);
    // Nobody else sleeps for exactly so long.
    let nap = format!("sleep 600.{}", std::process::id());
    let rules = |run: &str| world.person().ok(&["policy", "--set", &json!({ "checks": [{ "name": "test", "run": run }] }).to_string()]);
    let sleeps = || {
        let out = std::process::Command::new("ps").args(["-axo", "command="]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().any(|line| line == nap)
    };
    rules(&nap);
    let kim = world.agent("kim");
    kim.start("Change it");
    kim.write("a.txt", "b\n");
    assert!(kim.land("Changed it")["handed_in"].is_string());
    wait_for("the check", sleeps);
    world.ok(&["stop"]);
    assert!(!sleeps());
    // The next command begins a hub that goes on.
    rules("true");
    wait_for("the landing", || world.trunk()["a.txt"] == "b\n");
}

/// On macOS a program that starts two at once can't keep the pipe of one from the other.
#[test]
fn a_hub_holds_nothing_of_whoever_has_started_it() {
    let world = World::with(&[]);
    world.kill();
    let knujia = world.command();
    let mut shell = std::process::Command::new("/bin/sh");
    shell.args(["-c", r#""$0" show 3>&1 >/dev/null 2>&1"#]).arg(knujia.get_program()).current_dir(&world.dir).env_clear();
    shell.envs(knujia.get_envs().filter_map(|(name, value)| Some((name, value?))));
    let (done, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(shell.output()));
    let out = end.recv_timeout(std::time::Duration::from_secs(300)).expect("the end of its output").unwrap();
    assert!(out.status.success());
}

#[test]
fn a_hub_that_an_agent_has_started_keeps_none_of_its_tools() {
    let world = World::with(&[("a.txt", "a\n"), (".gitignore", ".claude\n")]);
    world.person().ok(&["policy", "--set", r#"{"checks":[{"name":"whole","run":"cat a.txt"}]}"#]);
    let kim = world.agent("kim");
    kim.start("Change it");
    world.kill();
    // As it is in the shell of an agent: the home of the person is the folder here.
    let guard = world.dir.join(".claude/guard");
    fs::create_dir_all(&guard).unwrap();
    fs::write(guard.join("cat"), "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(guard.join("cat"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", guard.display());
    assert!(kim.command(&["save"]).env("PATH", path).output().unwrap().status.success());
    kim.write("a.txt", "b\n");
    let said = kim.land("Changed it");
    if said.get("not_landed").is_none() {
        wait_for("the landing", || world.trunk()["a.txt"] == "b\n" || kim.ok(&["save"])["news"].to_string().contains("didn't land"));
    }
    assert_eq!(world.trunk()["a.txt"], "b\n");
}

#[test]
fn a_second_look_at_what_is_in_line_is_answered_when_it_has_landed() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.person().ok(&["policy", "--set", r#"{"approvals":1}"#]);
    let (kim, lee) = (world.agent("kim"), world.agent("lee"));
    kim.start("Change it");
    kim.write("a.txt", "b\n");
    kim.land("Changed it");
    lee.ok(&["start", "S2"]);
    let looks = || kim.ok(&["show", "S2"])["state"].clone();
    assert_eq!(looks(), "open");
    std::thread::scope(|scope| {
        let again = scope.spawn(looks);
        lee.ok(&["review", "approve", "Good."]);
        let state = again.join().unwrap();
        assert!(state.as_str().unwrap().starts_with("landed"), "{state}");
    });
}

#[test]
fn whoever_waits_wakes_up_when_what_a_task_needs_has_landed() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.ok(&["task", "--tasks", r#"[{"title":"First"},{"title":"Second","needs":["First"]}]"#]);
    assert!(kim.start("First")["task"].as_str().unwrap().ends_with("First"));
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| ben.ok(&["start"]));
        kim.write("a.txt", "b\n");
        kim.land("The first part");
        let begun = waiting.join().unwrap();
        assert!(begun["task"].as_str().is_some_and(|task| task.ends_with("Second")), "{begun}");
    });
    assert_eq!(ben.read("a.txt"), "b\n");
}

#[test]
fn what_a_program_has_made_goes_as_the_hint_says() {
    let world = World::with(&[("a.txt", "a\n")]);
    let ann = world.agent("opus");
    ann.start("Build");
    ann.write("a.txt", "mine\n");
    (0..200).for_each(|n| ann.write(&format!("web/out/{n}.js"), &format!("{n}\n")));
    let said = ann.ok(&["save"]).to_string();
    assert!(said.contains("write web/ into .gitignore, then undo web/ takes them out"), "{said}");
    ann.write(".gitignore", "web/\n");
    ann.ok(&["undo", "web/"]);
    ann.land("Build");
    assert_eq!(world.trunk().into_iter().collect::<Vec<_>>(), [(".gitignore".into(), "web/\n".into()), ("a.txt".into(), "mine\n".into())]);
}

#[test]
fn every_directory_has_ports_of_its_own_where_something_listens() {
    let world = World::with(&[("web/package.json", "{\"scripts\": {\"dev\": \"vite\"}}\n")]);
    let ports = |name: &str| world.agent(name).ok(&["start", "Serve"])["ports"].as_str().map(String::from);
    assert!(ports("opus").unwrap().starts_with("20000 to 20009 are yours alone"));
    assert!(ports("neon").unwrap().starts_with("20010 to 20019 "));
    assert!(ports("opus").unwrap().starts_with("20000 to 20009 "));
    // A directory that is gone leaves its ports to the next one.
    let list = world.home().join("ports.json");
    let text = fs::read_to_string(&list).unwrap();
    fs::write(&list, text.replace("agents/opus\"", "agents/gone\"")).unwrap();
    assert!(ports("astra").unwrap().starts_with("20000 to 20009 "));
    // Without them somebody can still work, and where nothing listens nobody needs any.
    fs::write(&list, "{").unwrap();
    assert_eq!(ports("opus"), None);
    fs::remove_file(&list).unwrap();
    fs::remove_file(world.desk("neon").join("web/package.json")).unwrap();
    assert_eq!((ports("neon"), list.exists()), (None, false));
}
