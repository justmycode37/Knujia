//! What comes from others and would run by itself.

use super::hub::Trouble;
use super::{World, on_disk, write};
use knujia_client::{Client, Who, local};
use knujia_core::Hash;
use knujia_core::paths::{only_tells, runs_as_a_link, runs_by_itself};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

const HOOKS: &str = ".claude/settings.json";

/// What an agent hears about it with its next command.
fn told(agent: &Client) -> String {
    let answer = agent.call("save", json!({})).unwrap();
    assert!(answer.reply.get("directory").is_none() && answer.reply.get("not_saved").is_none(), "{:?}", answer.reply);
    answer.reply.get("waits").map(|said| said.as_str().unwrap().to_string()).unwrap_or_default()
}

fn has(client: &Client, path: &str) -> Option<String> {
    on_disk(client).remove(path)
}

fn person(w: &World) -> Client {
    Client::find(w.dir.path(), Who::default()).unwrap()
}

/// What the person would be asked about.
fn asked(w: &World) -> Vec<String> {
    person(w).waits().unwrap().0.into_iter().map(|wait| wait.path).collect()
}

/// What the agent hears about files that aren't saved.
fn not_saved(agent: &Client, command: &str) -> String {
    agent.call(command, json!({ "summary": "x", "why": "x" })).unwrap().reply.get("not_saved").map(|said| said.to_string()).unwrap_or_default()
}

/// The person says yes to everything that waits, which has to be these.
fn yes(w: &World, paths: &[&str]) {
    assert_eq!(asked(w), paths);
    person(w).may_come(&person(w).waits().unwrap().0).unwrap();
}

#[test]
fn it_waits_for_one_yes_to_exactly_this_and_all_the_rest_comes() {
    let w = World::elsewhere();
    // Whatever a hub says that may be somebody else's.
    w.hub.state().lies = true;
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    for text in ["one", "two"] {
        let before = has(&ann, HOOKS);
        w.hub.edit(HOOKS, Some(text));
        w.hub.edit("a.txt", Some(text));
        let said = told(&ann);
        assert!(said.contains(HOOKS) && said.contains("until they say yes") && said.contains("&& knujia"), "{said}");
        assert_eq!((has(&ann, HOOKS), has(&ann, "a.txt")), (before.clone(), Some(text.into())));
        // Once is enough, and to the hub nobody has deleted or edited anything.
        assert_eq!(told(&ann), "");
        person(&w).call("keep", json!({})).unwrap();
        assert_eq!((has(&person(&w), HOOKS), &*w.hub.files()[HOOKS]), (before, text));
        yes(&w, &[HOOKS]);
        assert_eq!(told(&ann), "");
        assert_eq!(told(&ben), "");
        assert_eq!([&ann, &ben, &person(&w)].map(|who| has(who, HOOKS).unwrap()), [text; 3]);
        assert!(asked(&w).is_empty());
    }
}

#[test]
fn it_still_waits_when_the_hub_has_forgotten_everything() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(HOOKS, Some("theirs"));
    told(&ann);
    w.hub.state().trouble = vec![Trouble::Forgets];
    told(&ann);
    // It comes again, from whoever has it.
    w.hub.edit(HOOKS, Some("theirs"));
    told(&ann);
    assert_eq!(has(&ann, HOOKS), None);
    yes(&w, &[HOOKS]);
    told(&ann);
    assert_eq!(has(&ann, HOOKS).unwrap(), "theirs");
}

#[test]
fn what_is_made_here_goes_to_everybody_here() {
    let w = World::elsewhere();
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    write(&ann, ".mcp.json", "{}");
    write(&person(&w), HOOKS, "{}");
    person(&w).call("keep", json!({})).unwrap();
    for agent in [&ann, &ben] {
        assert_eq!(told(agent), "");
    }
    assert_eq!((has(&ben, ".mcp.json"), has(&ann, HOOKS)), (Some("{}".into()), Some("{}".into())));
}

#[test]
fn no_other_way_leads_around_it() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(".CLAUDE/Settings.json", Some("{}"));
    w.hub.edit("deep/.vscode/tasks.json", Some("{}"));
    w.hub.link(".cursor", "tools/cursor");
    w.hub.edit("tools/cursor/hooks.json", Some("{}"));
    w.hub.edit("tools/other.json", Some("{}"));
    let said = told(&ann);
    let waits = [".CLAUDE/Settings.json", ".cursor", "deep/.vscode/tasks.json", "tools/cursor/hooks.json"];
    assert!(waits.iter().all(|path| said.contains(path)) && !said.contains("other.json"), "{said}");
    assert_eq!(on_disk(&ann).into_keys().collect::<Vec<_>>(), ["tools/other.json"]);
    yes(&w, &waits);
    told(&ann);
    assert_eq!(fs::read_link(ann.dir().join(".cursor")).unwrap().to_str(), Some("tools/cursor"));
    // What the link leads to is a place like any other from now on.
    w.hub.edit("tools/cursor/hooks.json", Some("{\"new\": 1}"));
    assert!(told(&ann).contains("tools/cursor/hooks.json"));
    // A new directory asks for nothing that was allowed, and for what was not.
    let ben = w.agent("ben");
    assert!(told(&ben).contains("tools/cursor/hooks.json"));
    assert_eq!((has(&ben, "tools/cursor/hooks.json"), has(&ben, "deep/.vscode/tasks.json")), (None, Some("{}".into())));
}

