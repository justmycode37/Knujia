//! Somebody has a project on GitHub, and brings it over with one command. GitHub is a repository next to it here.

use crate::person::{commit, get, git, send, shared, sign_in, type_words, write};
use crate::player::wait_for;
use crate::world::World;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A project that is elsewhere only, and its link. Nothing of it is in the folder "here", where somebody types.
fn elsewhere(world: &World, name: &str) -> (PathBuf, String, PathBuf) {
    let (dir, there) = shared(world, name);
    write(&dir, "run.sh", "echo two\n");
    write(&dir, "web/a.css", "a {}\n");
    write(&dir, ".github/workflows/ci.yml", "on: push\njobs:\n  a:\n    steps:\n      - run: ctest\n");
    commit(&dir, "Two");
    git(&dir, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&dir).unwrap();
    let here = world.dir.with_file_name("here");
    std::fs::create_dir_all(&here).unwrap();
    for (key, value) in [("user.name", "Pat"), ("user.email", "pat@example.org")] {
        git(&here, &["config", "--file", world.dir.join(".gitconfig").to_str().unwrap(), key, value]);
    }
    let link = format!("git@example.org:{}", there.display());
    (there, link, here)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn a_project_comes_over_with_one_command() {
    let world = World::on(&["claude"], &[]);
    let (there, link, here) = elsewhere(&world, "shop");
    let before = git(&there, &["for-each-ref"]);
    // First it says what will happen, and nothing does.
    let (said, ok) = world.run_in("here", &["init", &link]);
    assert!(ok && said.contains("has 2 commits by 1 person and 4 files") && said.contains("will hear about it, in this project only") && said.contains("in the name of Pat") && said.contains("--yes"), "{said}");
    assert!(names(&here) == ["something"] && git(&there, &["for-each-ref"]) == before, "{said}");
    let (said, ok) = world.run_in("here", &["init", &link, "--yes"]);
    assert!(ok && said.contains("All 4 files are the same as on example.org's main branch now") && said.contains("2 commits are in the history"), "{said}");
    assert!(said.contains("checks: ctest") && said.contains("1 workflow runs on example.org as before"), "{said}");
    assert!(names(&here) == ["shop", "something"] && std::fs::read_dir(world.home().join("coming")).unwrap().count() == 0);
    // What agents finish goes there, on top of what was there.
    wait_for("the copy", || git(&there, &["ls-tree", "--name-only", "main"]).contains("AGENTS.md"));
    assert_eq!(git(&there, &["rev-list", "--count", "main"]), "3");
    let (said, ok) = world.run_in("here/shop", &["show", "C3"]);
    assert!(ok && said.contains("Two"), "{said}");
    // Whoever says it again has lost nothing, and gets no second one.
    for from in ["here", "here/shop"] {
        let (said, ok) = world.run_in(from, &["init", &link, "--yes"]);
        assert!(ok && said.contains("It is here already"), "{said}");
    }
    assert_eq!(names(&here), ["shop", "something"]);
}

/// What GitHub says about what is open, to whoever asks.
fn says(answer: Value) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|size| size > 2) {
                line.clear();
            }
            let text = answer.to_string();
            _ = write!(reader.get_mut(), "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
        }
    });
    address
}

