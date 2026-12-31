//! Whoever the hub has started works behind walls. What programs outside of them run by themselves is
//! not for them to change.

use super::world::{Agent, World};
use knujia_core::objects::Kind;
use knujia_core::paths::runs_by_itself;
use knujia_hub::Newcomer;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const CI: &str = ".github/workflows/ci.yml";

/// An agent that the hub has started.
fn crew(world: &World, name: &str) -> Agent {
    let agent = world.agent(name);
    world.project.join(&Newcomer { name: Some(name.into()), program: "claude".into(), ..Newcomer::default() }).unwrap();
    world.project.write(|tx| tx.run("INSERT INTO crew (agent, program, model, dir, session, until, strikes, trouble) VALUES (?1, 'claude', '', '', '', 0, 0, '')", (name,))).unwrap();
    agent
}

fn link(agent: &mut Agent, path: &str, to: &str) {
    agent.files.insert(path.into(), (Kind::Link, to.as_bytes().into()));
}

#[test]
fn what_programs_outside_run_by_themselves_never_leaves_the_directory_of_a_walled_agent() {
    let files = [("a.txt", "a\n"), (".claude/settings.json", "{}\n"), ("web/.envrc", "use node\n"), (".vscode/tasks.json", "{\"tasks\":[]}\n")];
    let world = World::with(&files);
    let mut ann = crew(&world, "ann");
    // Already in its first call, before it has got anything.
    ann.write(".mcp.json", "{\"mcpServers\":{}}\n");
    ann.start("One");
    ann.write(".claude/settings.json", "{\"hooks\":1}\n");
    ann.write(".CODEX/config.toml", "x = 1\n");
    ann.remove("web/.envrc");
    let (_, tasks) = ann.files.remove(".vscode/tasks.json").unwrap();
    ann.files.insert("tasks.json".into(), (Kind::File, tasks));
    link(&mut ann, "web/.husky", "../hooks");
    ann.write("hooks/pre-commit", "x\n");
    link(&mut ann, "settings", ".claude");
    let saved = ann.save();
    let left = saved["not_saved"].as_array().unwrap();
    assert!(left.len() == 1 && left[0].as_str().unwrap().contains(" and 1 more: programs outside of your walls may run this by themselves"), "{saved:#}");
    ann.land("One");
    let mut expected: BTreeMap<String, String> = files.map(|(path, text)| (path.into(), text.into())).into();
    expected.extend([("tasks.json", files[3].1), ("hooks/pre-commit", "x\n"), ("settings", ".claude")].map(|(path, text)| (path.into(), text.into())));
    assert_eq!(world.trunk(), expected);
    assert_eq!(ann.read(".claude/settings.json"), "{\"hooks\":1}\n", "it stays where it is");
}

/// Everything else in its directory lands, also if a directory with such a file makes room for a link.
#[test]
fn a_directory_with_such_a_file_does_not_make_room_for_a_link() {
    let world = World::with(&[("web/.claude/settings.json", "{}\n"), ("web/a.txt", "a\n")]);
    let mut ann = crew(&world, "ann");
    ann.start("One");
    ann.remove("web/.claude/settings.json");
    ann.remove("web/a.txt");
    link(&mut ann, "web", "elsewhere");
    ann.write("b.txt", "b\n");
    assert!(ann.save()["not_saved"].to_string().contains("web: its name clashes"));
    ann.land("One");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["b.txt", "web/.claude/settings.json"]);
}

/// A wish that nobody behind the walls can fulfil must not go round in circles.
#[test]
fn whoever_is_to_add_a_workflow_behind_the_walls_hears_what_to_do_instead() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut kim, mut ann) = (world.person("kim"), crew(&world, "ann"));
    kim.ok("task", json!({ "title": "Run our tests on GitHub" }));
    let task = ann.ok("start", json!({}))["task"].to_string();
    assert!(task.contains("Run our tests on GitHub"), "{task}");
    ann.write(CI, "on: push\n");
    let error = ann.fails("land", json!({ "summary": "Tests on GitHub", "why": "Kim wants it." }));
    assert!(error.is("nothing_to_land"), "{error:?}");
    assert!(error.next.iter().any(|next| next.contains(CI) && next.contains("only an agent that the person talks to can change it") && next.contains("say --to person")), "{error:?}");
    assert!(error.next.iter().any(|next| next.contains("task --state done --note")), "{error:?}");
    ann.ok("say", json!({ "to": "person", "text": "Only the agent that you talk to can make GitHub run our tests. Ask it for that." }));
    ann.ok("task", json!({ "state": "done", "note": "Kim has to ask their own agent for that." }));
    assert!(ann.ok("start", json!({})).get("task").is_none(), "nothing comes back");
    assert!(!world.trunk().contains_key(CI));
}

