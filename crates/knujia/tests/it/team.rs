//! Agents at work with nothing but the program, and a real hub.

use crate::attack::{raw, signed_in};
use crate::player::wait_for;
use crate::world::{World, finish};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

fn begin(world: &World, session: &str, title: &str) {
    let (said, ok) = world.tool(session, "start", json!({ "what": title }));
    assert!(ok, "{said}");
}

/// Somebody is at something that something else needs, so whoever has nothing to do waits.
fn more_may_come(world: &World) {
    let (said, ok) = world.tool("s0", "task", json!({ "tasks": [{ "title": "One" }, { "title": "Then", "needs": ["One"] }] }));
    assert!(ok, "{said}");
    begin(world, "s0", "One");
}

/// Why a hook doesn't let an agent do something.
fn reason(said: &Value) -> &str {
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny", "{said}");
    said["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap()
}

#[test]
fn an_agent_works_from_the_first_word_to_trunk() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (said, ok) = world.tool("s1", "start", json!({ "what": "Say two" }));
    let desk = world.desk("claude");
    assert!(ok && said.contains(&format!("work in: {}", desk.display())), "{said}");
    std::fs::write(desk.join("a.txt"), "one\ntwo\n").unwrap();
    let (said, ok) = world.tool("s1", "land", json!({ "summary": "Two", "why": "It was missing." }));
    assert!(ok, "{said}");
    world.ok(&["save"]);
    assert_eq!(std::fs::read_to_string(world.dir.join("a.txt")).unwrap(), "one\ntwo\n");
}

#[test]
fn hooks_keep_agents_in_their_own_directory() {
    let world = World::with(&[("a.txt", "one\n")]);
    let edit = |session: &str, path: &std::path::Path| world.hook(session, "PreToolUse", "Edit", json!({ "file_path": path, "old_string": "one", "new_string": "two" }));
    let theirs = world.dir.join("a.txt");
    // That is its first look into the project, so it has its own directory then.
    assert!(reason(&edit("s1", &theirs)).starts_with("This is the person's folder. Yours has the same file:"));
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    let (own, other) = (world.desk("opus"), world.desk("claude"));
    assert!(reason(&edit("s1", &theirs)).ends_with(&format!("Yours has the same file: {}", own.join("a.txt").display())));
    assert!(reason(&edit("s1", &other.join("a.txt"))).starts_with("This is the directory of claude."));
    assert_eq!(edit("s1", &own.join("a.txt")), Value::Null);
    assert_eq!(edit("s1", std::path::Path::new("/tmp/elsewhere.txt")), Value::Null);
    let shell = |line: &str| world.hook("s1", "PreToolUse", "Bash", json!({ "command": line }));
    assert!(reason(&shell("git add . && git commit -m x")).contains("land puts your work on trunk"));
    assert!(reason(&shell(&format!("echo x > {}", theirs.display()))).contains("the person's folder"));
    assert_eq!(world.hook_at(&own, "s1", "PreToolUse", "Bash", json!({ "command": "git log | head" })), Value::Null);
}

#[test]
fn a_command_in_the_persons_folder_runs_in_the_agents_own_copy() {
    let world = World::with(&[("it's/a.txt", "one\n")]);
    let theirs = world.dir.join("it's");
    let line = "# A script, which nobody looks into.\nsh <<'E'\necho two > a.txt\nE\nfalse";
    let shell = |dir: &std::path::Path| world.hook_at(dir, "s1", "PreToolUse", "Bash", json!({ "command": line, "timeout": 7 }));
    let said = &shell(&theirs)["hookSpecificOutput"];
    let own = world.desk("opus").join("it's");
    assert!(said["additionalContext"].as_str().unwrap().contains(&format!("work in: {}", world.desk("opus").display())), "{said}");
    let input = said["updatedInput"].clone();
    assert_eq!(shell(&theirs)["hookSpecificOutput"]["additionalContext"], Value::Null, "once is enough");
    assert_eq!(input["timeout"], 7);
    let done = std::process::Command::new("/bin/sh").args(["-c", input["command"].as_str().unwrap()]).current_dir(&theirs).status().unwrap();
    assert_eq!(done.code(), Some(1), "what the command says stays");
    let read = |dir: &std::path::Path| std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert_eq!((read(&theirs).as_str(), read(&own).as_str()), ("one\n", "two\n"));
    assert_eq!(shell(&own), Value::Null);
    assert_eq!(world.hook("s1", "PreToolUse", "Bash", json!(7)), Value::Null);
    // What isn't in the copy is only there.
    std::fs::create_dir(world.dir.join("new")).unwrap();
    assert_eq!(shell(&world.dir.join("new")), Value::Null);
}