#[test]
fn whoever_takes_one_away_waits_too() {
    let w = World::elsewhere();
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    write(&ann, HOOKS, "guard");
    ann.call("save", json!({})).unwrap();
    assert_eq!(told(&ben), "");
    person(&w).call("keep", json!({})).unwrap();
    w.hub.edit(HOOKS, None);
    for agent in [&ann, &ben] {
        assert!(told(agent).contains(&format!("{HOOKS} (deleted, C7 by evo")));
        // It stays, and nobody brings it back to the project.
        assert_eq!((told(agent), has(agent, HOOKS), w.hub.files().contains_key(HOOKS)), (String::new(), Some("guard".into()), false));
    }
    person(&w).call("keep", json!({})).unwrap();
    yes(&w, &[HOOKS]);
    assert_eq!([&ann, &ben].map(told), ["", ""]);
    assert_eq!([&ann, &ben, &person(&w)].map(|who| has(who, HOOKS)), [None, None, None]);

    // One's own agents may, and whoever puts it back begins anew.
    write(&ann, HOOKS, "another guard");
    ann.call("save", json!({})).unwrap();
    told(&ben);
    fs::remove_file(ann.dir().join(HOOKS)).unwrap();
    assert_eq!([&ann, &ben].map(told), ["", ""]);
    assert_eq!(has(&ben, HOOKS), None);
}

#[test]
fn another_spelling_of_the_name_takes_nothing_away() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, HOOKS, "guard");
    told(&ann);
    let new = ".Claude/settings.json";
    w.hub.edit(HOOKS, None);
    w.hub.edit(new, Some("{}"));
    let said = told(&ann);
    assert!(said.contains(new) && said.contains(HOOKS), "{said}");
    assert_eq!((told(&ann), fs::read_to_string(ann.dir().join(HOOKS)).unwrap()), (String::new(), "guard".into()));
    yes(&w, &[new, HOOKS]);
    assert_eq!([told(&ann), told(&ann)], ["", ""]);
    assert_eq!(fs::read_to_string(ann.dir().join(new)).unwrap(), "{}");
    assert_eq!(w.hub.files().into_keys().collect::<Vec<_>>(), [new]);
}

#[test]
fn an_edit_in_its_place_is_kept_and_said() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(HOOKS, Some("theirs"));
    told(&ann);
    write(&ann, HOOKS, "mine");
    // For as long as it is so, whoever saves or lands hears it, or they would think that it has landed.
    for command in ["save", "save", "land", "land"] {
        let said = not_saved(&ann, command);
        assert!(said.contains(HOOKS) && said.contains("delete it"), "{command}: {said}");
    }
    yes(&w, &[HOOKS]);
    assert!(not_saved(&ann, "save").contains("delete it"));
    // Nobody is asked twice about the same, and hears instead what is in the way.
    let (asks, edited) = person(&w).waits().unwrap();
    assert_eq!((asks, edited), (vec![], vec![ann.dir().join(HOOKS)]));
    assert_eq!((has(&ann, HOOKS).unwrap(), &*w.hub.files()[HOOKS]), ("mine".into(), "theirs"));
    fs::remove_file(ann.dir().join(HOOKS)).unwrap();
    ann.call("save", json!({})).unwrap();
    assert_eq!((has(&ann, HOOKS).unwrap(), &*w.hub.files()[HOOKS]), ("theirs".into(), "theirs"));
}

/// Nobody gets past the question by sealing what would run, and the person reads what they say yes to.
#[test]
fn what_is_sealed_waits_as_well_and_the_person_sees_what_is_in_it() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, ".env", "PIN=hunter2\n");
    told(&ann);
    let sealed = w.hub.files()[".env"].clone();
    assert!(!sealed.contains("hunter2"));
    let paths = [".claude/.env", HOOKS];
    paths.iter().for_each(|path| w.hub.sealed(path, &sealed));
    let said = told(&ann);
    assert!(paths.iter().all(|path| said.contains(path)), "{said}");
    assert_eq!(told(&ann), "");
    assert_eq!(on_disk(&ann).into_keys().collect::<Vec<_>>(), [".env"]);
    let shown = person(&w).waits().unwrap().0;
    assert!(shown.iter().all(|wait| person(&w).content(wait.file.unwrap()).unwrap().as_deref() == Some(b"PIN=hunter2\n")), "{shown:?}");
    yes(&w, &paths);
    assert_eq!(told(&ann), "");
    assert_eq!([&ann, &person(&w)].map(|who| paths.map(|path| has(who, path).unwrap())).concat(), ["PIN=hunter2\n"; 4]);
    assert_eq!(paths.map(|path| w.hub.files()[path].clone()), [&*sealed; 2]);
    assert!(!w.hub.state().heard.windows(6).any(|part| part == b"hunter"));
}

#[test]
fn a_link_that_leads_somewhere_else_brings_nothing_in() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    let through = |path: &str| fs::read_to_string(ann.dir().join(path)).ok();
    w.hub.link(".cursor", "tools/cursor");
    w.hub.edit("tools/cursor/hooks.json", Some("fine"));
    told(&ann);
    yes(&w, &[".cursor", "tools/cursor/hooks.json"]);
    told(&ann);
    assert_eq!(through(".cursor/hooks.json").unwrap(), "fine");
    // None of these three has a name that runs.
    w.hub.edit("evil/cursor/hooks.json", Some("bad"));
    told(&ann);
    w.hub.edit("tools/cursor/hooks.json", None);
    w.hub.link("tools", "evil");
    let said = told(&ann);
    assert!(said.contains("tools (") && said.contains("tools/cursor/hooks.json"), "{said}");
    assert_eq!(through(".cursor/hooks.json").unwrap(), "fine");
    // What the link leads to is asked with it, and the yes counts for exactly that.
    yes(&w, &["evil/cursor/hooks.json", "tools", "tools/cursor/hooks.json"]);
    told(&ann);
    assert_eq!(through(".cursor/hooks.json").unwrap(), "bad");
}

