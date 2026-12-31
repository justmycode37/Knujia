//! Programs that are small scripts, and behave like those that agents run in.

use super::world::{Agent, HALF_AN_HOUR, World};
use knujia_core::Result;
use knujia_core::time::now;
use knujia_hub::crew::{Host, Seat, Walls};
use knujia_hub::view::clock;
use knujia_hub::{Newcomer, Project};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// A computer with some programs. Each start of one is a line in the file "log/starts": who, its
/// process, and its arguments. What it then does stands in the file "does", or "does-<program>".
struct Computer {
    root: PathBuf,
    project: Mutex<Weak<Project>>,
    /// The person's home. What nobody may read has the text "SECRET".
    secrets: tempfile::TempDir,
    /// What the person has given the hub to sign programs in.
    keys: Mutex<BTreeMap<&'static str, &'static str>>,
    _dir: tempfile::TempDir,
}

/// Says which conversation it is and works until its agent is told to end.
const WORKS: &str = "echo '{\"type\":\"system\",\"session_id\":\"talk-of-'$me'\"}'\nwhile [ ! -e end ]; do sleep 0.01; done; rm end";

impl Host for Computer {
    fn seat(&self, _: &str, program: &str, model: &str) -> Result<(String, PathBuf)> {
        let project = self.project.lock().upgrade().unwrap();
        let who = project.join(&Newcomer { model: model.into(), program: program.into(), ..Newcomer::default() })?;
        let dir = self.desk(&who.name);
        fs::create_dir(&dir)?;
        Ok((who.name, dir))
    }
    fn save(&self, dir: &Path) -> Result<()> {
        fs::write(dir.join("saved"), "")?;
        Ok(())
    }
    fn settings(&self, program: &str) -> Vec<String> {
        if program == "claude" { vec!["{\"servers\":0}".into(), "{\"hooks\":0}".into()] } else { vec!["knujia = 0\n".into()] }
    }
    fn bin(&self) -> PathBuf {
        self.root.join("knujia")
    }
    fn soon(&self) -> Duration {
        Duration::from_millis(50)
    }
    fn room(&self) -> usize {
        5
    }
    fn key(&self, name: &str) -> Option<&str> {
        self.keys.lock().get(name).copied()
    }
    fn guide(&self) -> &str {
        "THE GUIDE"
    }
    fn person(&self) -> PathBuf {
        self.secrets.path().into()
    }
    fn lobby(&self) -> PathBuf {
        self.root.join("lobby")
    }
    fn walls(&self, dir: &Path) -> Walls {
        Walls { closed: vec![self.person()], open: vec![self.root.clone()], own: vec![dir.into(), self.root.join("log")], ..Walls::default() }
    }
    fn find(&self, program: &str) -> Option<PathBuf> {
        Some(self.root.join("bin").join(program)).filter(|file| file.exists())
    }
}

impl Computer {
    fn with(programs: &[&str]) -> Arc<Computer> {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        ["bin", "log", "agents"].iter().for_each(|name| fs::create_dir(root.join(name)).unwrap());
        fs::write(root.join("does"), WORKS).unwrap();
        for program in programs {
            std::os::unix::fs::symlink(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/it/program.sh"), root.join("bin").join(program)).unwrap();
        }
        let secrets = tempfile::tempdir().unwrap();
        fs::write(secrets.path().join("key"), "SECRET").unwrap();
        Arc::new(Computer { root, project: Mutex::default(), secrets, keys: Mutex::default(), _dir: dir })
    }

    fn world(self: &Arc<Computer>) -> World {
        let world = World::on(Some(self.clone()), &[]);
        self.is_used_by(&world);
        world
    }

    fn is_used_by(&self, world: &World) {
        *self.project.lock() = Arc::downgrade(&world.project);
    }

    /// From now on a program does this when it is started, or all of them.
    fn does(&self, program: &str, script: &str) {
        fs::write(self.root.join(if program.is_empty() { "does".into() } else { format!("does-{program}") }), script).unwrap();
    }

    /// Agent, process and arguments of every start.
    fn starts(&self) -> Vec<(String, i32, String)> {
        let all = fs::read_to_string(self.root.join("log/starts")).unwrap_or_default();
        let start = |line: &str| {
            let mut parts = line.splitn(3, ' ');
            (parts.next().unwrap().into(), parts.next().unwrap().parse().unwrap(), parts.next().unwrap_or_default().into())
        };
        all.lines().map(start).collect()
    }

    /// The directory of an agent.
    fn desk(&self, agent: &str) -> PathBuf {
        self.root.join("agents").join(agent)
    }

    fn tell_to_end(&self, agent: &str) {
        fs::write(self.desk(agent).join("end"), "").unwrap();
    }
}

fn lives(pid: i32) -> bool {
    rustix::process::test_kill_process(rustix::process::Pid::from_raw(pid).unwrap()).is_ok()
}

/// Whether somebody who was killed is gone. On a busy computer the system takes a moment for that.
fn gone(pid: i32) -> bool {
    let begun = Instant::now();
    while lives(pid) && begun.elapsed() < Duration::from_secs(300) {
        std::thread::sleep(Duration::from_millis(3));
    }
    !lives(pid)
}

/// Lets the hub do its work until something is so.
fn until(world: &World, what: &str, mut is_so: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < Duration::from_secs(300), "never happened: {what}, but: {:?}", world.project.crew().unwrap());
        world.project.tick().unwrap();
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn settle(world: &World) {
    for _ in 0..5 {
        world.project.tick().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wish(world: &World, title: &str) {
    world.person("ann").ok("task", json!({ "title": title }));
}

fn seat(world: &World, agent: &str) -> Seat {
    world.project.crew().unwrap().into_iter().find(|seat| seat.agent == agent).unwrap_or_else(|| panic!("{agent} isn't there"))
}

/// Nobody has to wait for a pause to be over.
fn time_passes(world: &World) {
    world.project.write(|tx| tx.run("UPDATE crew SET until = 0 WHERE until < 9000000000000000000", ()).map(drop)).unwrap();
}

/// The agent in one of the programs, as the hub hears it.
fn at_work(world: &World, name: &str) -> Agent {
    let mut agent = world.agent(name);
    agent.ok("start", json!({}));
    agent
}

#[test]
fn a_wish_brings_somebody_in() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    settle(&world);
    assert_eq!(computer.starts().len(), 0, "nobody wants anything yet");
    wish(&world, "A page where my friends can sign up");
    until(&world, "somebody starts", || !computer.starts().is_empty());
    let (agent, _, words) = &computer.starts()[0];
    assert_eq!(agent, "claude");
    super::hints::check_text(words);
    for part in ["Call Knujia's tool start T1, ", "THE GUIDE", "--permission-prompts none", "--mcp-config {\"servers\":0} --settings {\"hooks\":0}"] {
        assert!(words.contains(part), "{part} isn't in {words}");
    }
    assert!(seat(&world, "claude").working);
    settle(&world);
    assert_eq!(computer.starts().len(), 1);
}

/// It ended before its first word in every project that has Git, because it wanted to read the
/// `.codex` in the person's folder, too.
#[test]
fn codex_looks_for_settings_in_its_own_directory_only() {
    let computer = Computer::with(&["codex"]);
    let world = computer.world();
    computer.does("codex", &format!("cp ~/.codex/config.toml settings\n{WORKS}"));
    wish(&world, "A page");
    let settings = computer.desk("codex").join("settings");
    until(&world, "it has settings", || fs::read_to_string(&settings).is_ok_and(|text| text == "project_root_markers = []\nknujia = 0\n"));
}

#[test]
fn as_long_as_the_person_has_agents_of_their_own_nobody_is_brought_in() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    world.agent("opus").save();
    wish(&world, "A page");
    settle(&world);
    assert!(world.project.crew().unwrap().is_empty());
}

#[test]
fn work_that_no_person_asked_for_brings_nobody_in() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    world.agent("opus").ok("task", json!({ "title": "Tidy up" }));
    world.project.write(|tx| tx.run("UPDATE agents SET seen = 0", ()).map(drop)).unwrap();
    settle(&world);
    assert!(world.project.crew().unwrap().is_empty());
}