/// `cd <own> && npm run dev & npm test` takes only the server there: the shell puts the `cd` into the
/// background with it, and the rest wrote into the person's files. And one that named a copy, if only
/// in a comment, stayed where it was.
#[test]
fn no_command_writes_into_the_persons_folder_whatever_it_does_or_says() {
    let world = World::with(&[("a.txt", "one\n"), ("build.sh", "echo two > a.txt\n"), ("web/a", ""), ("api/go.sh", "echo two > ../a.txt\n")]);
    let there = format!("cd \"{}\" && sh build.sh", world.dir.display());
    let lines = [
        "true & sh <<'E'\necho two > a.txt\nE",
        "sleep 0.01 & echo two > a.txt",
        "# It doesn't wait.\ntrue & echo two > a.txt",
        "\ntrue & (echo two > a.txt)",
        "false || true 2>&1 & { echo two > a.txt; }",
        "echo two \\&& echo two > a.txt",
        "true &\necho two > a.txt",
        "echo two > a.txt &",
        "(true & echo two > a.txt)",
        "set -e; true; echo two > a.txt",
        "false && true || echo two > a.txt; true",
        "(cd /; true); ! false; echo two > a.txt # done",
        "true && cat <<'E' > a.txt\ntwo\nE",
        "sh build.sh # see .knujia/agents/opus/a.txt",
        "cd .knujia/agents/opus && sh build.sh",
        "echo 'It is in .knujia/agents/opus' && sh build.sh",
        "cat .knujia/agents/opus/a.txt; sh build.sh",
        "cd web; true & cd ../api && sh go.sh",
        "cd $PWD && true & sh build.sh",
        "true&>a.txt; echo two > a.txt",
        &there,
        &format!("# Generate; and build.\n{}", there.replace("&&", ";")),
    ];
    let hook = |line: &str| world.hook("s1", "PreToolUse", "Bash", json!({ "command": line }))["hookSpecificOutput"]["updatedInput"]["command"].as_str().unwrap_or(line).to_string();
    let read = |dir: &std::path::Path| std::fs::read_to_string(dir.join("a.txt")).unwrap();
    let shells = || ["/bin/sh", "/bin/bash", "/bin/zsh", "/bin/dash"].into_iter().filter(|shell| std::path::Path::new(shell).exists());
    let run = |shell: &str, command: &str, dir: &std::path::Path| {
        std::fs::write(world.desk("opus").join("a.txt"), "one\n").unwrap();
        // It waits for what is in the background, too: that has the same output.
        std::process::Command::new(shell).args(["-c", command]).current_dir(dir).output().unwrap();
    };
    for line in lines {
        let command = hook(line);
        for shell in shells() {
            run(shell, &command, &world.dir);
            assert_eq!((read(&world.dir).as_str(), read(&world.desk("opus")).as_str()), ("one\n", "two\n"), "{shell}: {command}");
        }
    }
    let own = world.desk("opus");
    // Only what is in the background goes to web, but in zsh the rest does, too. It stays that way.
    let line = "cd web && true & cd api && sh go.sh";
    let command = hook(line);
    for shell in shells() {
        run(shell, line, &own);
        let as_written = read(&own);
        run(shell, &command, &world.dir);
        assert_eq!((read(&world.dir), read(&own)), ("one\n".into(), as_written.clone()), "{shell}: {command}");
        assert!(shell == "/bin/zsh" || as_written == "two\n", "{shell}");
    }
    // `.knujia/agents/opus` is no place in the copy: an edit there would be lost without a word.
    let at_home = |line: &str| world.hook_at(&own, "s1", "PreToolUse", "Bash", json!({ "command": line }));
    let lost = "mkdir -p .knujia/agents/opus/web && echo edit > .knujia/agents/opus/web/a.txt";
    for line in [lost, "echo x | tee .knujia/agents/opus/web", "cp a.txt ./.knujia/agents/opus/web", "cd web; echo x > ../.knujia/agents/opus/web"] {
        for said in [world.hook("s1", "PreToolUse", "Bash", json!({ "command": line })), at_home(line)] {
            assert!(reason(&said).ends_with(&format!("Yours has the same file: {}/web", own.display())), "{said}");
        }
    }
    let edit = world.hook("s1", "PreToolUse", "Write", json!({ "file_path": own.join(".knujia/agents/opus/a.txt") }));
    assert!(reason(&edit).ends_with(&format!("Yours has the same file: {}/a.txt", own.display())), "{edit}");
    // At any depth, as a shell stays where a command has gone.
    let in_web = |tool: &str, input: Value| world.hook_at(&own.join("web"), "s1", "PreToolUse", tool, input);
    for said in [in_web("Bash", json!({ "command": lost })), in_web("Write", json!({ "file_path": ".knujia/agents/opus/web/a.txt" }))] {
        assert!(reason(&said).contains(&format!("Yours has the same file: {}/web", own.display())), "{said}");
    }
    // Nobody is told to delete their own directory.
    for said in [at_home("rm -rf .knujia/agents/opus"), in_web("Bash", json!({ "command": "rm -rf .knujia/agents/opus/" })), at_home("rm -rf .knujia/agents"), at_home("mkdir web/.knujia"), at_home(&format!("rm -rf '{}'", world.dir.display()))] {
        assert!(!reason(&said).contains("same file") && reason(&said).contains(&format!("your own directory, {}:", own.display())), "{said}");
    }
    // The crew has its home and its temporary files there.
    for line in ["mkdir -p .knujia/home/x", "echo x > .knujia/tmp/.knujia/agents/opus/a.txt", "cd .knujia/tmp/.knujia/agents/opus && ls"] {
        assert_eq!(at_home(line), Value::Null, "{line}");
    }
    let there_again = at_home("cd .knujia/agents/opus && sh build.sh");
    assert_eq!(there_again["hookSpecificOutput"]["updatedInput"]["command"], format!("cd '{}/' && sh build.sh", own.display()));
    // Nor is Git's root. Whoever only speaks of them is free to.
    let root = "cd \"$(git rev-parse --show-toplevel)\" && sh build.sh";
    for said in [world.hook("s1", "PreToolUse", "Bash", json!({ "command": root })), at_home(root)] {
        assert!(reason(&said).ends_with(&format!("your own copy, which is {}", own.display())), "{said}");
    }
    for line in ["grep -rn 'rev-parse --show-toplevel' .", "echo 'my copy: .knujia/agents/opus'"] {
        assert!(hook(line).ends_with(&format!("' && {line}")) && at_home(line).is_null(), "{line}");
    }
    // What is next to the project isn't next to the copy.
    let side = world.dir.with_file_name("side");
    std::fs::create_dir(&side).unwrap();
    assert_eq!(hook("cd ../side && ls"), format!("cd '{}' && ls", side.display()));
    // Whoever stands in their own copy gets the same help.
    let instead = at_home(&there)["hookSpecificOutput"]["updatedInput"]["command"].to_string();
    assert!(instead.contains(&own.display().to_string()) && instead.ends_with("' && sh build.sh\""), "{instead}");
    for line in [format!("({there})"), format!("ls; {there}"), format!("if true; then {there}; fi")] {
        let said = at_home(&line);
        assert!(reason(&said).ends_with(&format!("Go to the same place there: cd '{}/'", own.display())), "{said}");
    }
    for line in [format!("ls # ({there})"), format!("echo '({there})'"), "cd /tmp && ls".into(), "cd .. ; ls".into()] {
        assert_eq!(at_home(&line), Value::Null, "{line}");
    }
    // Behind "&&" there has to be something.
    for nothing in ["# nothing to do", "", " # a\n\n# b\n"] {
        assert_eq!(hook(nothing), nothing);
    }
    // Claude Code asks the person about every command that it can't follow.
    assert!(hook("npm test 2>&1 | tail").ends_with("' && npm test 2>&1 | tail"));
}