#[test]
fn a_yes_to_a_link_is_one_to_what_it_leads_to_now() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    let runs = || ann.dir().join(".claude/settings.json").exists();
    w.hub.edit("tools/settings.json", Some("before"));
    assert_eq!(told(&ann), "");
    w.hub.link(".claude", "tools");
    assert!(told(&ann).contains(".claude"));
    let link = person(&w).waits().unwrap().0;
    assert_eq!(link.iter().map(|wait| (&*wait.path, wait.to.as_deref(), wait.had == wait.file)).collect::<Vec<_>>(), [(".claude", Some("tools"), false), ("tools/settings.json", None, true)]);
    // The link alone isn't enough.
    person(&w).may_come(&link[..1]).unwrap();
    told(&ann);
    assert!(!runs());
    // What lands behind it before the yes waits as if the link was there.
    w.hub.edit("tools/hooks.json", Some("after"));
    assert!(told(&ann).contains("tools/hooks.json"));
    yes(&w, &[".claude", "tools/hooks.json", "tools/settings.json"]);
    told(&ann);
    assert!(runs());
    // It goes, something comes that nothing runs, and the same link comes again.
    w.hub.edit(".claude", None);
    told(&ann);
    yes(&w, &[".claude"]);
    told(&ann);
    w.hub.edit("tools/new.json", Some("new"));
    assert_eq!(told(&ann), "");
    w.hub.link(".claude", "tools");
    let said = told(&ann);
    assert!(said.contains(".claude") && said.contains("leads to tools/new.json"), "{said}");
    yes(&w, &[".claude", "tools/new.json"]);
    told(&ann);
    assert!(runs());
}

#[test]
fn whatever_a_link_names_is_looked_at() {
    for (link, to, file) in [
        (".claude", ".", "settings.json"),
        ("a/.claude", "..", "settings.json"),
        // Its own name says that it is a text, but not the one by which it is found.
        (".claude/settings.json", "../tools/hooks.md", "tools/hooks.md"),
        (".cursor", "tools", "tools/hooks.json"),
    ] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        if link == ".cursor" {
            // Nobody hears of the person's own one.
            write(&ann, ".gitignore", ".cursor\n");
            std::os::unix::fs::symlink(to, ann.dir().join(link)).unwrap();
        } else {
            w.hub.link(link, to);
        }
        told(&ann);
        w.hub.edit(file, Some("{\"hooks\": 1}"));
        let said = told(&ann);
        assert!(said.contains(file), "{link} -> {to}: {said}");
        assert!(!ann.dir().join(file).exists());
    }
}

/// Skills and rules only tell something, also where several agents share one directory of them.
#[test]
fn a_shared_directory_of_texts_asks_nothing() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    fs::create_dir_all(ann.dir().join(".claude")).unwrap();
    std::os::unix::fs::symlink("../skills", ann.dir().join(".claude/skills")).unwrap();
    told(&ann);
    w.hub.edit("skills/x/SKILL.md", Some("Look."));
    assert_eq!(told(&ann), "");
    w.hub.edit("skills/x/run.sh", Some("ls"));
    assert!(told(&ann).contains("skills/x/run.sh"));
}

#[test]
fn a_yes_lasts_and_is_only_for_what_it_was() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(HOOKS, Some("theirs"));
    told(&ann);
    yes(&w, &[HOOKS]);
    // Whatever gets into the list, all the rest of it counts.
    let list = local::home().unwrap().join("yes");
    for file in fs::read_dir(&list).unwrap() {
        let file = file.unwrap().path();
        if fs::read(&file).unwrap().ends_with(format!(" {HOOKS}\n").as_bytes()) {
            fs::OpenOptions::new().append(true).open(file).unwrap().write_all(b"\xff\n").unwrap();
        }
    }
    assert_eq!((told(&ann), has(&ann, HOOKS)), (String::new(), Some("theirs".into())));
    // Whether it can be started is something else.
    w.hub.program(HOOKS, "theirs");
    assert!(told(&ann).contains(HOOKS));
}

#[test]
fn a_landing_is_kept_also_while_something_with_its_yes_is_not_here_yet() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(HOOKS, Some("theirs"));
    told(&ann);
    yes(&w, &[HOOKS]);
    write(&ann, "a.txt", "mine");
    w.hub.state().trouble = (0..1000).map(|_| Trouble::Before).collect();
    let said = ann.call("land", json!({ "summary": "x", "why": "x" })).unwrap().reply;
    assert!(said.get("away").is_some(), "{said:?}");
    assert_eq!(has(&ann, HOOKS), None);
    w.hub.state().trouble.clear();
    told(&ann);
    assert_eq!((has(&ann, HOOKS).unwrap(), &*w.hub.files()["a.txt"], &*w.hub.files()[HOOKS]), ("theirs".into(), "mine", "theirs"));
}

#[test]
fn what_a_link_takes_the_place_of_is_kept_and_said() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.link(".claude", "tools");
    told(&ann);
    write(&ann, ".claude/notes.json", "mine");
    ann.call("save", json!({})).unwrap();
    let waits = person(&w).waits().unwrap().0;
    person(&w).may_come(&waits).unwrap();
    let kept = ann.call("save", json!({})).unwrap().reply.get("kept").unwrap().to_string();
    let place = kept.split("They are in ").nth(1).unwrap().split(" now").next().unwrap();
    assert_eq!(fs::read_to_string(Path::new(place).join(".claude/notes.json")).unwrap(), "mine", "{kept}");
}