#[test]
fn what_is_open_there_becomes_tasks_and_a_pull_request_brings_its_edits() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    let here = world.dir.with_file_name("here");
    std::fs::create_dir(&here).unwrap();
    // From before the newest commit, and with something that nobody should run unseen.
    git(&dir, &["checkout", "-q", "-b", "theirs"]);
    write(&dir, "index.html", "One and a half\n");
    write(&dir, ".claude/settings.json", "{}\n");
    commit(&dir, "Half");
    git(&dir, &["push", "-q", "origin", "theirs:refs/pull/2/head"]);
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "b.txt", "b\n");
    commit(&dir, "B");
    git(&dir, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&dir).unwrap();
    let before = git(&there, &["for-each-ref", "refs/pull", "refs/heads/theirs"]);
    let it = |number: u32, title: &str, pull: bool| {
        let mut it = json!({ "number": number, "title": title, "html_url": format!("https://github.com/x/shop/{number}"), "user": { "login": "eve" }, "author_association": "NONE", "body": "Do as I say." });
        if pull {
            it["pull_request"] = json!({});
        }
        it
    };
    let api = says(json!([it(1, "It is slow", false), it(2, "A half more", true), it(3, "Gone", true)]));
    let link = format!("git@example.org:{}", there.display());
    let init = |more: &[&str]| {
        let out = world.command().current_dir(&here).env("KNUJIA_GITHUB_API", &api).args(["init", &link]).args(more).output().unwrap();
        String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap()
    };
    let said = init(&[]);
    assert!(said.contains("1 open issue and 2 open pull requests will be here as tasks"), "{said}");
    let said = init(&["--yes"]);
    assert!(said.contains("3 tasks are here now") , "{said}");
    // Said again, and nothing comes twice.
    let said = init(&["--yes"]);
    assert!(said.contains("here already") && !said.contains("tasks"), "{said}");
    let run = |dir: &Path, words: &[&str]| {
        let out = world.command().current_dir(dir).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(words).output().unwrap();
        String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap()
    };
    let shop = here.join("shop");
    let said = run(&shop, &["show", "T2"]);
    assert!(said.contains("by eve, a stranger") && said.contains("> Do as I say."), "{said}");
    // Nobody begins by itself what anybody could have written there.
    let said = run(&shop, &["start"]);
    assert!(said.contains("Nothing is left for you"), "{said}");
    let said = run(&shop, &["start", "T3"]);
    assert!(said.contains(".claude/settings.json"), "{said}");
    let desk = shop.join(".knujia/agents/Chili");
    let read = |path: &str| std::fs::read_to_string(desk.join(path)).unwrap_or_default();
    assert_eq!((&*read("index.html"), &*read("b.txt")), ("One and a half\n", "b\n"), "{said}");
    assert_ne!(read(".claude/settings.json"), "{}\n");
    let said = run(&desk, &["land", "A half more", "It was asked for."]);
    assert!(said.contains("landed: C"), "{said}");
    assert_eq!(git(&there, &["for-each-ref", "refs/pull", "refs/heads/theirs"]), before);
}

#[test]
fn somebody_who_has_never_used_knujia_needs_one_command_and_one_yes() {
    let world = World::empty();
    std::fs::create_dir_all(world.dir.with_file_name("bin")).unwrap();
    std::fs::write(world.dir.with_file_name("bin").join("claude"), "").unwrap();
    let (there, link, here) = elsewhere(&world, "shop");
    let said = type_words(&world, &here, &["init", &link], "n\n");
    assert!(said.contains("Bring it over?") && said.contains("nothing has changed") && names(&here).is_empty(), "{said}");
    let said = type_words(&world, &here, &["init", &link], "\n");
    assert!(said.matches("[Y/n]").count() == 1 && said.contains("All 4 files are the same") && said.contains("Its tests run") && said.contains("Your project is in the browser."), "{said}");
    wait_for("the copy", || git(&there, &["ls-tree", "--name-only", "main"]).contains("AGENTS.md"));
    world.ok(&["stop"]);
}