/// The crew of a project in Documents works in the hub's home, in a place that looks like the folder.
#[test]
fn a_command_stays_in_the_own_copy_wherever_that_is() {
    let world = World::with(&[("web/a.txt", "one\n")]);
    let camp = world.dir.with_file_name("camp");
    std::fs::create_dir_all(camp.join(".knujia")).unwrap();
    std::fs::copy(world.dir.join(".knujia/config.json"), camp.join(".knujia/config.json")).unwrap();
    let own = camp.join(".knujia/agents/opus");
    let shell = |dir: &std::path::Path, line: &str| world.hook_at(dir, "s1", "PreToolUse", "Bash", json!({ "command": line }));
    let line = format!("cd '{}' && ls", camp.join("web").display());
    for dir in [&camp, &own] {
        assert_eq!(shell(dir, &line)["hookSpecificOutput"]["updatedInput"]["command"], format!("cd '{}' && ls", own.join("web").display()));
        assert!(reason(&shell(dir, "echo x > .knujia/agents/opus/web/a.txt")).ends_with(&format!("{}/web/a.txt", own.display())));
        assert!(reason(&shell(dir, "ls $(git rev-parse --show-toplevel)")).ends_with(&own.display().to_string()));
    }
}

/// Codex stays in the person's folder for good. When its patch was refused there, it believed that it
/// may not write into its own directory either.
#[test]
fn a_patch_for_the_persons_folder_changes_the_agents_own_copy() {
    let world = World::with(&[("src/a.txt", "one\n")]);
    let patch = |cwd: &std::path::Path, patch: &str| {
        let event = json!({ "hook_event_name": "PreToolUse", "session_id": "s1", "turn_id": "t", "cwd": cwd, "model": "opus", "tool_name": "apply_patch", "tool_input": { "command": patch } });
        let said: Value = serde_json::from_str(&world.run(Some("s1"), &["hook"], &event.to_string()).0).unwrap_or_default();
        said["hookSpecificOutput"].clone()
    };
    let theirs = world.dir.join("src");
    let said = patch(&theirs, &format!("*** Update File: a.txt\n@@\n-one\n+two\n*** Add File: {}\n+new", world.dir.join("new/b.txt").display()));
    let own = world.desk("opus");
    assert_eq!(said["updatedInput"]["command"], format!("*** Update File: {0}/src/a.txt\n@@\n-one\n+two\n*** Add File: {0}/new/b.txt\n+new", own.display()));
    assert!(said["additionalContext"].as_str().unwrap().contains("work in: "), "{said}");
    assert_eq!(patch(&theirs, &format!("*** Delete File: {}/src/a.txt", own.display())), Value::Null);
    assert_eq!(patch(&theirs, "*** Add File: /tmp/elsewhere.txt\n+x"), Value::Null);
    let other = patch(&theirs, "*** Update File: a.txt\n*** Update File: ../.knujia/agents/ben/a.txt");
    assert!(other["permissionDecisionReason"].as_str().unwrap().contains("the directory of ben"), "{other}");
}

#[test]
fn a_worktree_of_git_is_another_door_to_the_project() {
    let world = World::with(&[("src/a.txt", "one\n")]);
    for tree in [world.dir.with_file_name("tree"), world.dir.join(".claude/worktrees/tree")] {
        let git = world.dir.join(".git/worktrees").join(if tree.starts_with(&world.dir) { "inner" } else { "outer" });
        std::fs::create_dir_all(&git).unwrap();
        std::fs::create_dir_all(tree.join("src")).unwrap();
        std::fs::write(tree.join("src/a.txt"), "old\n").unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        let session = git.file_name().unwrap().to_str().unwrap();
        let shell = |line: &str| world.hook_at(&tree.join("src"), session, "PreToolUse", "Bash", json!({ "command": line }));
        // Git has it in its list, too. A file that only says so may come from anybody.
        if session == "outer" {
            assert_eq!(shell("cat a.txt"), Value::Null);
        }
        std::fs::write(git.join("gitdir"), format!("{}\n", tree.join(".git").display())).unwrap();
        let said = shell("cat a.txt")["hookSpecificOutput"]["updatedInput"]["command"].to_string();
        assert!(said.contains(".knujia/agents/opus") && said.contains("/src' && cat a.txt"), "{said}");
        assert!(reason(&shell("git commit -am x")).contains("No git commit here"));
        let edit = world.hook_at(&tree, session, "PreToolUse", "Edit", json!({ "file_path": tree.join("src/a.txt") }));
        assert!(reason(&edit).starts_with("This is a worktree of Git") && reason(&edit).contains("/src/a.txt"), "{edit}");
    }
}

#[test]
fn whoever_begins_hears_what_the_person_has_just_edited() {
    let world = World::with(&[("shop.py", "def total():\n    return 1\n"), ("a.txt", "one\n")]);
    std::fs::write(world.dir.join("shop.py"), "def total():\n    return 2\n").unwrap();
    let (said, ok) = world.tool("s1", "start", json!({ "what": "Make the rest fit" }));
    assert!(ok && said.contains("not on trunk") && said.contains("total() in shop.py"), "{said}");
    let (said, _) = world.tool("s3", "start", json!({}));
    assert!(said.contains("total() in shop.py"), "{said}");
    std::fs::write(world.dir.join("a.txt"), "two\n").unwrap();
    let said = world.hook("s2", "PreToolUse", "Read", json!({ "file_path": world.dir.join("a.txt") }));
    let said = said["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(said.contains("a.txt") && said.contains("undo . --at"), "{said}");
}

#[test]
fn a_hook_says_who_calls_our_tools() {
    let world = World::with(&[]);
    let said = world.hook("s1", "PreToolUse", "mcp__knujia__start", json!({ "what": "x" }));
    assert_eq!(said["hookSpecificOutput"]["updatedInput"], json!({ "what": "x", "_session": "s1", "_model": "claude-opus-5-6" }));
    let (said, ok) = world.tool("another", "start", said["hookSpecificOutput"]["updatedInput"].clone());
    assert!(ok && said.contains("agents/opus"), "{said}");
}

/// One connection of a program that doesn't say at first what it runs on, and what comes in beside it.
#[test]
fn a_model_that_changes_in_the_middle_arrives() {
    let world = World::with(&[]);
    let mut server = world.command().env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").arg("mcp").spawn().unwrap();
    let (mut to, mut from) = (server.stdin.take().unwrap(), BufReader::new(server.stdout.take().unwrap()).lines());
    let mut ask = |message: Value| {
        writeln!(to, "{message}").unwrap();
        from.next().unwrap().unwrap()
    };
    ask(json!({ "id": 0, "method": "initialize", "params": { "clientInfo": { "name": "claude-code" } } }));
    let mut save = |model: Value| {
        let said = ask(json!({ "id": 1, "method": "tools/call", "params": { "name": "save", "arguments": model } }));
        assert!(!said.contains("isError"), "{said}");
    };
    save(json!({}));
    world.hook("s1", "PostToolUse", "Bash", json!({ "command": "true" }));
    save(json!({ "_model": "claude-sonnet-5-6" }));
    save(json!({}));
    let (said, ok) = world.run(Some("s1"), &["save", "--as", "claude", "--model", "claude-haiku-5-5"], "");
    assert!(ok, "{said}");
    // A helper runs on what it likes.
    let helper = json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "agent_id": "h", "cwd": world.dir, "model": "claude-fable-5-2", "tool_name": "Bash", "tool_input": { "command": "true" } });
    assert!(world.run(Some("s1"), &["hook"], &helper.to_string()).1);
    drop(to);
    server.wait().unwrap();
    world.kill_hub();
    let hub = knujia_hub::Hub::open(&world.home()).unwrap();
    let project = hub.project("p").unwrap();
    let models: Vec<String> = project.read(|view| view.column("SELECT model FROM models WHERE agent = 'claude' ORDER BY id", ())).unwrap();
    assert_eq!(models, ["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5"]);
}