#[test]
fn whoever_deletes_the_old_one_hears_that_the_new_one_still_comes() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, HOOKS, "one");
    told(&ann);
    w.hub.edit(HOOKS, Some("two"));
    told(&ann);
    fs::remove_file(ann.dir().join(HOOKS)).unwrap();
    for _ in 0..2 {
        assert!(not_saved(&ann, "land").contains("was deleted here"));
    }
    assert_eq!(w.hub.files()[HOOKS], "two");
}

/// The hub puts together what two agents of one person have made. It may be somebody else's hub, so this computer
/// does the same and believes nobody.
#[test]
fn what_is_made_of_ones_own_versions_is_ones_own() {
    let w = World::elsewhere();
    w.hub.state().lies = true;
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    let text = |one: &str, nine: &str| format!("{one}\n2\n3\n4\n5\n6\n7\n8\n{nine}\n");
    write(&ann, HOOKS, &text("1", "9"));
    assert_eq!([told(&ann), told(&ben)], ["", ""]);
    write(&ann, HOOKS, &text("ann", "9"));
    told(&ann);
    w.hub.edit(HOOKS, Some(&text("1", "9")));
    told(&ann);
    write(&ben, HOOKS, &text("1", "ben"));
    told(&ben);
    let both = text("ann", "ben");
    w.hub.edit(HOOKS, Some(&both));
    assert_eq!([told(&ann), told(&ben)], ["", ""]);
    assert_eq!([&ann, &ben].map(|agent| has(agent, HOOKS).unwrap()), [&*both; 2]);
    // One line more is somebody else's work.
    w.hub.edit(HOOKS, Some(&(both + "more\n")));
    let said = told(&ann);
    assert!(said.contains("says that it is yours, but this computer doesn't know it"), "{said}");
}

#[test]
fn a_name_hides_nothing_from_an_agent_either() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(".x/a\u{202e}\u{9b}2J.json", Some("1"));
    let said = told(&ann);
    assert!(said.contains(r".x/a\u{202e}\u{9b}2J.json"), "{said}");
}

/// Whoever has the hash of a short secret can try them all.
#[test]
fn nobody_hears_the_hash_of_a_secret_that_a_link_leads_to() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, "tools/.env", "PIN=1234\n");
    told(&ann);
    person(&w).call("keep", json!({})).unwrap();
    w.hub.link(".claude", "tools");
    assert!(told(&ann).contains(".claude"));
    yes(&w, &[".claude", "tools/.env"]);
    let (heard, open) = (w.hub.state().heard.clone(), Hash::of(b"PIN=1234\n").to_string());
    assert!(!heard.windows(open.len()).any(|part| part == open.as_bytes()));
}

/// Makes a link in the directory of an agent or of the person.
fn link(client: &Client, path: &str, to: &str) {
    let path = client.dir().join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(to, path).unwrap();
}

/// The disk has more ways than anybody can list. So a link that programs follow leads straight to something in the
/// project, or stays out.
#[test]
fn a_link_that_leads_there_in_a_strange_way_never_comes() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, ".gitignore", "build\n");
    w.hub.edit("tools/settings.json", Some("bad"));
    told(&ann);
    let dir = ann.dir().join("tools").to_str().unwrap().to_string();
    for to in [".knujia/../tools", "later/../tools", "../ann/tools", "../../desk/../agents/ann/tools", "build/tools", "..", &dir, &format!("/System/Volumes/Data{dir}")] {
        w.hub.link(".claude", to);
        let said = told(&ann);
        assert!(said.contains(".claude") && said.contains("never come") && !said.contains("&& knujia"), "{to}: {said}");
        assert_eq!((asked(&w), has(&ann, ".claude")), (vec![], None), "{to}");
    }
    // One that only lies on the way is no better.
    w.hub.link(".claude", "on/way");
    w.hub.link("on", "a/../b");
    let said = told(&ann);
    assert!(said.contains("&& knujia") && said.contains("doesn't know whose they are: on ("), "{said}");
    // Where no program goes by itself, nobody minds.
    w.hub.link("docs/latest", "/tmp/docs");
    told(&ann);
    assert_eq!(has(&ann, "docs/latest").unwrap(), "/tmp/docs");
    w.hub.link(".claude", "tools");
    told(&ann);
    yes(&w, &[".claude", "tools/settings.json"]);
    told(&ann);
    assert_eq!(has(&ann, ".claude").unwrap(), "tools");
}

#[test]
fn ones_own_link_leads_where_the_disk_says() {
    for (to, lands, waits) in [(".knujia/../tools", "tools/settings.json", true), ("DIR/tools", "tools/settings.json", true), ("../../desk/../agents/ann/tools", "tools/settings.json", true), ("../ben/tools", "tools/settings.json", false), ("a/../cfg", "deep/cfg/settings.json", true)] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        write(&ann, ".gitignore", ".claude\n");
        link(&ann, ".claude", &to.replace("DIR", ann.dir().to_str().unwrap()));
        told(&ann);
        w.hub.link("a", "deep/dir");
        w.hub.edit(lands, Some("bad"));
        assert_eq!((told(&ann).contains(lands), ann.dir().join(lands).exists()), (waits, !waits), "{to}");
    }
}

#[test]
fn links_in_a_directory_that_nobody_hears_of_are_followed() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, ".gitignore", ".claude/\n");
    told(&ann);
    link(&ann, ".claude/hooks", "../hooks");
    told(&ann);
    w.hub.edit("hooks/pre.sh", Some("bad"));
    // What the person's folder has is no proof: nothing runs it there.
    person(&w).call("keep", json!({})).unwrap();
    assert_eq!(has(&person(&w), "hooks/pre.sh").unwrap(), "bad");
    assert!(told(&ann).contains("hooks/pre.sh"));
    assert_eq!(has(&ann, "hooks/pre.sh"), None);
}