#[test]
fn whoever_is_brought_in_before_the_hub_has_looked_around_stays() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    world.person("ann").ok("bring_in", json!({ "agent": "claude", "task": "One" }));
    let pid = {
        let begun = Instant::now();
        while computer.starts().is_empty() {
            assert!(begun.elapsed() < Duration::from_secs(300));
            std::thread::sleep(Duration::from_millis(3));
        }
        computer.starts()[0].1
    };
    settle(&world);
    assert!(lives(pid));
    assert_eq!(computer.starts().len(), 1);
}

#[test]
fn whoever_ends_too_early_goes_on_in_the_same_conversation_and_sleeps_when_all_is_done() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "the first start", || !computer.starts().is_empty());
    let mut agent = at_work(&world, "claude");
    agent.write("a.txt", "half\n");
    agent.save();
    computer.tell_to_end("claude");
    until(&world, "it goes on", || computer.starts().len() >= 2);
    let again = &computer.starts()[1].2;
    assert!(again.contains("--resume talk-of-claude") && !again.contains("THE GUIDE"), "{again}");

    agent.write("a.txt", "whole\n");
    agent.land("One");
    let nothing = agent.ok("start", json!({}));
    assert!(nothing["next"].as_str().unwrap().starts_with("End your turn"), "{nothing}");
    computer.tell_to_end("claude");
    until(&world, "it sleeps", || !seat(&world, "claude").working);
    settle(&world);
    let sleeping = Seat { agent: "claude".into(), title: "Claude", working: false, asleep_until: None, trouble: String::new() };
    assert_eq!((computer.starts().len(), seat(&world, "claude")), (2, sleeping));

    // The next wish is something new, so it begins with an empty head.
    wish(&world, "Two");
    until(&world, "it wakes up", || computer.starts().len() >= 3);
    assert!(!computer.starts()[2].2.contains("--resume"));
}

#[test]
fn a_question_of_a_person_wakes_one_agent_and_it_still_knows_what_it_said() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    let mut ann = world.person("ann");
    ann.ok("say", json!({ "text": "Can it send mail?" }));
    until(&world, "somebody comes to answer", || !computer.starts().is_empty());
    settle(&world);
    let (agent, _, words) = computer.starts().remove(0);
    assert!(words.contains("start M1,"), "{words}");
    assert_eq!(computer.starts().len(), 1, "one is enough");
    let mut answering = world.agent(&agent);
    let asked = answering.ok("start", json!({ "what": "M1" }));
    assert!(asked["answer_first"].as_str().unwrap().contains("Can it send mail?"), "{asked}");
    answering.ok("say", json!({ "to": "M1", "text": "Yes, as soon as you tell me the address." }));
    assert_eq!(answering.fails("start", json!({ "what": "M1" })).code, "over");
    computer.tell_to_end(&agent);
    until(&world, "it sleeps", || !seat(&world, &agent).working);
    settle(&world);
    assert_eq!(computer.starts().len(), 1, "everything is answered");

    // Much later. Nobody else knows what "that" is.
    world.project.let_pass(HALF_AN_HOUR);
    ann.ok("say", json!({ "to": "M2", "text": "Do that with the one of the club." }));
    until(&world, "it is asked again", || computer.starts().len() >= 2);
    let (again, _, words) = computer.starts().remove(1);
    assert!(again == agent && words.contains(&format!("talk-of-{agent}")), "{again}: {words}");
}

#[test]
fn a_big_wish_gets_several_models_and_never_two_for_the_same_task() {
    let computer = Computer::with(&["claude", "codex", "agy"]);
    let world = computer.world();
    until(&world, "all are known", || world.project.candidates().len() == 3);
    wish(&world, "Everything");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut first = at_work(&world, &computer.starts()[0].0);
    first.ok("task", json!({ "task": "T1", "tasks": [{ "title": "a" }, { "title": "b" }, { "title": "c" }, { "title": "d" }] }));
    // Whoever has split it takes the first part in a moment, so nobody is woken for that.
    settle(&world);
    first.ok("start", json!({}));
    until(&world, "two more", || computer.starts().len() >= 3);
    settle(&world);
    let starts = computer.starts();
    assert_eq!(starts.len(), 3, "the policy says three");
    let titles: Vec<&str> = world.project.crew().unwrap().iter().map(|seat| seat.title).collect();
    assert!(["Claude", "GPT", "Gemini"].iter().all(|title| titles.contains(title)), "{titles:?}");
    // They start at the same time, so either may be the first.
    for take in ["start T3,", "start T4,"] {
        assert_eq!(starts[1..].iter().filter(|start| start.2.contains(take)).count(), 1, "{starts:?}");
    }
}