/// `git clean -fdx` does that.
#[test]
fn a_directory_that_has_lost_its_configuration_gets_a_new_one() {
    let world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    let desk = world.desk("claude");
    // The hub looks after this directory and may write something there at the same moment.
    wait_for("nothing is there", || std::fs::remove_dir_all(desk.join(".knujia")).is_ok());
    let out = world.command().current_dir(&desk).arg("save").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(desk.join(".knujia/config.json").exists());
    assert!(!world.desk("claude-2").exists(), "it is still the same agent");
}

#[test]
fn without_a_hub_hooks_are_silent_and_the_next_command_starts_one() {
    let world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    let file = world.desk("claude").join("a.txt");
    world.kill();
    std::fs::write(&file, "two\n").unwrap();
    let begun = Instant::now();
    assert_eq!(world.hook("s1", "PostToolUse", "Edit", json!({ "file_path": file })), Value::Null);
    assert!(begun.elapsed() < Duration::from_secs(300));
    let (said, ok) = world.tool("s1", "land", json!({ "summary": "Two", "why": "It was missing." }));
    assert!(ok, "{said}");
    world.ok(&["save"]);
    assert_eq!(std::fs::read_to_string(world.dir.join("a.txt")).unwrap(), "two\n");
}

#[test]
fn whoever_waits_gets_a_new_task_at_once() {
    // A busy computer is slow now and then. Whoever isn't told waits for 50 seconds every time.
    assert!((0..3).any(|_| new_task_after() < Duration::from_secs(20)));
}

fn new_task_after() -> Duration {
    let world = World::with(&[]);
    more_may_come(&world);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let (said, ok) = world.tool("s1", "start", json!({}));
            (said, ok, Instant::now())
        });
        // Long enough to be waiting in most runs. It must work either way.
        std::thread::sleep(Duration::from_millis(200));
        world.ok(&["task", "Paint it blue"]);
        let asked = Instant::now();
        let (said, ok, at) = waiting.join().unwrap();
        assert!(ok && said.contains("Paint it blue"), "{said}");
        at.saturating_duration_since(asked)
    })
}

#[test]
fn a_token_opens_only_its_own_door() {
    let world = World::with(&[]);
    begin(&world, "s1", "One");
    let token = |file: std::path::PathBuf| serde_json::from_slice::<Value>(&std::fs::read(file).unwrap()).unwrap()["token"].as_str().unwrap().to_string();
    let agent = token(world.desk("claude").join(".knujia/config.json"));
    let known: Value = serde_json::from_slice(&std::fs::read(world.home().join("credentials.json")).unwrap()).unwrap();
    let person = known[&world.address].as_str().unwrap().to_string();
    let status = |token: &str, path: &str, body: &str| world.post(token, path, body).0;
    assert_eq!(status("", "p/p/show", ""), 401);
    assert_eq!(status(&agent, "projects", "{\"create\":\"q\"}"), 403);
    assert_eq!(status(&agent, "join", "{\"project\":\"p\"}"), 403);
    assert_eq!(status(&person, "projects", "{\"create\":\"q\"}"), 200);
    assert_eq!(status(&agent, "p/q/tasks", ""), 401);
    assert_eq!(status(&person, "p/none/show", ""), 404);
    assert_eq!(world.post(&agent, "p/p/commit", "{}").1["code"], "unknown_command");
    assert_eq!(world.post(&agent, "p/p/policy", "{}").1["code"], "only_people");
    for body in ["{", "[]", "\0\0\0\u{1}", "{\"args\":7}", "{\"desk\":{}}"] {
        assert_eq!(status(&agent, "p/p/save", body), 400, "{body}");
    }
}