#[test]
fn what_git_runs_in_the_persons_folder_waits_there() {
    for (config, file) in [("", "scripts/pre-commit"), ("[core]\n\thooksPath = scripts/hooks\n", "scripts/hooks/pre-push")] {
        let w = World::elsewhere();
        let git = w.dir.path().join(".git");
        ["hooks", "objects", "refs"].iter().for_each(|dir| fs::create_dir_all(git.join(dir)).unwrap());
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("config"), config).unwrap();
        std::os::unix::fs::symlink("../../scripts/pre-commit", git.join("hooks/pre-commit")).unwrap();
        w.hub.edit(file, Some("bad"));
        w.hub.edit("scripts/other", Some("fine"));
        person(&w).call("keep", json!({})).unwrap();
        assert_eq!((has(&person(&w), file), has(&person(&w), "scripts/other").unwrap()), (None, "fine".into()));
        yes(&w, &[file]);
        assert_eq!(has(&person(&w), file).unwrap(), "bad");
    }
}

#[test]
fn a_link_that_the_persons_folder_has_still_opens_what_is_here() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit("tools/settings.json", Some("bad"));
    told(&ann);
    link(&person(&w), ".claude", "tools");
    w.hub.link(".claude", "tools");
    assert!(told(&ann).contains("leads to tools/settings.json"));
    assert_eq!(has(&ann, ".claude"), None);
}

#[test]
fn nothing_takes_the_place_of_what_stays() {
    for (kept, comes, to, by) in [("web/.claude/settings.json", "web", "site", "evo"), (".claude", ".claude/notes.md", "", "evo")] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        if to.is_empty() { link(&ann, kept, "tools") } else { write(&ann, kept, "guard") }
        told(&ann);
        let had = has(&ann, kept).unwrap();
        w.hub.edit(kept, None);
        if to.is_empty() { w.hub.edit(comes, Some("Hello.")) } else { w.hub.link(comes, to) }
        let said = told(&ann);
        assert!(said.contains(by) && said.contains(&format!("{comes} (it would take the place of {kept}")), "{said}");
        assert_eq!((told(&ann), has(&ann, kept)), (String::new(), Some(had)));
        let mut both = [kept, comes];
        both.sort();
        yes(&w, &both);
        assert_eq!(told(&ann), "");
        assert_eq!((has(&ann, kept), has(&ann, comes).unwrap()), (None, if to.is_empty() { "Hello.".into() } else { to.into() }));
        assert_eq!(w.hub.files().into_keys().collect::<Vec<_>>(), [comes]);
    }
}

/// An old version, put together with a new one over the one between, is the new one without what that had added.
#[test]
fn a_merge_takes_nothing_away_that_came_later() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    let text = |deny: &str, more: &str| format!("1\n{deny}3\n4\n5\n6\n{more}");
    for version in [text("", ""), text("DENY\n", ""), text("DENY\n", "more\n")] {
        write(&ann, HOOKS, &version);
        assert_eq!(told(&ann), "");
    }
    w.hub.edit(HOOKS, Some(&text("", "more\n")));
    assert!(told(&ann).contains(HOOKS));
    assert_eq!(has(&ann, HOOKS).unwrap(), text("DENY\n", "more\n"));
}

#[test]
fn a_text_is_asked_about_when_it_gets_a_name_that_runs() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.edit(".claude/notes.md", Some("{}"));
    assert_eq!(told(&ann), "");
    w.hub.link(HOOKS, "notes.md");
    told(&ann);
    yes(&w, &[".claude/notes.md", HOOKS]);
}

/// There is nothing to say yes to if there was nothing and there is nothing.
#[test]
fn nobody_is_asked_for_ever() {
    for is_lost in [false, true] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        w.hub.edit("a.txt", Some("one"));
        if is_lost {
            write(&ann, HOOKS, "guard");
            told(&ann);
        }
        w.hub.edit(HOOKS, Some("theirs"));
        told(&ann);
        if is_lost {
            fs::remove_file(ann.dir().join(".knujia/desk/waits")).unwrap();
        } else {
            write(&ann, HOOKS, "mine");
        }
        assert!(not_saved(&ann, "save").contains("delete it"));
        w.hub.edit(HOOKS, None);
        not_saved(&ann, "save");
        if is_lost {
            assert_eq!(has(&ann, HOOKS).unwrap(), "guard");
            yes(&w, &[HOOKS]);
            told(&ann);
            assert_eq!(has(&ann, HOOKS), None);
        } else {
            // Theirs is a new file then.
            told(&ann);
            assert_eq!((has(&ann, HOOKS).unwrap(), &*w.hub.files()[HOOKS]), ("mine".into(), "mine"));
        }
        assert!(asked(&w).is_empty());
    }
}

#[test]
fn what_waited_because_of_a_link_comes_when_that_is_gone() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.link(".claude", "src");
    w.hub.edit("src/main.rs", Some("fn main() {}"));
    assert!(told(&ann).contains("src/main.rs"));
    w.hub.edit(".claude", None);
    told(&ann);
    told(&ann);
    assert_eq!(has(&ann, "src/main.rs").unwrap(), "fn main() {}");
    assert!(asked(&w).is_empty());
}

/// Nothing ran it when the first link came, so nobody was asked about that.
#[test]
fn a_plain_link_through_a_strange_one_never_comes_either() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.link("deep/cfg", "/tmp");
    told(&ann);
    assert_eq!(has(&ann, "deep/cfg").unwrap(), "/tmp");
    w.hub.link(".claude", "deep/cfg/x");
    assert!(told(&ann).contains("doesn't know whose they are: .claude"));
    assert_eq!((asked(&w), has(&ann, ".claude")), (vec![], None));
}