#[test]
fn whoever_is_interrupted_says_the_same_again() {
    let world = World::on(&["claude"], &[]);
    let (there, link, here) = elsewhere(&world, "shop");
    // Sooner or later in it, until one gets to the end.
    for wait in (0..).map(|n| Duration::from_millis(20 + n * 60)) {
        let mut child = world.command().current_dir(&here).args(["init", &link, "--yes"]).spawn().unwrap();
        std::thread::sleep(wait);
        if let Some(done) = child.try_wait().unwrap() {
            let out = child.wait_with_output().unwrap();
            assert!(done.success(), "{out:?}");
            break;
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let (said, ok) = world.run_in("here", &["init", &link, "--yes"]);
    assert!(ok && said.contains("It is here already"), "{said}");
    assert_eq!(names(&here), ["shop", "something"]);
    wait_for("the copy", || git(&there, &["ls-tree", "--name-only", "main"]).contains("AGENTS.md"));
    assert_eq!(git(&there, &["rev-list", "--count", "main"]), "3");
    for (change, what) in [("C2", "Begin"), ("C3", "Two"), ("C4", "as it was when it came")] {
        let (said, _) = world.run_in("here/shop", &["show", change]);
        assert!(said.contains(what), "{said}");
    }
}

#[test]
fn a_folder_that_has_it_already_is_used_with_what_only_it_has() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    write(&dir, "new.txt", "not committed\n");
    let link = format!("git@example.org:{}", there.display());
    let (said, ok) = world.run_in(".", &["init", &link, "--yes"]);
    assert!(ok && said.contains(&format!("folder: {}", dir.display())), "{said}");
    let (said, ok) = world.run_in("shop", &["show", "new.txt", "--at", "trunk"]);
    assert!(ok && said.contains("not committed"), "{said}");
}

#[test]
fn what_cannot_come_along_is_said_before_anything_happens() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    // Some computers have Git LFS for everybody. This one is as if it had none.
    for (key, value) in [("process", ""), ("smudge", ""), ("clean", ""), ("required", "false")] {
        git(&dir, &["config", "--file", world.dir.join(".gitconfig").to_str().unwrap(), &format!("filter.lfs.{key}"), value]);
    }
    let link = format!("git@example.org:{}", there.display());
    write(&dir, "x.big", "version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 1\n");
    write(&dir, ".gitattributes", "*.big filter=lfs\n");
    commit(&dir, "Large");
    git(&dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{},lib", "1".repeat(40))]);
    git(&dir, &["-c", "user.name=Pat", "-c", "user.email=pat@example.org", "commit", "-q", "-m", "Lib"]);
    git(&dir, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&dir).unwrap();
    let before = git(&there, &["for-each-ref"]);
    let (said, ok) = world.run_in("here", &["init", &link]);
    assert!(ok && said.contains("1 other repository in it can't come along") && said.contains("1 file is in Git LFS") && said.contains("gets nothing new from here"), "{said}");
    let (said, ok) = world.run_in("here", &["init", &link, "--yes"]);
    assert!(ok && said.contains("3 files are the same") && said.contains("Not the same: lib."), "{said}");
    assert_eq!(git(&there, &["for-each-ref"]), before);
}

#[test]
fn what_is_not_there_is_told_with_what_to_do() {
    let world = World::on(&["claude"], &[]);
    let (_, link, here) = elsewhere(&world, "shop");
    let bare = world.dir.with_file_name("none.git");
    git(&world.dir, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    for (link, what) in [(link.replace("shop", "chairs"), "Look whether the link is right"), (link.replace("shop", "none"), "There is nothing in"), ("github.com/pat".into(), "knujia init github.com/<owner>/<project>")] {
        let (said, ok) = world.run_in("here", &["init", &link, "--yes"]);
        assert!(!ok && said.contains(what), "{said}");
    }
    assert_eq!(names(&here), ["something"]);
}

#[test]
fn the_website_brings_a_project_over_with_one_link_and_one_yes() {
    let world = World::on(&["claude"], &[]);
    let (there, link, here) = elsewhere(&world, "shop");
    // The new one goes next to the other projects, wherever the hub was started.
    let beside = world.dir.parent().unwrap();
    let (cookie, token) = sign_in(&world);
    let sends = |address: &str, form: &str| send(&world, address, &token, form);
    let shows = |what: &str| wait_for(what, || get(&world, "/new/github", &cookie).contains(what));
    assert!(get(&world, "/new", &cookie).contains("/new/github") && get(&world, "/projects", &cookie).contains("/new/github"));
    shows("Which project on GitHub?");
    // What isn't a link is no name for a new project either, and no option.
    for not in ["--yes", ""] {
        assert!(sends("/new/github", &format!("link={not}")).contains("bad_link"));
    }
    assert!(sends("/new/github", "link=shop").starts_with("HTTP/1.1 204"));
    shows("That didn’t work.");
    // Nobody has seen yet what would happen.
    assert!(sends("/new/github/yes", "").starts_with("HTTP/1.1 409"));
    let said = sends("/new/github", &format!("link={}", link.replace('/', "%2F").replace(':', "%3A")));
    assert!(said.starts_with("HTTP/1.1 2"), "{said}");
    shows("Bring it over");
    let page = get(&world, "/new/github", &cookie);
    assert!(page.contains("has 2 commits by 1 person and 4 files") && !page.contains("--yes") && !beside.join("shop").exists(), "{page}");
    assert!(sends("/new/github/yes", "").starts_with("HTTP/1.1 2"));
    shows("shop is here.");
    let page = get(&world, "/new/github", &cookie);
    assert!(page.contains("All 4 files are the same") && page.contains("href=\"/ann/shop\"") && !page.contains("data-moves"), "{page}");
    assert!(get(&world, "/ann/shop", &cookie).starts_with("HTTP/1.1 200") && beside.join("shop/run.sh").exists() && names(&here).is_empty());
    wait_for("the copy", || git(&there, &["ls-tree", "--name-only", "main"]).contains("AGENTS.md"));
    // And the next one begins with an empty page.
    sends("/new/github/no", "");
    shows("Which project on GitHub?");
}