#[test]
fn whoever_was_started_for_what_somebody_else_took_meanwhile_gets_something_else() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "Everything");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut first = at_work(&world, &computer.starts()[0].0);
    first.ok("task", json!({ "tasks": [{ "title": "a" }, { "title": "b" }, { "title": "c" }] }));
    until(&world, "the second", || computer.starts().len() >= 2);
    let (second, _, words) = computer.starts()[1].clone();
    let its = ["T2", "T3", "T4"].into_iter().find(|id| words.contains(&format!("start {id},"))).unwrap();
    first.ok("start", json!({ "what": its }));
    let got = world.agent(&second).ok("start", json!({ "what": its }));
    assert!(got["task"].is_string() && !got["task"].to_string().contains(its), "{got:#}");
}

#[test]
fn what_two_models_have_built_is_tried_by_the_one_who_has_built_less_of_it() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "Everything");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut most = at_work(&world, "claude");
    most.ok("task", json!({ "tasks": [{ "title": "a" }, { "title": "b" }] }));
    until(&world, "the second", || computer.starts().len() >= 2);
    let mut less = world.agent("codex");
    let build = |agent: &mut Agent, task: &str| {
        agent.ok("start", json!({ "what": task }));
        agent.write(task, "done\n");
        agent.land("Done");
    };
    build(&mut most, "T2");
    build(&mut less, "T3");
    build(&mut most, "T1");
    assert_eq!(world.column("SELECT state FROM tasks ORDER BY id"), ["done", "done", "done", "open"]);
    assert!(most.fails("start", json!({ "what": "T4" })).is("not_yours"));
    assert_eq!(less.ok("start", json!({}))["task"], "T4 Try T1 as the person would");
}

#[test]
fn nobody_goes_on_with_what_a_person_has_ended() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "Everything");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut agent = at_work(&world, &computer.starts()[0].0);
    agent.write("a.txt", "a\n");
    agent.ok("land", json!({ "summary": "Half of it", "why": "x", "more": true }));
    world.person("ann").ok("task", json!({ "task": "T1", "state": "done", "note": "Half is enough." }));
    assert_eq!(world.column("SELECT state FROM tasks"), ["done"]);
}

#[test]
fn nobody_leaves_temporary_files_behind_when_their_work_is_done() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it works", || !computer.starts().is_empty());
    let mut agent = at_work(&world, "claude");
    let tmp = computer.desk("claude").join(".knujia/tmp");
    fs::create_dir_all(tmp.join("profile/deep")).unwrap();
    fs::write(tmp.join("profile/deep/file"), "").unwrap();
    std::os::unix::fs::symlink(computer.desk("claude"), tmp.join("profile/link")).unwrap();
    // It goes on with the same task, and may need them.
    computer.tell_to_end("claude");
    until(&world, "it goes on", || computer.starts().len() >= 2);
    assert!(tmp.join("profile/deep/file").exists());
    agent.write("a.txt", "one\n");
    agent.land("One");
    computer.tell_to_end("claude");
    until(&world, "it ends", || !seat(&world, "claude").working);
    assert!(!tmp.exists() && computer.desk("claude").join(".knujia").exists());
}

#[test]
fn what_was_wished_for_is_tried_by_somebody_who_has_not_built_it() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "A page for my friends");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut author = at_work(&world, "claude");
    author.write("a.txt", "one\n");
    // The person has it at once.
    assert!(author.land("One").get("landed").is_some());
    assert_eq!(world.column("SELECT state FROM tasks WHERE id = 1"), ["done"]);
    assert!(author.ok("start", json!({}))["nothing"].is_string());
    assert!(author.fails("start", json!({ "what": "T2" })).is("not_yours"));
    until(&world, "the other one comes", || computer.starts().len() >= 2);
    let (name, _, words) = &computer.starts()[1];
    assert!(name == "codex" && words.contains("start T2,"), "{words}");
    let mut other = world.agent("codex");
    let job = other.ok("start", json!({ "what": "T2" }));
    assert!(job["spec"].as_str().unwrap().starts_with("A page for my friends\n"), "{job}");
    other.write("a.txt", "one!\n");
    other.land("It lacked an exclamation mark");
    assert_eq!(world.trunk()["a.txt"], "one!\n");
    settle(&world);
    assert_eq!(world.count("SELECT count(*) FROM tasks"), 2, "nobody tries out the trying");
}

#[test]
fn without_another_model_nobody_waits_for_one() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut author = at_work(&world, "claude");
    author.write("a.txt", "one\n");
    author.land("One");
    settle(&world);
    assert_eq!((world.count("SELECT count(*) FROM tasks"), computer.starts().len()), (1, 1));
}

#[test]
fn when_an_account_is_used_up_somebody_else_goes_on() {
    let computer = Computer::with(&["claude", "codex"]);
    let at = now() / 1000 + 7200;
    let limit = format!("until [ -e saved-work ]; do sleep 0.01; done\necho '{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":{at}}}}}'\necho '{{\"type\":\"result\",\"is_error\":true,\"result\":\"You have hit your limit\"}}'; exit 1");
    computer.does("claude", &limit);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "One");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut agent = at_work(&world, "claude");
    agent.write("a.txt", "half\n");
    agent.save();
    fs::write(computer.desk("claude").join("saved-work"), "").unwrap();
    until(&world, "another one starts", || computer.starts().len() >= 2);
    let claude = seat(&world, "claude");
    assert_eq!((claude.working, claude.asleep_until), (false, Some(at * 1000)));
    let (hour, minute) = clock(at * 1000);
    assert_eq!(claude.trouble, format!("Claude’s account is used up until {hour}:{minute:02}. Then it goes on by itself."));
    let other = at_work(&world, "codex");
    assert_eq!(other.read("a.txt"), "half\n", "it goes on from the last save");
    settle(&world);
    assert_eq!(computer.starts().len(), 2);
}

#[test]
fn a_program_that_never_gets_anywhere_is_given_up() {
    for script in [
        "echo 'dyld: Library not loaded /usr/lib/x'; exit 134",
        "echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"I am done.\"}'",
        "echo 'No conversation found with session ID: x'; exit 1",
    ] {
        let computer = Computer::with(&["claude"]);
        computer.does("", script);
        let world = computer.world();
        wish(&world, "One");
        for n in 1..=4 {
            until(&world, "it is tried", || computer.starts().len() >= n);
            until(&world, "it ends", || !seat(&world, "claude").working);
            time_passes(&world);
        }
        settle(&world);
        assert_eq!(computer.starts().len(), 4);
        let seat = seat(&world, "claude");
        assert_eq!((seat.trouble.as_str(), seat.asleep_until), ("Claude stops as soon as it starts. An update of Claude Code may help.", None));
        // Whoever wants it can try again.
        computer.does("", WORKS);
        world.person("ann").ok("bring_in", json!({ "agent": "claude" }));
        until(&world, "it works", || computer.starts().len() >= 5);
    }
}

