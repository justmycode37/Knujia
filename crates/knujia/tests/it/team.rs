//! Agents at work with nothing but the program, and a real hub.

use crate::world::World;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn begin(world: &World, session: &str, title: &str) {
    let (said, ok) = world.tool(session, "start", json!({ "title": title }));
    assert!(ok, "{said}");
}

/// Why a hook doesn't let an agent do something.
fn reason(said: &Value) -> &str {
    assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny", "{said}");
    said["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap()
}

#[test]
fn an_agent_works_from_the_first_word_to_trunk() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (said, ok) = world.tool("s1", "start", json!({ "title": "Say two" }));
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
    // Before the agent has joined.
    assert!(reason(&edit("s1", &theirs)).contains("Call Knujia's tool start first"));
    begin(&world, "s1", "One");
    begin(&world, "s2", "Two");
    let (own, other) = (world.desk("claude"), world.desk("claude-2"));
    assert!(reason(&edit("s1", &theirs)).ends_with(&format!("Yours has the same file: {}", own.join("a.txt").display())));
    assert!(reason(&edit("s1", &other.join("a.txt"))).starts_with("This is the directory of claude-2."));
    assert_eq!(edit("s1", &own.join("a.txt")), Value::Null);
    assert_eq!(edit("s1", std::path::Path::new("/tmp/elsewhere.txt")), Value::Null);
    let shell = |line: &str| world.hook("s1", "PreToolUse", "Bash", json!({ "command": line }));
    assert!(reason(&shell("git add . && git commit -m x")).contains("land puts your work on trunk"));
    assert!(reason(&shell(&format!("echo x > {}", theirs.display()))).contains("the person's folder"));
    assert_eq!(shell("git log | head"), Value::Null);
}

#[test]
fn a_hook_says_who_calls_our_tools() {
    let world = World::with(&[]);
    let said = world.hook("s1", "PreToolUse", "mcp__knujia__start", json!({ "title": "x" }));
    assert_eq!(said["hookSpecificOutput"]["updatedInput"], json!({ "title": "x", "_session": "s1", "_model": "claude-opus-5-6" }));
    let (said, ok) = world.tool("another", "start", said["hookSpecificOutput"]["updatedInput"].clone());
    assert!(ok && said.contains("agents/opus"), "{said}");
}

#[test]
fn without_a_hub_hooks_are_silent_and_the_next_command_starts_one() {
    let mut world = World::with(&[("a.txt", "one\n")]);
    begin(&world, "s1", "One");
    let file = world.desk("claude").join("a.txt");
    world.kill();
    std::fs::write(&file, "two\n").unwrap();
    let begun = Instant::now();
    assert_eq!(world.hook("s1", "PostToolUse", "Edit", json!({ "file_path": file })), Value::Null);
    assert!(begun.elapsed() < Duration::from_secs(10));
    let (said, ok) = world.tool("s1", "land", json!({ "summary": "Two", "why": "It was missing." }));
    assert!(ok, "{said}");
    world.ok(&["save"]);
    assert_eq!(std::fs::read_to_string(world.dir.join("a.txt")).unwrap(), "two\n");
}

#[test]
fn whoever_waits_gets_a_new_task_at_once() {
    let world = World::with(&[]);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let (said, ok) = world.tool("s1", "start", json!({ "wait_s": 30 }));
            (said, ok, Instant::now())
        });
        // Long enough to be waiting in most runs. It must work either way.
        std::thread::sleep(Duration::from_millis(200));
        world.ok(&["task", "Paint it blue"]);
        let asked = Instant::now();
        let (said, ok, at) = waiting.join().unwrap();
        assert!(ok && said.contains("Paint it blue"), "{said}");
        assert!(at.saturating_duration_since(asked) < Duration::from_secs(5));
    });
}