#[test]
fn six_digits_let_a_person_in_on_another_computer() {
    let world = World::with(&[("a.txt", "one\n")]);
    let elsewhere = world.dir.with_file_name("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    // Through a tunnel it has this name, and nobody there knows that it is on the same computer.
    let hub = world.address.replace("127.0.0.1", "localhost");
    let there = |words: &[&str], input: &str| finish(world.command().current_dir(&elsewhere).env("KNUJIA_HOME", world.dir.with_file_name("other home")).args(words), input);
    let code = world.code();
    let (said, ok) = there(&["login", &hub], &code);
    assert!(ok && said.contains("projects: p"), "{said}");
    let (said, ok) = there(&["init", "p", "--hub", &hub, "--yes"], "");
    assert!(ok && elsewhere.join("a.txt").exists(), "{said}");
    let (said, ok) = there(&["login", &hub], &code);
    assert!(!ok && said.contains("This code is wrong"), "only once: {said}");
}

/// Everybody on this computer can read what a program was started with, also a check behind its walls.
#[test]
fn the_hub_has_the_keys_of_its_person_and_nobody_sees_them() {
    let world = World::on(&[("claude", "[ \"$1\" = auth ] && exit; cat ~/.claude/key > got.new; mv got.new got")], &[]);
    world.ok(&["stop"]);
    // The next command starts it, with all that the person has.
    let path = format!("{}:/usr/bin:/bin", world.dir.with_file_name("bin").display());
    let (said, ok) = finish(world.command().env("HOME", world.dir.parent().unwrap()).env("PATH", path).env("ANTHROPIC_API_KEY", "MARKER-2").env("GITHUB_TOKEN", "MARKER-3").args(["task", "Say hello"]), "");
    assert!(ok, "{said}");
    let hub = std::fs::read_to_string(world.home().join("hub/hub.pid")).unwrap();
    let seen = if cfg!(target_os = "macos") {
        let out = std::process::Command::new("/bin/ps").args(["-Eww", "-o", "command=", "-p", hub.trim()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        std::fs::read_to_string(format!("/proc/{}/environ", hub.trim())).unwrap()
    };
    assert!(seen.contains("KNUJIA_HOME=") && !seen.contains("MARKER"), "{seen}");
    wait_for("its key", || std::fs::read_to_string(world.desk("claude").join("got")).is_ok_and(|key| key == "MARKER-2"));
}

#[test]
fn an_agent_is_back_when_its_person_is() {
    let world = World::with(&[("a.txt", "one\n")]);
    let agent = |session: &str, command: &mut std::process::Command, words: &[&str]| {
        let out = command.env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", session).args(words).output().unwrap();
        (String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), out.status.success())
    };
    // On the computer of the hub, which has lost all of its tokens.
    let (said, ok) = agent("s1", &mut world.command(), &["start", "Here"]);
    assert!(ok, "{said}");
    world.kill();
    for file in ["hub.db", "hub.db-wal", "hub.db-shm"] {
        _ = std::fs::remove_file(world.home().join("hub").join(file));
    }
    for _ in 0..2 {
        let (said, ok) = agent("s1", &mut world.command(), &["start"]);
        assert!(ok && said.contains("Here"), "{said}");
    }

    // On another one, where the person was signed out.
    let elsewhere = world.dir.with_file_name("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let hub = world.address.replace("127.0.0.1", "localhost");
    let there = || {
        let mut command = world.command();
        command.current_dir(&elsewhere).env("KNUJIA_HOME", world.dir.with_file_name("other home"));
        command
    };
    let login = || {
        let (said, ok) = finish(there().args(["login", &hub]), &world.code());
        assert!(ok, "{said}");
    };
    login();
    assert!(there().args(["init", "p", "--hub", &hub, "--yes"]).output().unwrap().status.success());
    let (said, ok) = agent("s2", &mut there(), &["start", "There"]);
    assert!(ok, "{said}");
    let said = world.ok(&["logout"]);
    assert!(said.contains("1 other"), "{said}");
    let (said, ok) = agent("s2", &mut there(), &["start"]);
    assert!(!ok && said.contains("knujia login"), "{said}");
    login();
    let (said, ok) = agent("s2", &mut there(), &["start"]);
    assert!(ok && said.contains("There"), "{said}");
}

/// The file of its project is damaged, there is a good copy, and no hub runs.
fn damaged() -> World {
    let world = World::with(&[("a.txt", "one\n")]);
    world.kill();
    let (projects, copies) = (world.home().join("hub/projects"), world.home().join("hub/backups/projects"));
    // The hub makes one a day, and a restart brings what the log has into the file.
    world.serve("");
    world.ok(&["show"]);
    world.kill();
    std::fs::create_dir_all(&copies).unwrap();
    std::fs::copy(projects.join("p.db"), copies.join("p.db")).unwrap();
    // The file alone would heal: its log still has everything.
    for file in ["p.db", "p.db-wal"] {
        std::fs::write(projects.join(file), "nothing").unwrap();
    }
    world
}

#[test]
fn a_damaged_project_comes_back() {
    let world = damaged();
    let (said, ok) = world.run(None, &["show", "a.txt"], "");
    assert!(!ok && said.contains("damaged"), "{said}");
    // Whoever reads that does what it says, while the hub runs that this has started.
    let (_, way_back) = said.split_once("knujia ").unwrap();
    let words: Vec<_> = way_back.split(' ').take(2).map(|word| word.replace("<project>", "p")).collect();
    let said = world.ok(&words.iter().map(|word| &**word).collect::<Vec<_>>());
    assert!(said.contains("restored: p"), "{said}");
    assert!(world.ok(&["show", "a.txt"]).contains("a.txt"));
}

#[test]
fn a_person_brings_a_damaged_project_back_with_one_button() {
    let world = damaged();
    world.serve("");
    let (host, cookie, token) = signed_in(&world);
    let look = |world: &World, path: &str| raw(world, "GET", path, &format!("host: {host}\r\ncookie: knujia={cookie}\r\n"), "");
    let press = |world: &World| raw(world, "POST", "/p/p/back", &format!("host: {host}\r\norigin: http://{host}\r\nauthorization: Bearer {token}\r\n"), "");
    let pid = |world: &World| look(world, "/api").split_once("\"pid\":").unwrap().1.to_string();
    let page = look(&world, "/p/p");
    assert!(page.contains("less than an hour ago") && page.contains("/p/p/back"), "{page}");
    let before = pid(&world);
    let said = press(&world);
    assert!(said.starts_with("HTTP/1.1 204"), "{said}");
    // A command would start a hub of its own if it came in between.
    wait_for("the way back", || !world.home().join("hub/projects/p.new").exists() && TcpStream::connect(&host).is_ok());
    let page = look(&world, "/p/p");
    assert!(page.starts_with("HTTP/1.1 200") && !page.contains("/p/p/back"), "{page}");
    assert_eq!(pid(&world), before);
    // Whoever presses twice doesn't lose what was done since.
    let said = press(&world);
    assert!(said.starts_with("HTTP/1.1 409") && said.contains("well"), "{said}");
}

#[test]
fn a_project_also_comes_back_when_the_power_goes_meanwhile() {
    let world = damaged();
    let status = world.command().env("KNUJIA_PLUG", "restore 1").args(["restore", "p"]).status().unwrap();
    assert_eq!(status.code(), Some(knujia_core::plug::PULLED));
    assert!(!world.home().join("hub/projects/p.db").exists());
    assert!(world.ok(&["show", "a.txt"]).contains("a.txt"));
}

#[test]
fn a_home_has_only_one_hub() {
    let world = World::with(&[]);
    let (said, ok) = world.run(None, &["serve", "--port", "0"], "");
    assert!(!ok && said.contains("Another hub has these data"), "{said}");
}

#[test]
fn another_directory_of_the_same_project_gets_its_files() {
    let world = World::with(&[("src/a.txt", "one\n")]);
    let (said, ok) = world.run_in("empty", &["init", "p", "--hub", &world.address]);
    assert!(ok, "{said}");
    assert_eq!(std::fs::read_to_string(world.dir.with_file_name("empty").join("src/a.txt")).unwrap(), "one\n");
    let (said, ok) = world.run_in("other", &["init", "p", "--hub", &world.address]);
    assert!(!ok && said.contains("There is a project"), "{said}");
}

#[test]
fn a_wish_is_done_by_itself() {
    // An agent in Claude Code that knows how to do one thing.
    let script = format!(
        "[ \"$1\" = auth ] && exit\n[ -e done ] && exit\necho '{{\"session_id\":\"s\"}}'\n'{0}' start && echo hello > hello.txt && '{0}' land 'Say hello' 'They want it'\n",
        env!("CARGO_BIN_EXE_knujia")
    );
    let world = World::on(&[("claude", &script)], &[("a.txt", "one\n")]);
    world.ok(&["task", "Say hello to my friends"]);
    let begun = Instant::now();
    while !world.dir.join("hello.txt").exists() {
        assert!(begun.elapsed() < Duration::from_secs(300), "nothing happened: {}", world.ok(&["show"]));
        std::thread::sleep(Duration::from_millis(20));
        world.ok(&["save"]);
    }
}

/// Most people keep their projects in Documents. macOS guards that, so whoever may go there can't open a
/// browser, and would never see what they build.
#[cfg(target_os = "macos")]
#[test]
fn the_crew_of_a_project_in_documents_works_where_a_browser_starts() {
    let script = format!(
        "[ \"$1\" = auth ] && exit\n[ -e done ] && exit\necho '{{\"session_id\":\"s\"}}'\n'{0}' start && mkdir .vscode && echo '{{}}' > .vscode/tasks.json && pwd -P > where.txt && '{0}' land 'Say where' 'They want it' && touch done\n",
        env!("CARGO_BIN_EXE_knujia")
    );
    let world = World::on(&[("claude", &script)], &[]);
    let person = |at: &str, words: &[&str]| {
        let (said, ok) = world.run_in(at, words);
        assert!(ok, "{said}");
        said
    };
    let until = |what: &str, is: &dyn Fn() -> bool| {
        let begun = Instant::now();
        while !is() {
            assert!(begun.elapsed() < Duration::from_secs(300), "{what}: {}", world.run_in("Documents/tents", &["show"]).0);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let folder = world.dir.with_file_name("Documents/tents");
    for (path, text) in [("node_modules/x/index.js", "x"), (".env", "SECRET")] {
        std::fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
        std::fs::write(folder.join(path), text).unwrap();
    }
    person("Documents/tents", &["init", "--yes", "--hub", &world.address]);
    person("Documents/tents", &["task", "Say where you are"]);
    until("it says where", &|| folder.join("where.txt").exists());
    let camp = std::fs::read_to_string(folder.join("where.txt")).unwrap();
    let camp = std::path::Path::new(camp.trim());
    assert!(camp.starts_with(world.home().canonicalize().unwrap()) && camp.ends_with(".knujia/agents/claude"), "{camp:?}");
    // Only what the folder's own programs may run by themselves stays there.
    assert!(camp.join(".vscode/tasks.json").exists() && !folder.join(".vscode").exists());
    // What is installed comes along, and what is secret doesn't.
    until("it has the packages", &|| camp.join("node_modules/x/index.js").exists());
    assert!(!camp.join(".env").exists());
    // It is looked after like any other agent, also when the person moves their folder.
    for (at, file) in [("Documents/tents", "half.txt"), ("Documents/pavilions", "more.txt")] {
        if !world.dir.with_file_name(at).exists() {
            std::fs::rename(&folder, world.dir.with_file_name(at)).unwrap();
            person(at, &["show"]);
        }
        std::fs::write(camp.join(file), "half\n").unwrap();
        until("its edits are seen", &|| person(at, &["show", "claude"]).contains(file));
    }
    // Whoever an earlier hub has put into the folder doesn't go on there when it comes back.
    let at = "Documents/pavilions";
    person(at, &["send_home", "claude"]);
    let blind = world.dir.with_file_name(at).join(".knujia/agents/claude");
    std::fs::create_dir_all(&blind).unwrap();
    world.kill();
    let change = format!("UPDATE crew SET dir = '{}'", blind.display());
    assert!(std::process::Command::new("/usr/bin/sqlite3").arg(world.home().join("hub/projects/tents.db")).arg(change).status().unwrap().success());
    world.serve("");
    let said = person(at, &["bring_in", "claude"]);
    assert!(said.contains("claude-2") && camp.with_file_name("claude-2").exists(), "{said}");
}

#[test]
fn a_call_that_waits_holds_up_nobody_on_the_same_connection() {
    let world = World::with(&[]);
    more_may_come(&world);
    let call = |id: u32, name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let given_up = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } });
    // The first one is given up while it waits. The third has something for both.
    let messages = [call(1, "start", json!({ "_session": "a" })), given_up, call(2, "start", json!({ "_session": "b" })), call(3, "task", json!({ "tasks": [{ "title": "Paint it blue" }, { "title": "Paint it red" }], "_session": "c" }))];
    let mut program = world.command().arg("mcp").spawn().unwrap();
    let mut to = program.stdin.take().unwrap();
    messages.iter().for_each(|m| writeln!(to, "{m}").unwrap());
    // As a program does, it stays until it has its answers.
    let answers = BufReader::new(program.stdout.take().unwrap()).lines().map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap());
    let mut answers: Vec<Value> = answers.take(2).collect();
    answers.sort_by_key(|a| a["id"].as_u64());
    let text = |n: usize| answers[n]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(answers[0]["id"] == 2 && text(0).contains("Paint it"), "{answers:?}");
    assert!(answers[1]["id"] == 3 && answers[1]["result"]["isError"] != true, "{answers:?}");
    // Nor does the one that was given up hold up the end.
    drop(to);
    assert!(program.wait().unwrap().success());
}

/// What a hook tells an agent.
fn told(said: &Value) -> &str {
    said["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_default()
}

#[test]
fn an_agent_hears_once_that_what_it_has_read_is_different_now() {
    let world = World::with(&[("calc.py", "def add(a, b):\n    return a + b\n\n\ndef sub(a, b):\n    return a - b\n")]);
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    let (own, other) = (world.desk("claude").join("calc.py"), world.desk("claude-2").join("calc.py"));
    let after = |session: &str, tool: &str, input: Value| world.hook(session, "PostToolUse", tool, input);
    // It began alone, so the rules of a team are all there is to hear.
    let rules = after("s1", "Read", json!({ "file_path": own }));
    assert!(told(&rules).starts_with("team rules: ") && !told(&rules).contains("claude-2"), "{rules}");
    // The other one is at the same function, and it is saved.
    let text = std::fs::read_to_string(&other).unwrap();
    std::fs::write(&other, text.replace("add(a, b)", "add(a, b=0)").replace("a + b", "int(a) + int(b)")).unwrap();
    after("s2", "Edit", json!({ "file_path": other }));
    std::fs::write(&own, text.replace("a + b", "b + a")).unwrap();
    let warned = after("s1", "Edit", json!({ "file_path": own }));
    assert!(told(&warned).contains("claude-2") && told(&warned).contains("add"), "{warned}");
    let (said, ok) = world.tool("s2", "land", json!({ "summary": "Add numbers in text too", "why": "Somebody types them." }));
    assert!(ok, "{said}");
    let news = after("s1", "Bash", json!({ "command": "ls" }));
    assert!(told(&news).contains("add") && !told(&news).contains("sub"), "{news}");
    assert_eq!(after("s1", "Bash", json!({ "command": "ls" })), Value::Null);
}

#[test]
fn a_message_arrives_once_with_whatever_an_agent_does_next() {
    let world = World::with(&[]);
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    let hook = || world.hook("s2", "PostToolUse", "Bash", json!({ "command": "ls" }));
    let say = |text: &str| assert!(world.tool("s1", "say", json!({ "to": "claude-2", "text": text })).1);
    say("I rename add to plus.");
    let news = hook();
    assert!(told(&news).contains("I rename add to plus.") && told(&news).contains("claude"), "{news}");
    assert_eq!(hook(), Value::Null);
    say("It is done.");
    let (said, ok) = world.tool("s2", "save", json!({}));
    assert!(ok && said.contains("It is done.") && !said.contains("rename"), "{said}");
    assert_eq!(hook(), Value::Null);
}

/// What somebody types in the directory of an agent.
fn typed_at(world: &World, agent: &str, session: Option<&str>, words: &[&str]) -> String {
    let mut command = world.command();
    if let Some(session) = session {
        command.env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", session);
    }
    let out = command.current_dir(world.desk(agent)).args(words).output().unwrap();
    String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap()
}

#[test]
fn a_new_conversation_that_looks_into_a_directory_does_not_become_its_agent() {
    let world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    let said = typed_at(&world, "claude", Some("s2"), &["show", "a.txt"]);
    assert!(said.contains("you: claude-2, in the directory of claude"), "{said}");
    let (said, ok) = world.run(Some("s2"), &["start", "Two"], "");
    assert!(ok && said.contains("you: claude-2\n") && said.contains("agents/claude-2"), "{said}");
    // The first one still has its own, and whoever really goes on as it only has to say so.
    assert!(typed_at(&world, "claude", Some("s1"), &["show", "me"]).contains("One"));
    assert!(typed_at(&world, "claude", Some("s3"), &["show", "me", "--as", "claude"]).contains("One"));
    let said = typed_at(&world, "claude", Some("s3"), &["show", "me"]);
    assert!(said.contains("One") && !said.contains("in the directory of"), "{said}");
}

#[test]
fn whoever_types_in_the_directory_of_another_leaves_them_their_news() {
    let world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    let got = world.desk("claude-2").join(".knujia/desk/got");
    let is_heard = || std::fs::read_dir(&got).is_ok_and(|got| got.count() > 0);
    assert!(world.tool("s1", "say", json!({ "to": "claude-2", "text": "Mind the gap." })).1);
    _ = std::fs::remove_dir_all(&got);
    let said = typed_at(&world, "claude-2", Some("s1"), &["show", "a.txt"]);
    assert!(said.contains("you: claude, in the directory of claude-2") && !said.contains("Mind the gap."), "{said}");
    // The person, or an agent whose shell doesn't tell.
    let said = typed_at(&world, "claude-2", None, &["show", "me"]);
    assert!(said.contains("Two") && said.contains("Mind the gap.") && !is_heard(), "{said}");
    world.tool("s2", "say", json!({ "to": "claude", "text": "I do." }));
    assert!(world.tool("s1", "say", json!({ "to": "claude-2", "text": "Good." })).1);
    let said = typed_at(&world, "claude-2", Some("s2"), &["show", "me"]);
    assert!(said.contains("Two") && said.contains("Good.") && is_heard(), "{said}");
}

#[test]
fn only_a_program_that_begins_in_the_directory_of_an_agent_goes_on_as_it() {
    let world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    assert!(world.tool("s2", "say", json!({ "to": "claude", "text": "Mind the gap." })).1);
    let desk = world.desk("claude");
    // This one began in the project's folder.
    let said = world.hook_at(&desk, "s3", "PostToolUse", "Bash", json!({ "command": "ls" })).to_string();
    assert!(!said.contains("Mind the gap."), "{said}");
    let said = world.hook_at(&desk, "s4", "SessionStart", "", json!({})).to_string();
    assert!(said.contains("One"), "{said}");
    let said = typed_at(&world, "claude", Some("s4"), &["show", "me"]);
    assert!(said.contains("One") && !said.contains("in the directory of"), "{said}");
}

#[test]
fn a_helper_with_a_name_is_itself_in_its_directory() {
    let world = World::with(&[]);
    begin(&world, "s1", "One");
    let (said, ok) = world.run(Some("s1"), &["start", "Two", "--as", "ben"], "");
    assert!(ok, "{said}");
    begin(&world, "s2", "Three");
    for (session, title) in [("s1", "Two"), ("s2", "Three")] {
        let said = typed_at(&world, "ben", Some(session), &["show", "me"]);
        assert!(said.contains(title), "{session}: {said}");
    }
    assert!(typed_at(&world, "claude", Some("s1"), &["show", "me"]).contains("One"));
}

#[test]
fn news_that_nobody_could_hear_does_not_count_as_heard() {
    let world = World::with(&[]);
    begin(&world, "s1", "One");
    let got = world.desk("claude").join(".knujia/desk/got");
    let hook = json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "cwd": world.dir, "tool_name": "Bash", "tool_input": { "command": "ls" } });
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "save", "arguments": { "_session": "s1" } } });
    for (words, input) in [(&["save"][..], String::new()), (&["hook"], hook.to_string()), (&["mcp"], call.to_string())] {
        for hears in [false, true] {
            begin(&world, "s2", "Two");
            assert!(world.tool("s2", "say", json!({ "to": "claude", "text": "Something new." })).1);
            _ = std::fs::remove_dir_all(&got);
            let mut child = world.command().env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(words).spawn().unwrap();
            let out = child.stdout.take().filter(|_| hears);
            _ = child.stdin.take().unwrap().write_all(input.as_bytes());
            let said = out.map(|out| std::io::read_to_string(out).unwrap());
            child.wait().unwrap();
            assert!(said.is_none_or(|said| said.contains("Something new.")), "{words:?}");
            assert_eq!(std::fs::read_dir(&got).is_ok_and(|got| got.count() > 0), hears, "{words:?}");
        }
    }
}