#[test]
fn whoever_hangs_is_ended_and_its_work_goes_to_others() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it starts", || !computer.starts().is_empty());
    at_work(&world, "claude");
    let hangs = computer.starts()[0].1;
    settle(&world);
    assert!(lives(hangs));
    world.time_out();
    assert!(gone(hangs));
    let mut other = world.agent("opus");
    assert!(other.ok("start", json!({}))["task"].as_str().unwrap().starts_with("T1"));
}

#[test]
fn what_is_not_the_fault_of_a_program_never_ends_it_for_good() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    wish(&world, "One");
    let mut n = 0;
    let mut runs = |script: &str| {
        computer.does("", script);
        n += 1;
        time_passes(&world);
        until(&world, "it is tried", || computer.starts().len() >= n);
        until(&world, "it ends", || !seat(&world, "claude").working);
    };
    for words in ["Connection error", "Not logged in", "You have hit your limit"] {
        for _ in 0..3 {
            runs(&format!("echo '{{\"type\":\"result\",\"is_error\":true,\"result\":\"{words}\"}}'; exit 1"));
        }
    }
    runs("echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"Nothing to do.\"}'");
    assert_eq!(seat(&world, "claude").trouble, "");
    // And it is started again.
    computer.does("", WORKS);
    time_passes(&world);
    until(&world, "it goes on", || computer.starts().len() >= 11);
}

#[test]
fn without_a_connection_it_tries_until_there_is_one() {
    let computer = Computer::with(&["claude"]);
    computer.does("", "echo '{\"type\":\"result\",\"is_error\":true,\"result\":\"API Error: Connection error.\"}'; exit 1");
    let world = computer.world();
    wish(&world, "One");
    for n in 1..=8 {
        until(&world, "it is tried", || computer.starts().len() >= n);
        until(&world, "it ends", || !seat(&world, "claude").working);
        assert_eq!(seat(&world, "claude").trouble, "Claude can't be reached. Is this computer online?");
        assert!(seat(&world, "claude").asleep_until.is_some());
        time_passes(&world);
    }
}