#[test]
fn a_token_opens_only_its_own_door() {
    let world = World::with(&[]);
    begin(&world, "s1", "One");
    let token = |file: std::path::PathBuf| serde_json::from_slice::<Value>(&std::fs::read(file).unwrap()).unwrap()["token"].as_str().unwrap().to_string();
    let agent = token(world.desk("claude").join(".knujia/config.json"));
    let person = world.ok(&["login"]).split_whitespace().last().unwrap().to_string();
    let status = |token: &str, path: &str, body: &str| world.post(token, path, body).0;
    assert_eq!(status("", "p/p/show", ""), 401);
    assert_eq!(status(&agent, "projects", "{\"create\":\"q\"}"), 403);
    assert_eq!(status(&agent, "join", "{\"project\":\"p\"}"), 403);
    assert_eq!(status(&person, "projects", "{\"create\":\"q\"}"), 200);
    assert_eq!(status(&agent, "p/q/tasks", ""), 403);
    assert_eq!(status(&person, "p/none/show", ""), 404);
    assert_eq!(world.post(&agent, "p/p/commit", "{}").1["code"], "unknown_command");
    assert_eq!(world.post(&agent, "p/p/policy", "{}").1["code"], "only_people");
    for body in ["{", "[]", "\0\0\0\u{1}", "{\"args\":7}", "{\"desk\":{}}"] {
        assert_eq!(status(&agent, "p/p/save", body), 400, "{body}");
    }
}

#[test]
fn a_home_has_only_one_hub() {
    let world = World::with(&[]);
    let (said, ok) = world.run(None, &["serve", "--port", "0"], "");
    assert!(!ok && said.contains("already_running"), "{said}");
}

#[test]
fn another_directory_of_the_same_project_gets_its_files() {
    let world = World::with(&[("src/a.txt", "one\n")]);
    let (said, ok) = world.run_in("empty", &["init", "p", "--hub", &world.address]);
    assert!(ok, "{said}");
    assert_eq!(std::fs::read_to_string(world.dir.with_file_name("empty").join("src/a.txt")).unwrap(), "one\n");
    let (said, ok) = world.run_in("other", &["init", "p", "--hub", &world.address]);
    assert!(!ok && said.contains("exists"), "{said}");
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
        assert!(begun.elapsed() < Duration::from_secs(40), "nothing happened: {}", world.ok(&["show"]));
        std::thread::sleep(Duration::from_millis(20));
        world.ok(&["save"]);
    }
}

#[test]
fn a_call_that_waits_holds_up_nobody_on_the_same_connection() {
    let world = World::with(&[]);
    let call = |id: u32, name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let given_up = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } });
    // The first one is given up while it waits. The third has something for both.
    let messages = [call(1, "start", json!({ "wait_s": 60, "_session": "a" })), given_up, call(2, "start", json!({ "wait_s": 60, "_session": "b" })), call(3, "task", json!({ "tasks": [{ "title": "Paint it blue" }, { "title": "Paint it red" }], "_session": "c" }))];
    let begun = Instant::now();
    let (said, _) = world.run(None, &["mcp"], &messages.map(|m| format!("{m}\n")).concat());
    let answers: Vec<Value> = said.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert!(answers.iter().all(|a| a["id"] != 1), "{said}");
    assert!(answers.iter().any(|a| a["id"] == 2 && a["result"]["content"][0]["text"].as_str().unwrap().contains("Paint it")), "{said}");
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
    assert_eq!(after("s1", "Read", json!({ "file_path": own })), Value::Null);
    // The other one is at the same function, and it is saved.
    let text = std::fs::read_to_string(&other).unwrap();
    std::fs::write(&other, text.replace("a + b", "int(a) + int(b)")).unwrap();
    after("s2", "Edit", json!({ "file_path": other }));
    let warned = world.hook("s1", "PreToolUse", "Edit", json!({ "file_path": own, "old_string": "    return a + b", "new_string": "    return b + a" }));
    assert!(told(&warned).contains("claude-2") && told(&warned).contains("add"), "{warned}");
    let (said, ok) = world.tool("s2", "land", json!({ "summary": "Add numbers in text too", "why": "Somebody types them." }));
    assert!(ok, "{said}");
    let news = after("s1", "Bash", json!({ "command": "ls" }));
    assert!(told(&news).contains("add") && !told(&news).contains("sub"), "{news}");
    assert_eq!(after("s1", "Bash", json!({ "command": "ls" })), Value::Null);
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