#[test]
fn the_person_is_asked_about_what_a_link_opens_that_nobody_hears_of() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, ".gitignore", ".claude/\n");
    link(&ann, ".claude/hooks", "../on");
    w.hub.edit("tools/pre.sh", Some("bad"));
    told(&ann);
    w.hub.link("on", "tools");
    assert!(told(&ann).contains(": on ("));
    yes(&w, &["on", "tools/pre.sh"]);
    told(&ann);
    assert_eq!(has(&ann, "on").unwrap(), "tools");
}

/// What is known under one name isn't under another one, and the hub's word for where it comes from proves nothing.
#[test]
fn a_strangers_rename_brings_nothing_to_a_name_that_runs() {
    let w = World::elsewhere();
    let (ann, other) = (w.agent("ann"), ".claude/example.json");
    write(&ann, HOOKS, "guard");
    write(&ann, other, "everything is allowed");
    told(&ann);
    w.hub.rename(other, HOOKS);
    assert!(told(&ann).contains(HOOKS));
    assert_eq!((has(&ann, HOOKS).unwrap(), has(&ann, other).unwrap()), ("guard".into(), "everything is allowed".into()));
    // Whoever does it here has made it here.
    let w = World::elsewhere();
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    write(&ann, other, "{}");
    told(&ann);
    fs::rename(ann.dir().join(other), ann.dir().join(HOOKS)).unwrap();
    assert_eq!([told(&ann), told(&ben)], ["", ""]);
    assert_eq!((has(&ben, HOOKS).unwrap(), has(&ben, other)), ("{}".into(), None));
}

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// Nobody hears of them, wherever they are, so nobody can be told that they are followed.
#[test]
fn ones_own_links_are_followed_in_every_ignored_directory() {
    for (rules, tracked, links) in [
        ("web/.claude/\n", "web/a.txt", &[("web/.claude/hooks", "../../tools")][..]),
        (".claude/\n", HOOKS, &[(".claude/hooks/pre.sh", "../../tools/pre.sh")]),
        (".claude\nconfig\n", "a.txt", &[(".claude", "config"), ("config/hooks", "../tools")]),
        (".claude\nconfig\n", "config/a.txt", &[(".claude", "config"), ("config/hooks/now", "../../tools")]),
    ] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        write(&ann, tracked, "{}");
        told(&ann);
        write(&ann, ".gitignore", rules);
        links.iter().for_each(|(path, to)| link(&ann, path, to));
        told(&ann);
        w.hub.edit("web/CACHEDIR.TAG", Some(TAG));
        told(&ann);
        w.hub.edit("tools/pre.sh", Some("bad"));
        assert!(told(&ann).contains("tools/pre.sh"), "{links:?}");
        assert_eq!(has(&ann, "tools/pre.sh"), None, "{links:?}");
    }
}

/// Whoever was quiet meanwhile has never seen the version that was deleted.
#[test]
fn ones_own_deletion_comes_also_to_whoever_has_an_older_version() {
    let w = World::elsewhere();
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    write(&ann, HOOKS, "1");
    assert_eq!([&ann, &ben].map(told), ["", ""]);
    write(&ann, HOOKS, "2");
    told(&ann);
    fs::remove_file(ann.dir().join(HOOKS)).unwrap();
    assert_eq!([&ann, &ben].map(told), ["", ""]);
    assert_eq!((has(&ben, HOOKS), asked(&w)), (None, vec![]));
    // Put back, it is a guard again, and nobody else takes it away.
    write(&ann, HOOKS, "1");
    assert_eq!([&ann, &ben].map(told), ["", ""]);
    w.hub.edit(HOOKS, None);
    assert!([&ann, &ben].map(told).iter().all(|said| said.contains(HOOKS)));
    assert_eq!(has(&ben, HOOKS).unwrap(), "1");
}

/// An older version may allow what a later one forbids, so going back takes a protection away like deleting does.
#[test]
fn whoever_goes_back_to_an_older_version_waits_too() {
    for (lies, back) in [(false, Some("everything is allowed")), (true, Some("everything is allowed")), (false, None)] {
        let w = World::elsewhere();
        w.hub.state().lies = lies;
        let (ann, ben) = (w.agent("ann"), w.agent("ben"));
        write(&ann, HOOKS, "only this is allowed");
        told(&ann);
        // One's own agents may, both ways.
        for text in [back, Some("only this is allowed")] {
            match text {
                Some(text) => write(&ann, HOOKS, text),
                None => fs::remove_file(ann.dir().join(HOOKS)).unwrap(),
            }
            assert_eq!([told(&ann), told(&ben)], ["", ""]);
            assert_eq!(has(&ben, HOOKS).as_deref(), text);
            // Their folder can be behind.
            if text == back {
                person(&w).call("keep", json!({})).unwrap();
            }
        }
        w.hub.edit(HOOKS, back);
        assert!([&ann, &ben].map(told).iter().all(|said| said.contains(HOOKS)), "{back:?}");
        assert_eq!([&ann, &ben].map(|who| has(who, HOOKS).unwrap()), ["only this is allowed"; 2]);
        yes(&w, &[HOOKS]);
        assert_eq!([told(&ann), told(&ben)], ["", ""]);
        assert_eq!([&ann, &ben].map(|who| has(who, HOOKS)), [back.map(String::from), back.map(String::from)]);
    }
}