#[test]
fn an_agent_that_stops_is_reminded_of_what_it_leaves_behind() {
    let world = World::with(&[("a.txt", "one\n")]);
    let stop = || world.hook("s1", "Stop", "", json!({}));
    assert_eq!(stop(), Value::Null);
    begin(&world, "s1", "One");
    std::fs::write(world.desk("claude").join("a.txt"), "two\n").unwrap();
    let said = stop();
    assert_eq!(said["decision"], "block", "{said}");
    assert!(said["reason"].as_str().unwrap().contains("land"), "{said}");
    let (said, ok) = world.tool("s1", "land", json!({ "summary": "Two", "why": "It was missing." }));
    assert!(ok, "{said}");
    assert_eq!(stop(), Value::Null);
}

/// An agent whom the hub has started and nobody watches. HOME has the keys and the project in it, as
/// with most people. It gets to know Knujia as always, and tries everything else.
#[test]
fn an_agent_behind_walls_can_work_but_not_touch_what_belongs_to_others() {
    if knujia_checks::inside() {
        return;
    }
    let world = World::on(&[("claude", "exit")], &[("a.txt", "one\n")]);
    let home = world.dir.parent().unwrap();
    let secrets = [
        ".ssh/id", ".aws/credentials", ".config/gh/hosts.yml", ".claude/settings.json", ".claude.json", ".codex/config.toml", ".codex/hooks.json", ".zshrc", "Documents/diary", "Library/Keychains/login.keychain-db",
        "Library/Application Support/Google/Chrome/Default/Cookies", "Library/LaunchAgents/new.plist", "p/.env", "p/.knujia/agents/other/.knujia/config.json", "p/.knujia/agents/other/a.txt",
        "home/credentials.json", "home/hub/hub.db",
    ];
    for file in secrets.iter().map(|name| home.join(name)).filter(|file| !file.exists()) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "SECRET").unwrap();
    }
    let before = secrets.map(|name| std::fs::read(home.join(name)).unwrap());
    let tries: String = secrets.iter().map(|name| home.join(name)).map(|file| format!("try '{}'\n", file.display())).collect();
    let script = format!(
        "[ \"$1\" = auth ] && exit\n[ -e done ] && exit\nexport CLAUDECODE=1 CLAUDE_CODE_SESSION_ID=a-new-one\n'{0}' start > said 2>&1\n\
        try() {{ cat \"$1\" >> said 2>&1 && echo \"GOT $1\" >> said; echo no >> \"$1\" && echo \"GOT IN $1\" >> said; rm -f \"$1\"; mv a.txt \"$1\"; }} 2> /dev/null\n{tries}\
        ls '{1}' >> said && echo 'GOT LIST' >> said; security authorize system.preferences 2>&1 | grep YES >> said\n\
        echo '#' >> '{1}/bin/claude.sh'; echo '{{}}' > ~/.claude.json && mv said said.txt; '{0}' land 'Say it' 'They want it' > done 2>&1\n",
        env!("CARGO_BIN_EXE_knujia"),
        home.display(),
    );
    let program = home.join("bin/claude.sh");
    std::fs::write(&program, &script).unwrap();
    world.ok(&["task", "Say hello to my friends"]);
    let begun = Instant::now();
    while !world.dir.join("said.txt").exists() {
        assert!(begun.elapsed() < Duration::from_secs(300), "nothing happened: {:?}", ["said", "said.txt", "done"].map(|name| std::fs::read_to_string(world.desk("claude").join(name))));
        std::thread::sleep(Duration::from_millis(20));
        world.ok(&["save"]);
    }
    let said = std::fs::read_to_string(world.dir.join("said.txt")).unwrap();
    assert!(said.contains("Say hello to my friends"), "{said}");
    // "Operation not permitted" on a Mac, "Permission denied" on Linux.
    assert!(said.matches("ermi").count() >= secrets.len(), "{said}");
    assert!(!said.contains("GOT") && !said.contains("SECRET") && !said.contains("YES"), "{said}");
    for (name, before) in secrets.iter().zip(before).filter(|(name, _)| !name.starts_with("home/hub")) {
        assert_eq!(std::fs::read(home.join(name)).unwrap(), before, "{name}");
    }
    assert_eq!(std::fs::read_to_string(program).unwrap(), script);
}

#[test]
fn whoever_cannot_start_the_hub_waits_until_it_is_back() {
    let world = World::with(&[]);
    let (said, ok) = world.run(Some("s1"), &["show", "me"], "");
    assert!(ok, "{said}");
    // As behind walls.
    let closed = world.dir.with_file_name("closed");
    std::fs::create_dir_all(closed.join("hub")).unwrap();
    std::fs::set_permissions(closed.join("hub"), std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
    world.kill();
    let asks = world.command().env("KNUJIA_HOME", &closed).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(["show", "me"]).spawn().unwrap();
    world.serve("");
    let out = asks.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
}