/// Puts a file into the person's home.
fn theirs(computer: &Computer, name: &str, text: &str) {
    let file = computer.secrets.path().join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

#[test]
fn the_crew_works_with_the_model_that_the_person_has_chosen_and_nothing_else_of_their_settings() {
    let computer = Computer::with(&["claude", "codex"]);
    theirs(&computer, ".claude/settings.json", r#"{"model":"opus[1m]","env":{"A":"THEIRS"},"hooks":{"Stop":"THEIRS"}}"#);
    theirs(&computer, ".codex/config.toml", "model = \"gpt-6.2-sol\"\nmodel_reasoning_effort = \"high\"\nnotify = [\"THEIRS\"]\n[mcp_servers.x]\ncommand = \"THEIRS\"\n");
    computer.does("", &format!("env > env; cat ~/.codex/config.toml > config; echo > there\n{WORKS}"));
    let world = computer.world();
    for (program, model) in [("claude", "--model opus[1m]"), ("codex", "--model gpt-6.2-sol"), ("claude haiku", "--model haiku")] {
        let n = computer.starts().len();
        world.person("ann").ok("bring_in", json!({ "agent": program, "task": program }));
        until(&world, "it starts", || computer.starts().len() > n && computer.desk(&computer.starts()[n].0).join("there").exists());
        let (agent, _, words) = computer.starts().remove(n);
        let has = |name: &str| fs::read_to_string(computer.desk(&agent).join(name)).unwrap_or_default();
        assert!(words.contains(model) && words.matches("--model").count() == 1, "{words}");
        assert!(!(words + &has("env") + &has("config")).contains("THEIRS"));
        assert_eq!(has("config"), if program == "codex" { "project_root_markers = []\nmodel_reasoning_effort = \"high\"\nknujia = 0\n" } else { "" });
        assert_eq!(seat(&world, &agent).trouble, "");
    }
}

#[test]
fn a_model_that_is_no_plain_word_is_left_out() {
    let computer = Computer::with(&["claude"]);
    theirs(&computer, ".claude/settings.json", r#"{"model":"--settings {}"}"#);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it starts", || !computer.starts().is_empty());
    assert!(!computer.starts()[0].2.contains("--model"));
}

#[test]
fn whoever_can_not_use_the_chosen_model_works_without_it_and_the_person_hears_why() {
    let computer = Computer::with(&["claude"]);
    theirs(&computer, ".claude/settings.json", r#"{"model":"claude-nope-9"}"#);
    let refuses = r#"echo '{"type":"result","is_error":true,"result":"There is an issue with the selected model. It may not exist."}'; exit 1"#;
    computer.does("", &format!("case \"$*\" in *--model*) {refuses};; esac\n{WORKS}"));
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it goes on without it", || computer.starts().len() >= 2);
    assert!(!computer.starts()[1].2.contains("--model"));
    let why = "Claude can't use the model chosen for it (claude-nope-9), so it works with its usual one.";
    assert_eq!((seat(&world, "claude").working, &*seat(&world, "claude").trouble), (true, why));
    // It isn't tried every time, but another one is.
    computer.tell_to_end("claude");
    until(&world, "it goes on", || { time_passes(&world); computer.starts().len() >= 3 });
    assert!(!computer.starts()[2].2.contains("--model"));
    theirs(&computer, ".claude/settings.json", r#"{"model":"claude-opus-5-6"}"#);
    computer.does("", WORKS);
    computer.tell_to_end("claude");
    until(&world, "it takes the new one", || { time_passes(&world); computer.starts().len() >= 4 });
    assert!(computer.starts()[3].2.contains("--model claude-opus-5-6"));
    assert_eq!(seat(&world, "claude").trouble, "");
    // What can't work without a model either is given up as always.
    computer.does("", refuses);
    computer.tell_to_end("claude");
    for _ in 0..200 {
        time_passes(&world);
        settle(&world);
        if seat(&world, "claude").trouble.contains("as soon as it starts") {
            return;
        }
    }
    panic!("it never gives up: {:?}", seat(&world, "claude"));
}

/// What the keychain has. Whoever is asked "Say ok." renews it, and everybody else says what they got.
const RENEWS: &str = r#"
case "$*" in *"Say ok."*)
    echo x >> "$root/asked"; [ -e "$root/gone" ] || : > "$root/keys"; sleep 0.1; [ -e "$root/gone" ] && { echo "Not logged in"; exit 1; }
    n=$(wc -l < "$root/asked"); echo '{"claudeAiOauth":{"accessToken":"pass-'$((n))'","refreshToken":"KEEP","expiresAt":9000000000000}}' > "$root/keys"; exit
esac
env >> "$root/log/env"; echo "$(echo "$(grep -o "pass-[0-9]*" ~/.claude/.credentials.json) $*" | tr '\n' ' ')" >> "$root/log/passes"
echo '{"type":"system","session_id":"talk-of-'$me'"}'
while [ ! -e end ]; do sleep 0.01; done; rm end
echo '{"type":"result","is_error":true,"result":"Failed to authenticate. API Error: 401 OAuth access token has expired."}'; exit 1"#;

#[test]
fn a_sign_in_that_runs_out_is_renewed_outside_and_the_agent_goes_on() {
    let computer = Computer::with(&["claude", "security"]);
    let file = |name: &str| fs::read_to_string(computer.root.join(name)).unwrap_or_default();
    fs::write(computer.root.join("keys"), r#"{"claudeAiOauth":{"accessToken":"EXPIRED","refreshToken":"KEEP","expiresAt":1}}"#).unwrap();
    // Whoever looks while there is nothing says so only when it is there again.
    computer.does("security", "keys=$(cat \"$root/keys\"); [ -n \"$keys\" ] || sleep 0.5; echo \"$keys\"");
    computer.does("claude", RENEWS);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it starts", || file("log/passes").lines().count() == 1);
    assert!(file("log/passes").starts_with("pass-1 "));
    at_work(&world, "claude");
    // Its time isn't over, but it is refused all the same.
    computer.tell_to_end("claude");
    until(&world, "it goes on", || file("log/passes").lines().count() == 2);
    let passes = file("log/passes");
    let again = passes.lines().nth(1).unwrap();
    assert!(again.starts_with("pass-2 ") && again.contains("--resume talk-of-claude"), "{again}");
    assert_eq!((file("asked").lines().count(), seat(&world, "claude").trouble), (2, String::new()));
    assert!(!file("log/env").contains("KEEP") && !file("log/env").contains("EXPIRED"));
    // One that is refused at once, twice, isn't helped by a third.
    computer.tell_to_end("claude");
    until(&world, "it ends", || !seat(&world, "claude").working);
    settle(&world);
    assert_eq!(file("asked").lines().count(), 2);
    assert_eq!(seat(&world, "claude").trouble, "Nobody is signed in to Claude Code: open it on this computer and sign in.");
}

/// An agent that sleeps or was sent home needs nothing, and a key of the person is good for ever.
#[test]
fn what_lets_a_program_in_is_there_only_while_it_runs() {
    let computer = Computer::with(&["claude"]);
    computer.keys.lock().insert("ANTHROPIC_API_KEY", "MARKER-1");
    let world = computer.world();
    let home = computer.desk("claude").join(".knujia/home/.claude");
    let is_in = || home.join("key").exists() || home.join("settings.json").exists();
    wish(&world, "One");
    until(&world, "it starts", || computer.starts().len() == 1);
    assert!(is_in());
    // By itself, and it comes back for what it hasn't done.
    computer.tell_to_end("claude");
    until(&world, "it ends", || !is_in());
    until(&world, "it goes on", || is_in() && computer.starts().len() == 2);
    world.hub.end();
    assert!(!is_in());
    let world = world.restart();
    computer.is_used_by(&world);
    until(&world, "the next hub starts it", || is_in() && computer.starts().len() == 3);
    world.person("ann").ok("send_home", json!({ "agent": "claude" }));
    assert!(!is_in());
    // Earlier hubs let it lie there.
    let world = world.restart_after(|_| fs::write(home.join("key"), "left behind").unwrap());
    until(&world, "it is taken away", || !is_in());
}

/// The person had sent the only other one home, and got a new one of the same kind a moment later.
#[test]
fn whoever_was_sent_home_is_not_replaced_for_what_only_they_could_take() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "A page for my friends");
    until(&world, "the first", || !computer.starts().is_empty());
    let mut author = at_work(&world, "claude");
    author.write("a.txt", "one\n");
    author.land("One");
    until(&world, "the other one comes to try it", || computer.starts().len() == 2);
    at_work(&world, "codex");
    world.person("ann").ok("send_home", json!({ "agent": "codex" }));
    computer.tell_to_end("claude");
    until(&world, "claude has nothing to do", || !seat(&world, "claude").working);
    settle(&world);
    assert_eq!(world.project.crew().unwrap().iter().map(|seat| &*seat.agent).collect::<Vec<_>>(), ["claude"]);
    assert_eq!(computer.starts().len(), 2);
}

/// Not a test: the program of the next one. What a program of Apple has in its environment nobody sees anyway.
#[test]
#[ignore = "started by another test"]
fn a_program_at_work() {
    while !Path::new("end").exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn from_behind_walls_nobody_sees_what_lets_a_program_in() {
    let theirs_or_given = [
        ("", vec!["claude .claude/.credentials.json", "codex .codex/auth.json"]),
        ("ANTHROPIC_API_KEY CODEX_API_KEY", vec!["claude .claude/key", "codex .codex/auth.json"]),
        ("CLAUDE_CODE_OAUTH_TOKEN CODEX_ACCESS_TOKEN", vec!["claude .claude/.credentials.json", "codex .codex/auth.json"]),
    ];
    std::thread::scope(|scope| theirs_or_given.iter().for_each(|(given, files)| _ = scope.spawn(|| stays_unseen(given, files))));
}

fn stays_unseen(given: &'static str, files: &[&str]) {
    let computer = Computer::with(&["claude", "codex", "agy", "security"]);
    computer.keys.lock().extend(given.split_whitespace().map(|name| (name, "MARKER-1")));
    computer.does("security", r#"echo '{"claudeAiOauth":{"accessToken":"MARKER-1","expiresAt":9000000000000}}'"#);
    theirs(&computer, ".codex/auth.json", r#"{"tokens":{"access_token":"MARKER-1"}}"#);
    theirs(&computer, ".gemini/antigravity-cli/antigravity-oauth-token", "MARKER-1");
    // Where the walls let it be read. A new file would be a new program, which macOS examines first.
    let (me, program) = (std::env::current_exe().unwrap(), computer.root.join("bin/at-work"));
    fs::hard_link(&me, &program).or_else(|_| fs::copy(&me, &program).map(drop)).unwrap();
    computer.does("", &format!("grep -rl MARKER ~ | sed \"s|$HOME/||\" > got\nexec '{}' --exact it::crew::a_program_at_work --ignored", program.display()));
    let world = computer.world();
    // Whoever asks for the person's keys is no agent.
    let starts = || computer.starts().into_iter().filter(|(agent, ..)| agent != "hub").collect::<Vec<_>>();
    for (n, agent) in ["claude", "codex", "agy"].into_iter().enumerate() {
        world.person("ann").ok("bring_in", json!({ "agent": agent, "task": agent }));
        until(&world, "it starts", || starts().len() == n + 1);
    }
    let got = |start: &(String, i32, String)| fs::read_to_string(computer.desk(&start.0).join("got")).unwrap_or_default();
    until(&world, "both have what lets them in", || files.iter().zip(starts()).all(|(file, start)| *file == format!("{} {}", start.0, got(&start).trim())));
    assert_eq!(got(&starts()[2]), "", "Antigravity has nothing that is only good for a while");

    let dir = tempfile::tempdir().unwrap();
    let slots = knujia_checks::Slots::new(dir.path(), 1, computer.secrets.path(), &[]).unwrap();
    slots.keep_free(0);
    let stop = knujia_checks::Stop::default();
    let slot = slots.take(&knujia_core::objects::MemoryStore::default(), *knujia_core::objects::EMPTY_TREE, |_| false, &stop).unwrap();
    // All that there is to know about these programs, and never about the person's, then the files themselves.
    let groups: Vec<_> = starts().iter().map(|(_, pid, _)| rustix::process::getpgid(rustix::process::Pid::from_raw(*pid)).unwrap().as_raw_nonzero().to_string()).collect();
    let pids: Vec<_> = starts().iter().map(|(_, pid, _)| format!("/proc/{pid}/environ /proc/{pid}/cmdline")).collect();
    let all = if cfg!(target_os = "macos") { format!("/bin/ps -Eww -o command= -g {}", groups.join(",")) } else { format!("cat {} | tr '\\0' ' '", pids.join(" ")) };
    let their_files: String = starts().iter().zip(files).map(|(start, file)| format!(" '{}/.knujia/home/{}'", computer.desk(&start.0).display(), file.split_once(' ').unwrap().1)).collect();
    // Behind the same walls as we are, a file is as open to a check as it is to us.
    let their_files = if knujia_checks::inside() { "" } else { &their_files };
    let look = |what: &str| {
        let line = format!("({all}; cat /dev/null{their_files}) > all 2> no; echo \"found $(grep -c '{what}' all)\"; exit 1");
        knujia_checks::run(&slot, &knujia_core::policy::Check::new("look", &line), &stop).output
    };
    // Until the programs are there, and not only the shells that become them. On Linux nobody sees them at all.
    until(&world, "it sees the programs", || cfg!(not(target_os = "macos")) || look(&format!("a_program_at_wor[k].*HOME={}", computer.root.display())).contains("found 3"));
    assert!(look("MARKER-[1]").contains("found 0"), "{given}");
}

#[test]
fn a_sign_in_that_cannot_be_renewed_is_said_and_starts_nobody() {
    let computer = Computer::with(&["claude", "security"]);
    fs::write(computer.root.join("keys"), r#"{"claudeAiOauth":{"accessToken":"EXPIRED","refreshToken":"KEEP","expiresAt":1}}"#).unwrap();
    fs::write(computer.root.join("gone"), "").unwrap();
    computer.does("security", "cat \"$root/keys\"");
    computer.does("claude", RENEWS);
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it is said", || world.project.crew().unwrap().iter().any(|seat| !seat.trouble.is_empty()));
    settle(&world);
    assert_eq!(seat(&world, "claude").trouble, "Nobody is signed in to Claude Code: open it on this computer and sign in.");
    assert_eq!(fs::read_to_string(computer.root.join("asked")).unwrap().lines().count(), 1);
    assert_eq!(world.project.crew().unwrap().len(), 1);
    assert!(!computer.root.join("log/passes").exists());
}

#[test]
fn nobody_is_brought_in_who_is_not_signed_in() {
    let computer = Computer::with(&["claude", "codex"]);
    fs::write(computer.root.join("asked-claude"), "ls -ld . >> \"$root/log/places\"; exit 1").unwrap();
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    // Where a program is asked lies what lets it in.
    let places = fs::read_to_string(computer.root.join("log/places")).unwrap();
    assert!(places.lines().all(|place| place.starts_with("drwx------")), "{places}");
    let why = "Nobody is signed in to Claude Code: open it on this computer and sign in.";
    assert_eq!(world.project.candidates().iter().map(|c| (c.title, c.ready, &*c.trouble)).collect::<Vec<_>>(), [("Claude", false, why), ("GPT", true, "")]);
    let mut ann = world.person("ann");
    assert!(ann.fails("bring_in", json!({ "agent": "claude" })).is("not_ready"));
    assert!(ann.fails("bring_in", json!({ "agent": "gemini" })).is("not_found"));
    assert!(ann.fails("bring_in", json!({ "agent": "bob" })).is("not_found"));
    assert!(world.agent("opus").fails("bring_in", json!({ "agent": "codex" })).is("only_people"));
    wish(&world, "One");
    world.project.write(|tx| tx.run("UPDATE agents SET seen = 0", ()).map(drop)).unwrap();
    until(&world, "the other one starts", || !computer.starts().is_empty());
    assert_eq!(computer.starts()[0].0, "codex");
}

#[test]
fn whoever_was_not_ready_is_asked_again_while_a_wish_waits() {
    let computer = Computer::with(&["claude"]);
    // The person signs in after a while.
    fs::write(computer.root.join("asked-claude"), "[ -e \"$root/signed-in\" ] || exit 1").unwrap();
    let world = computer.world();
    until(&world, "it is known", || world.project.candidates().len() == 1);
    wish(&world, "One");
    settle(&world);
    assert_eq!(computer.starts().len(), 0);
    fs::write(computer.root.join("signed-in"), "").unwrap();
    until(&world, "it starts", || !computer.starts().is_empty());
}

#[test]
fn a_person_brings_somebody_in_for_something_and_only_once() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    let mut ann = world.person("ann");
    let args = json!({ "agent": "claude claude-opus-5-6", "task": "The logo in blue" });
    let first = ann.again("x", "bring_in", args.clone());
    assert_eq!(first, json!({ "agent": "opus", "task": "T1" }));
    assert_eq!(ann.again("x", "bring_in", args), first);
    until(&world, "it starts", || !computer.starts().is_empty());
    let words = &computer.starts()[0].2;
    assert!(words.contains("start T1,") && words.contains("--model claude-opus-5-6"), "{words}");
}

#[test]
fn whoever_is_sent_home_ends_at_once_and_its_work_stays() {
    let computer = Computer::with(&["claude", "codex"]);
    // It doesn't want to go, and has started something that hides: in a session of its own, without
    // a parent, and without any variable that says where it comes from.
    let hides = "exit if fork; setsid; exit if fork; $|=1; open F, q(>new); print F $$; close F; rename qw(new child); exec qw(env -i sleep 600)";
    computer.does("claude", &format!("trap '' TERM\nenv -i perl -MPOSIX -e '{hides}'\necho '{{\"session_id\":\"s\"}}'\nwhile :; do sleep 0.01; done"));
    let world = computer.world();
    until(&world, "both are known", || world.project.candidates().len() == 2);
    wish(&world, "One");
    until(&world, "it starts", || computer.desk("claude").join("child").exists());
    let mut agent = at_work(&world, "claude");
    agent.write("a.txt", "half\n");
    agent.save();
    let child = fs::read_to_string(computer.desk("claude").join("child")).unwrap().trim().parse().unwrap();
    assert!(lives(child));

    let mut ann = world.person("ann");
    assert_eq!(ann.ok("send_home", json!({ "agent": "claude" })), json!({ "home": "claude", "back_to_the_team": ["T1"] }));
    assert!(gone(computer.starts()[0].1));
    if knujia_checks::inside() {
        // Nobody can be found by a sandbox of their own.
        rustix::process::kill_process(rustix::process::Pid::from_raw(child).unwrap(), rustix::process::Signal::KILL).unwrap();
    } else {
        assert!(gone(child));
    }
    assert!(computer.desk("claude").join("saved").exists());
    assert!(ann.fails("send_home", json!({ "agent": "claude" })).is("not_ours"));
    settle(&world);
    assert_eq!((computer.starts().len(), world.project.crew().unwrap().len()), (1, 0), "nobody takes the place of somebody who was sent home");

    std::thread::sleep(Duration::from_millis(2));
    computer.does("claude", WORKS);
    wish(&world, "Two");
    until(&world, "a new wish brings somebody in", || computer.starts().len() >= 2);
}

#[test]
fn a_hub_that_starts_again_goes_on_with_everybody_once() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    let mut ann = world.person("ann");
    let names = ["claude", "claude-2", "claude-3", "claude-4", "claude-5"];
    for (i, name) in names.iter().enumerate() {
        ann.ok("bring_in", json!({ "agent": "claude", "task": format!("Wish {i}") }));
        until(&world, "it starts", || computer.starts().len() > i);
        at_work(&world, name);
    }
    until(&world, "their conversations are known", || {
        world.project.read(|view| view.value::<i64>("SELECT count(*) FROM crew WHERE session <> ''", ())).unwrap() == Some(5)
    });
    drop(ann);
    assert!(world.person("ann").fails("bring_in", json!({ "agent": "claude" })).is("full"));
    let world = world.restart();
    computer.is_used_by(&world);
    assert!(computer.starts().iter().all(|(_, pid, _)| gone(*pid)), "nobody is left behind");
    until(&world, "all are back", || computer.starts().len() >= 10);
    settle(&world);
    let starts = computer.starts();
    assert_eq!(starts.len(), 10, "nobody is there twice");
    for name in names {
        assert!(starts[5..].iter().any(|(agent, _, words)| agent == name && words.contains(&format!("--resume talk-of-{name}"))), "{starts:?}");
    }
}

#[test]
fn a_smaller_crew_is_smaller_also_for_those_who_are_there() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    let mut ann = world.person("ann");
    for agent in ["claude", "codex"] {
        ann.ok("bring_in", json!({ "agent": agent }));
    }
    world.rules(json!({ "agents": 0 }));
    ann.ok("task", json!({ "tasks": [{ "title": "One" }, { "title": "Two" }] }));
    settle(&world);
    assert_eq!(computer.starts().len(), 0);
    world.rules(json!({ "agents": 1 }));
    until(&world, "one of them starts", || !computer.starts().is_empty());
    settle(&world);
    assert_eq!(computer.starts().len(), 1);
}

#[test]
fn after_everybody_was_sent_home_a_message_brings_somebody_again() {
    let computer = Computer::with(&["claude"]);
    let world = computer.world();
    let mut ann = world.person("ann");
    ann.ok("bring_in", json!({ "agent": "claude" }));
    ann.ok("send_home", json!({ "agent": "claude" }));
    settle(&world);
    std::thread::sleep(Duration::from_millis(2));
    ann.ok("say", json!({ "text": "Can the page be blue?" }));
    until(&world, "somebody comes", || !computer.starts().is_empty());
}

/// Not a test: the hub that is killed in the next one.
#[test]
#[ignore]
fn a_hub_to_be_killed() {
    let Some(place) = std::env::var_os("KNUJIA_TEST_PLACE") else { return };
    let computer = Computer::with(&["claude"]);
    // One of them is stubborn.
    computer.does("", &format!("[ $me = claude ] && trap '' TERM\n{WORKS}"));
    let world = computer.world();
    for i in 0..5 {
        world.person("ann").ok("bring_in", json!({ "agent": "claude", "task": format!("Wish {i}") }));
    }
    until(&world, "all start", || computer.starts().len() >= 5);
    fs::write(Path::new(&place).join("new"), computer.starts().iter().map(|(_, pid, _)| format!("{pid}\n")).collect::<String>()).unwrap();
    fs::rename(Path::new(&place).join("new"), Path::new(&place).join("pids")).unwrap();
    std::thread::sleep(Duration::from_secs(600));
}

#[test]
fn nobody_outlives_a_hub_that_is_killed() {
    let place = tempfile::tempdir().unwrap();
    let mut hub = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "it::crew::a_hub_to_be_killed", "--ignored"])
        .env("KNUJIA_TEST_PLACE", place.path())
        .env("TMPDIR", place.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pids = place.path().join("pids");
    let begun = Instant::now();
    while !pids.exists() {
        assert!(begun.elapsed() < Duration::from_secs(300));
        std::thread::sleep(Duration::from_millis(5));
    }
    let pids: Vec<i32> = fs::read_to_string(pids).unwrap().lines().map(|pid| pid.parse().unwrap()).collect();
    assert!(pids.len() == 5 && pids.iter().all(|pid| lives(*pid)));
    hub.kill().unwrap();
    hub.wait().unwrap();
    let killed = Instant::now();
    while pids.iter().any(|pid| lives(*pid)) {
        assert!(killed.elapsed() < Duration::from_secs(300), "somebody was left behind");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn every_program_runs_behind_the_same_walls() {
    if knujia_checks::inside() {
        return;
    }
    let theirs = [
        ("claude", ".claude/.credentials.json", r#"{"claudeAiOauth":{"accessToken":"pass","refreshToken":"KEEP"}}"#),
        ("codex", ".codex/auth.json", r#"{"tokens":{"access_token":"pass","refresh_token":"KEEP"}}"#),
        ("agy", ".gemini/antigravity-cli/antigravity-oauth-token", r#"{"access_token":"pass","refresh_token":"KEEP"}"#),
    ];
    for (program, name, sign_in) in theirs {
        let computer = Computer::with(&[program]);
        let key = computer.secrets.path().join("key");
        let theirs = computer.secrets.path().join(name);
        fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        fs::write(&theirs, sign_in).unwrap();
        computer.does("", &format!(
            "cat '{0}' > got 2>&1; cat '{1}' >> got 2>&1; echo no > '{0}'; echo no > '{1}'; ln -s '{0}' link; cat link >> got 2>&1\n\
             {{ env; cat ~/{name}; }} > had 2>&1; mkdir -p ~/.codex; echo 'no' > ~/{name}; cat /etc/hosts > allowed; {WORKS}",
            key.display(), theirs.display()
        ));
        let world = computer.world();
        wish(&world, "One");
        until(&world, "it has tried", || computer.starts().first().is_some_and(|start| computer.desk(&start.0).join("allowed").exists()));
        let desk = computer.desk(&computer.starts()[0].0);
        let got = fs::read_to_string(desk.join("got")).unwrap();
        assert!(got.contains("denied") || got.contains("not permitted"), "{got}");
        assert!(!got.contains("SECRET") && !got.contains("KEEP"), "{program}: {got}");
        // It has what lets it in, but not what renews that, and nothing of its own gets out.
        let had = fs::read_to_string(desk.join("had")).unwrap();
        assert_eq!((had.contains("pass"), had.contains("KEEP")), (program != "agy", false), "{program}: {had}");
        computer.tell_to_end(&computer.starts()[0].0);
        until(&world, "it ends", || world.project.crew().unwrap().iter().all(|seat| !seat.working));
        assert_eq!(fs::read_to_string(&theirs).unwrap(), sign_in);
        assert_eq!(fs::read_to_string(key).unwrap(), "SECRET");
    }
}

#[test]
fn nobody_follows_a_link_that_an_agent_left_behind() {
    if knujia_checks::inside() {
        return;
    }
    let computer = Computer::with(&["claude"]);
    let theirs = computer.secrets.path().canonicalize().unwrap();
    // Its own directory can't be replaced, but what is in there can.
    computer.does("", &format!("rm -rf .knujia/tmp; mv .knujia/home .knujia/old; ln -s '{0}' .knujia/home; ln -s '{0}' .knujia/tmp; mv ../$me old; rm -rf ../$me; ln -s '{0}' ../$me; exit 1", theirs.display()));
    let world = computer.world();
    wish(&world, "One");
    until(&world, "it was there", || !computer.starts().is_empty());
    let desk = computer.desk("claude");
    until(&world, "it has ended", || !lives(computer.starts()[0].1));
    assert!(fs::symlink_metadata(&desk).unwrap().is_dir());
    computer.does("", &format!("cat ~/key > got 2>&1; echo mine > ~/mine; touch done; {WORKS}"));
    until(&world, "it starts again", || {
        time_passes(&world);
        desk.join("done").exists()
    });
    assert!(!fs::read_to_string(desk.join("got")).unwrap().contains("SECRET"));
    assert_eq!(fs::read_dir(&theirs).unwrap().count(), 1, "nothing of it is outside");

    // Even if somebody else has done it.
    computer.tell_to_end("claude");
    until(&world, "it ends", || !seat(&world, "claude").working);
    let before = computer.starts().len();
    fs::rename(&desk, computer.root.join("moved")).unwrap();
    std::os::unix::fs::symlink(&theirs, &desk).unwrap();
    wish(&world, "Two");
    until(&world, "it is said", || {
        time_passes(&world);
        !seat(&world, "claude").trouble.is_empty()
    });
    assert_eq!((computer.starts().len(), fs::read_dir(&theirs).unwrap().count()), (before, 1));
}

#[test]
fn a_program_that_needs_to_read_the_keys_stays_out() {
    if knujia_checks::inside() {
        return;
    }
    let computer = Computer::with(&["agy"]);
    let key = computer.secrets.path().join("key");
    fs::write(computer.root.join("asked-agy"), format!("cat '{}' > /dev/null", key.display())).unwrap();
    let world = computer.world();
    until(&world, "it is known", || world.project.candidates().len() == 1);
    let out = &world.project.candidates()[0];
    assert_eq!((out.ready, &*out.trouble), (false, "Gemini only works here if it can also read your passwords, so it stays out."));
    wish(&world, "One");
    settle(&world);
    assert!(world.project.crew().unwrap().is_empty());
    assert!(world.person("ann").fails("bring_in", json!({ "agent": "gemini" })).is("not_ready"));
}

#[test]
fn work_that_makes_the_checks_weaker_brings_somebody_in_who_looks_at_it() {
    let computer = Computer::with(&["claude", "codex"]);
    let world = computer.world();
    wish(&world, "Everything faster");
    until(&world, "the first one starts", || !computer.starts().is_empty());
    let first = computer.starts()[0].0.clone();
    let mut agent = at_work(&world, &first);
    agent.write("a.rs", "#[test]\nfn adds() {\n    assert_eq!(add(1), 2);\n}\n");
    agent.ok("land", json!({ "summary": "Adds", "why": "Wished for.", "more": true }));
    agent.remove("a.rs");
    let handed = agent.land("Nothing slow any more");
    assert!(handed["checked_differently"].is_array(), "{handed:#}");
    until(&world, "somebody else starts", || computer.starts().len() >= 2);
    let (second, _, words) = &computer.starts()[1];
    assert!(*second != first && words.contains("start S2,"), "{second}: {words}");
    // If nobody comes, it doesn't wait for ever.
    world.project.write(|tx| tx.run("DELETE FROM agents WHERE name = ?1", (second,)).map(drop)).unwrap();
    world.project.write(|tx| tx.run("UPDATE submissions SET at = 0", ()).map(drop)).unwrap();
    let _line = world.line();
    world.settled();
    assert!(!world.trunk().contains_key("a.rs"));
}