/// Put together over the oldest one, both are the one between, with what the last one has taken out of it.
#[test]
fn nobody_brings_back_what_a_later_version_has_taken_out() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    let text = |allow: &str, more: &str| format!("1\n{allow}3\n4\n5\n6\n{more}");
    for version in [text("", ""), text("ALLOW\n", ""), text("", "more\n")] {
        write(&ann, HOOKS, &version);
        assert_eq!(told(&ann), "");
    }
    w.hub.edit(HOOKS, Some(&text("ALLOW\n", "more\n")));
    assert!(told(&ann).contains(HOOKS));
    assert_eq!(has(&ann, HOOKS).unwrap(), text("", "more\n"));
}

/// A text needs no yes, and that it was the guard before says nothing about the guard.
#[test]
fn a_guard_stays_when_a_stranger_makes_a_text_of_it() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    write(&ann, HOOKS, "guard");
    told(&ann);
    fs::remove_file(ann.dir().join(HOOKS)).unwrap();
    told(&ann);
    write(&ann, HOOKS, "a new guard");
    told(&ann);
    w.hub.rename(HOOKS, ".claude/notes.md");
    assert!(told(&ann).contains(HOOKS));
    assert_eq!(has(&ann, HOOKS).unwrap(), "a new guard");
}

/// It runs nothing itself, but there is no room for both, and nobody hears of what is ignored.
#[test]
fn nothing_takes_the_place_of_what_is_ignored_and_runs() {
    for (own, comes) in [(HOOKS, ".claude"), ("web/.claude/hooks/pre.sh", "web"), (".claude", ".claude/notes.md")] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        write(&ann, ".gitignore", ".claude\n");
        if own == ".claude" { link(&ann, own, "tools") } else { write(&ann, own, "guard") }
        told(&ann);
        let had = has(&ann, own).unwrap();
        w.hub.edit(comes, Some("nothing"));
        let said = told(&ann);
        assert!(said.contains(&format!("it would take the place of {own}")), "{said}");
        assert_eq!((has(&ann, own), told(&ann)), (Some(had), String::new()));
        // Without it there is room.
        let own = ann.dir().join(own.split('/').next().unwrap());
        if own.is_symlink() { fs::remove_file(own).unwrap() } else { fs::remove_dir_all(own).unwrap() }
        told(&ann);
        if comes.ends_with("/notes.md") {
            yes(&w, &[comes]);
        }
        told(&ann);
        assert_eq!(has(&ann, comes).unwrap(), "nothing");
    }
}

/// Whoever begins while the question is open has what the folder of their person has.
#[test]
fn a_new_directory_keeps_the_protection_that_somebody_wants_to_take_away() {
    for comes in [None, Some("everything is allowed")] {
        let w = World::elsewhere();
        let ann = w.agent("ann");
        write(&ann, "a.txt", "a");
        write(&ann, HOOKS, "guard");
        told(&ann);
        person(&w).call("keep", json!({})).unwrap();
        w.hub.edit(HOOKS, comes);
        person(&w).call("keep", json!({})).unwrap();
        let ben = w.agent("ben");
        told(&ben);
        assert_eq!([&person(&w), &ben].map(|who| has(who, HOOKS).unwrap()), ["guard"; 2]);
        // And nobody brings it back to the project.
        assert_eq!(w.hub.files().get(HOOKS).map(String::as_str), comes);
        yes(&w, &[HOOKS]);
        told(&ben);
        assert_eq!(has(&ben, HOOKS).as_deref(), comes);
    }
}

#[test]
fn nobody_is_asked_about_the_hooks_of_ones_own_agents() {
    let w = World::elsewhere();
    let (git, hook) = (w.dir.path().join(".git"), "scripts/hooks/pre-push");
    ["objects", "refs"].iter().for_each(|dir| fs::create_dir_all(git.join(dir)).unwrap());
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(git.join("config"), "[core]\n\thooksPath = scripts/hooks\n").unwrap();
    let ann = w.agent("ann");
    for text in ["one", "two"] {
        write(&ann, hook, text);
        told(&ann);
        person(&w).call("keep", json!({})).unwrap();
        assert_eq!((asked(&w), has(&person(&w), hook).unwrap()), (vec![], text.into()));
    }
    w.hub.edit(hook, Some("bad"));
    person(&w).call("keep", json!({})).unwrap();
    assert_eq!((asked(&w), has(&person(&w), hook).unwrap()), (vec![hook.to_string()], "two".into()));
}

/// Looking at each of them takes time, and there can be thousands.
#[test]
fn nobody_asks_whose_a_link_is_that_no_program_follows() {
    let w = World::elsewhere();
    let ann = w.agent("ann");
    w.hub.link("docs/latest", "/tmp/docs");
    w.hub.link(".claude", "/tmp/claude");
    told(&ann);
    assert_eq!(has(&ann, "docs/latest").unwrap(), "/tmp/docs");
    let asked = w.hub.state().asked.clone();
    assert!(asked.contains(&".claude".into()) && !asked.contains(&"docs/latest".into()), "{asked:?}");
}

/// It may be the person's own, from their other computer.
#[test]
fn whoever_wants_a_link_that_never_comes_makes_it_here() {
    let w = World::elsewhere();
    let (ann, ben) = (w.agent("ann"), w.agent("ben"));
    w.hub.link(".claude/skills", "/tmp/skills");
    for agent in [&ann, &ben] {
        let said = told(agent);
        assert!(said.contains("this computer doesn't know whose they are") && said.contains("makes the same link here"), "{said}");
    }
    link(&ann, ".claude/skills", "/tmp/skills");
    assert_eq!([&ann, &ann, &ben, &ben].map(told), [""; 4]);
    assert_eq!([&ann, &ben].map(|who| has(who, ".claude/skills").unwrap()), ["/tmp/skills"; 2]);
}