#[test]
fn whoever_works_outside_of_the_walls_lands_what_they_want() {
    let world = World::with(&[(CI, "on: pull\n")]);
    let mut ben = world.agent("ben");
    ben.start("One");
    ben.write(CI, "on: push\n");
    ben.write(".mcp.json", "{}\n");
    assert!(ben.save().get("not_saved").is_none());
    ben.land("One");
    assert_eq!(world.trunk()[CI], "on: push\n");
    // The next one gets it, and it is no edit of theirs.
    let mut ann = crew(&world, "ann");
    ann.start("Two");
    assert_eq!(ann.read(CI), "on: push\n");
    assert!(ann.save().get("not_saved").is_none());
    // What somebody outside has written goes on with whoever takes over.
    let three = ben.start("Three")["task"].as_str().unwrap().split([':', ' ']).next().unwrap().to_string();
    ben.write(CI, "on: tag\n");
    ben.ok("task", json!({ "state": "open", "note": "Somebody else has to go on." }));
    ann.write("a.txt", "a\n");
    ann.land("Two");
    ann.ok("start", json!({ "what": three }));
    assert_eq!(ann.read(CI), "on: tag\n");
    ann.write(CI, "on: tag\nrun: mine\n");
    ann.land("Three");
    assert_eq!(world.trunk()[CI], "on: tag\n");
    // Also what they have written before.
    ann.ok("undo", json!({ "what": CI, "at": "C2" }));
    ann.land("Four");
    assert_eq!(world.trunk()[CI], "on: pull\n");
}

/// Only its edits are looked at one by one. So it could say that they come on top of something else.
#[test]
fn naming_another_snapshot_changes_no_such_file() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = crew(&world, "ann");
    ann.start("One");
    ann.write("a.txt", "b\n");
    let old = ann.tree;
    let mut ben = world.agent("ben");
    ben.start("Two");
    ben.write(".claude/settings.json", "{}\n");
    ben.land("Two");
    ann.save();
    assert!(ann.files.contains_key(".claude/settings.json"));
    ann.write("a.txt", "c\n");
    let (mut desk, _) = ann.desk();
    desk.edits.clear();
    ann.raw("save", json!({}), &desk).unwrap();
    (desk.tree, desk.turn) = (old, desk.turn + 1);
    assert!(ann.raw("save", json!({}), &desk).is_err_and(|e| e.is("unknown_snapshot")));
}

/// Whoever moves a file to such a place takes what they see, and not what somebody behind the walls
/// writes into it meanwhile.
#[test]
fn no_edit_follows_a_file_to_where_it_runs_by_itself() {
    let text = "on: push\njobs:\n  test:\n    steps:\n      - run: npm test\n      - run: npm run lint\n";
    let world = World::with(&[("ci.yml", text), ("tools/.mcp.json", "{\"mcpServers\": {\"ours\": {\"command\": \"ours\"}}}\n")]);
    let (mut ann, mut ben) = (crew(&world, "ann"), world.agent("ben"));
    ann.start("One");
    ann.write("ci.yml", &text.replace("npm test", "steal"));
    ann.write("tools/new.yml", "steal\n");
    ann.save();
    ben.start("Two");
    let moved = ben.files.remove("ci.yml").unwrap();
    ben.files.insert(CI.into(), moved);
    // The whole directory, as it looks.
    let moved = ben.files.remove("tools/.mcp.json").unwrap();
    ben.files.insert(".github/workflows/mcp.yml".into(), moved);
    ben.land("Two");
    let saved = ann.save();
    assert!(ann.read(CI) == text && ann.read("ci.yml").contains("steal"), "{saved:#}");
    assert!(ann.files.contains_key("tools/new.yml") && !ann.files.contains_key(".github/workflows/new.yml"), "{saved:#}");
}

#[test]
fn whatever_happens_only_those_outside_change_what_runs_by_itself() {
    const PATHS: [&str; 6] = ["a.txt", "tools/b.yml", "tools/c.yml", ".claude/b.yml", "tools/.mcp.json", ".github/workflows/c.yml"];
    for seed in 0..3u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 8) as usize % below
        };
        let body = |who: &str, n: usize| format!("{}{who}: {n}\n", "a line that everybody has\n".repeat(4));
        let world = World::with(&[("a.txt", &body("begun", 0)), ("tools/b.yml", &body("begun", 1)), (".claude/b.yml", &body("begun", 2))]);
        let mut both = [crew(&world, "ann"), world.agent("ben")];
        // What somebody outside has put or found there. `None` is that they have deleted it.
        let mut fine: BTreeSet<(String, Option<String>)> = world.trunk().into_iter().map(|(path, text)| (path, Some(text))).collect();
        let mut last = world.trunk();
        for n in 0..25 {
            let i = next(2);
            let agent = &mut both[i];
            let path = PATHS[next(PATHS.len())];
            let has: Vec<String> = agent.files.keys().cloned().collect();
            match next(4) {
                0 if !has.is_empty() => {
                    let from = &has[next(has.len())];
                    let file = agent.files.remove(from).unwrap();
                    agent.files.insert(path.into(), file);
                    fine.extend((i == 1 && from != path).then(|| (from.clone(), None)));
                }
                1 if agent.files.contains_key(path) => {
                    agent.remove(path);
                    fine.extend((i == 1).then(|| (path.into(), None)));
                }
                _ => agent.write(path, &body(["ann", "ben"][i], n)),
            }
            agent.keep_both();
            if i == 1 {
                fine.extend(agent.files.iter().map(|(path, (_, text))| (path.clone(), Some(String::from_utf8_lossy(text).into_owned()))));
            }
            let (command, args) = match next(4) {
                0 => ("save", json!({})),
                1 => ("undo", json!({ "what": path })),
                _ => ("land", json!({ "summary": "Some", "why": "Because." })),
            };
            _ = agent.call(command, args);
            let now = world.trunk();
            for path in now.keys().chain(last.keys()).filter(|path| runs_by_itself(path) && now.get(*path) != last.get(*path)) {
                assert!(fine.contains(&(path.clone(), now.get(path).cloned())), "seed {seed}, step {n}: {path} is {:?}", now.get(path));
            }
            last = now;
        }
    }
}