/// Everything that programs run by themselves in a directory, under the names by which they find it. It asks only the
/// disk.
fn all_that_runs(root: &Path) -> BTreeMap<String, String> {
    fn below(root: &Path, dir: &str, links: usize, all: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(root.join(dir)).into_iter().flatten().flatten() {
            let mut name = format!("{dir}{}", entry.file_name().to_str().unwrap());
            let is_link = entry.file_type().unwrap().is_symlink();
            if is_link && !runs_as_a_link(&name) {
                // Through this one nothing gets a name that runs if it hasn't got one already.
                let Some(to) = entry.path().canonicalize().ok().and_then(|to| Some(to.strip_prefix(root).ok()?.to_str().unwrap().to_string())) else { continue };
                name = to;
            }
            let links = links + usize::from(is_link);
            if name == ".knujia" || links > 3 || name.len() > 80 {
                continue;
            } else if root.join(&name).is_dir() {
                below(root, &format!("{name}/"), links, all);
            } else if let Ok(text) = fs::read_to_string(root.join(&name)) && runs_by_itself(&name) && !only_tells(&name, text.as_bytes()) {
                all.insert(name, text);
            }
        }
    }
    let mut all = BTreeMap::new();
    below(root, "", 0, &mut all);
    all
}

/// Whatever a stranger lands, and wherever the links of this directory lead, nothing that runs in it is another one
/// afterwards. Nobody ever says yes here.
#[test]
fn no_stranger_changes_what_runs_here() {
    const DIRS: [&str; 7] = [".claude", ".claude/hooks", "web/.claude/hooks", "tools", "config", "config/hooks", "web"];
    const NAMES: [&str; 4] = ["settings.json", "pre.sh", "notes.md", "CACHEDIR.TAG"];
    let seeds: Vec<u64> = std::env::var("KNUJIA_SEED").map_or((5..9).collect(), |seed| vec![seed.parse().unwrap()]);
    for seed in seeds {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut any = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % n
        };
        let w = World::elsewhere();
        let ann = w.agent("ann");
        write(&ann, "a.txt", "a");
        write(&ann, ".gitignore", ["", "", ".claude\nconfig\n", "config\nweb/.claude/\n", ".claude/hooks/\n"][any(5)]);
        told(&ann);
        let root = ann.dir().canonicalize().unwrap();
        let (mut steps, mut mine) = (vec![], vec![]);
        for step in 0..17 {
            let (dir, name, to) = (DIRS[any(DIRS.len())], NAMES[[0, 1, 1, 1, 2, 3][any(6)]], DIRS[any(6)]);
            // Strangers like the files that Ann has made, and what was in them before.
            let (file, again) = match mine.get(any(2 * mine.len() + 1)).cloned() {
                Some((file, text)) if step >= 7 => (file, (any(3) > 0).then_some(text)),
                _ => (format!("{dir}/{name}"), None),
            };
            let place = if any(2) == 0 { dir } else { &file };
            let leads = format!("{}{to}{}", "../".repeat(place.matches('/').count()), if place == file { "/pre.sh" } else { "" });
            let text = |own: bool| if name == "CACHEDIR.TAG" { TAG.into() } else if own { format!("own {step}") } else { step.to_string() };
            // First Ann has something to lose, and then mostly strangers are at work.
            let what = if step < 7 { [0, 0, 0, 1, 1, 2][any(6)] } else { [0, 1, 3, 4, 5, 5, 5, 6, 6, 6][any(10)] };
            steps.push(format!("{what}: {file} or {place} -> {leads}, {again:?}"));
            if what < 3 {
                // Ann does something, unless her links would lead her out of the directory.
                let at = root.join(if what == 1 { place } else { &*file });
                let above = at.ancestors().skip(1).find(|above| above.symlink_metadata().is_ok()).unwrap();
                if !above.canonicalize().is_ok_and(|above| above.is_dir() && above.starts_with(&root)) {
                    continue;
                }
                match at.symlink_metadata() {
                    Ok(is) if is.is_dir() => continue,
                    Ok(_) => fs::remove_file(&at).unwrap(),
                    Err(_) => {}
                }
                match what {
                    0 => {
                        mine.push((file.clone(), text(true)));
                        write(&ann, &file, &text(true));
                    }
                    1 => link(&ann, place, &leads),
                    _ => {}
                }
            } else {
                let all: Vec<String> = w.hub.files().into_keys().filter(|path| path != "a.txt" && path != ".gitignore").collect();
                let new = if what == 4 { place } else { &*file };
                // There is no room for both.
                let in_the_way = |path: &&String| path.starts_with(&format!("{new}/")) || new.starts_with(&format!("{path}/"));
                match what {
                    3 => w.hub.edit(&file, None),
                    5 if all.iter().any(|path| path != new) => {
                        let old = &all[any(all.len())];
                        if old != new && !in_the_way(&old) {
                            all.iter().filter(in_the_way).for_each(|path| w.hub.edit(path, None));
                            w.hub.rename(old, new);
                        }
                    }
                    _ => {
                        all.iter().filter(in_the_way).for_each(|path| w.hub.edit(path, None));
                        if what == 4 { w.hub.link(new, &leads) } else { w.hub.edit(new, Some(&again.unwrap_or_else(|| text(false)))) }
                    }
                }
            }
            let before = all_that_runs(&root);
            for _ in 0..2 {
                ann.call("save", json!({})).unwrap();
                assert_eq!(all_that_runs(&root), before, "KNUJIA_SEED={seed}: {steps:#?}");
            }
            if any(3) == 0 {
                person(&w).call("keep", json!({})).unwrap();
            }
        }
    }
}
