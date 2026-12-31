//! A person at a terminal, who types one word.

use crate::player::wait_for;
use crate::world::World;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Types `knujia`, and this answer to whatever it asks. No browser opens.
fn type_knujia(world: &World, dir: &Path, answer: &str) -> String {
    let program = env!("CARGO_BIN_EXE_knujia");
    let command: Command = world.command();
    // Lets a program believe that it is at a terminal.
    let words: &[&str] = if cfg!(target_os = "macos") { &["-q", "/dev/null", program] } else { &["-qec", program, "/dev/null"] };
    let known = command.get_envs().filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned()))).collect::<Vec<_>>();
    let mut child = Command::new("/usr/bin/script").args(words).env_clear().envs(known).env("BROWSER", "/usr/bin/true").env("PATH", format!("{}:/usr/bin:/bin", world.dir.with_file_name("bin").display())).current_dir(dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut said = vec![];
    let mut some = [0; 1000];
    // It ends when there is nothing more to read, and answers only what was asked.
    while let Ok(size @ 1..) = out.read(&mut some) {
        said.extend(&some[..size]);
        if some[..size].ends_with(b"[Y/n] ") {
            child.stdin.as_mut().unwrap().write_all(answer.as_bytes()).unwrap();
        }
    }
    child.wait().unwrap();
    String::from_utf8(said).unwrap()
}

#[test]
fn one_word_is_enough_for_a_person() {
    // On some computers there is none, and then nobody has to be told anything.
    let world = World::on(&[("claude", "exit 1")], &[]);
    let chairs = world.dir.with_file_name("chairs");
    std::fs::create_dir(&chairs).unwrap();
    std::fs::write(chairs.join("oak.txt"), "One leg is missing.\n").unwrap();
    let said = type_knujia(&world, &chairs, "n\n");
    assert!(said.contains("Make this folder a project") && said.contains("Nothing has changed."), "{said}");
    assert!(!chairs.join(".knujia").exists());
    let said = type_knujia(&world, &chairs, "\n");
    assert!(said.contains("Done.") && said.contains("Your project is in the browser."), "{said}");
    assert!(chairs.join("AGENTS.md").exists());
    // The second time there is nothing left to ask.
    let said = type_knujia(&world, &chairs, "");
    assert!(said.starts_with("Your project is in the browser."), "{said}");
    let code = said.trim().rsplit_once(' ').unwrap().1;
    let (said, ok) = world.run_in("empty", &["login", &world.address, code]);
    assert!(ok, "{said}");
}

/// A folder with a Git repository, whose `origin` is a copy that everybody gets.
fn shared(world: &World, name: &str) -> (PathBuf, PathBuf) {
    let (dir, there) = (world.dir.with_file_name(name), world.dir.with_file_name(format!("{name}.git")));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "One\n").unwrap();
    git(&world.dir, &["init", "-q", "--bare", "-b", "main", there.to_str().unwrap()]);
    for words in ["init -q -b main", "config user.name Pat", "config user.email pat@example.org", "add .", "commit -q -m Begin", &format!("remote add origin ../{name}.git"), "push -q origin main"] {
        git(&dir, &words.split(' ').collect::<Vec<_>>());
    }
    (dir, there)
}

fn git(dir: &Path, words: &[&str]) -> String {
    let out = Command::new("/usr/bin/git").current_dir(dir).env("HOME", dir).env("GIT_CONFIG_NOSYSTEM", "1").args(words).output().unwrap();
    assert!(out.status.success(), "{words:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

#[test]
fn what_agents_finish_gets_to_github_if_its_person_says_yes() {
    let world = World::on(&[("claude", "exit 1")], &[]);
    let (dir, there) = shared(&world, "shop");
    let said = type_knujia(&world, &dir, "\n");
    assert!(said.contains("Make this folder a project") && said.contains("Keep your other copy up to date, too?") && said.contains("in your name"), "{said}");
    let out = world.command().current_dir(&dir).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(["start", "Two"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let desk = dir.join(".knujia/agents/claude");
    std::fs::write(desk.join("index.html"), "Two\n").unwrap();
    let out = world.command().current_dir(&desk).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(["land", "Two", "One was not enough."]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    wait_for("the copy", || git(&there, &["show", "main:index.html"]) == "Two");
    let newest = git(&there, &["log", "-1", "--format=%an <%ae>%n%B", "main"]);
    assert!(newest.starts_with("Pat <pat@example.org>\nTwo") && newest.contains("Co-authored-by: claude"), "{newest}");
    // It has been asked, and answered.
    assert!(!type_knujia(&world, &dir, "").contains("[Y/n]"));
}

#[test]
fn whoever_keeps_github_to_themselves_is_asked_only_once() {
    let world = World::with(&[]);
    let (dir, there) = shared(&world, "shop");
    let (said, ok) = world.run_in("shop", &["init", "--yes", "--hub", &world.address]);
    assert!(ok && said.contains("nothing new gets to your other copy") && said.contains("type knujia"), "{said}");
    let before = git(&there, &["for-each-ref"]);
    // A slip and somebody who leaves are no answer. The second is what Ctrl-D sends.
    for answer in ["ok\n", "\u{4}"] {
        let said = type_knujia(&world, &dir, answer);
        assert!(said.contains("up to date, too?") && !said.contains("in your name"), "{said}");
    }
    let said = type_knujia(&world, &dir, "n\n");
    assert!(said.contains("Keep your other copy up to date, too?") && !said.contains("in your name"), "{said}");
    assert!(!type_knujia(&world, &dir, "\n").contains("up to date"));
    assert_eq!(git(&there, &["for-each-ref"]), before);
}

#[test]
fn a_program_that_comes_later_is_told_with_the_same_word() {
    let world = World::with(&[]);
    world.ok(&["disconnect"]);
    let bin = world.dir.with_file_name("bin");
    std::fs::write(bin.join("codex"), "").unwrap();
    std::fs::write(world.dir.join("notes.txt"), "Mine.\n").unwrap();
    let said = type_knujia(&world, &world.dir, "\n");
    assert!(said.contains("Codex") && said.contains("about this project?") && said.contains("say yes"), "{said}");
    assert!(!said.contains("land"), "a person has nothing to do with that: {said}");
    assert!(world.dir.join(".codex/config.toml").exists());
    let said = type_knujia(&world, &world.dir, "");
    assert!(said.starts_with("Your project is in the browser."), "{said}");
}

#[test]
fn whoever_connects_has_it_on_trunk_and_nothing_else() {
    let world = World::with(&[("a.txt", "one\n")]);
    let on_trunk = |path: &str, text: &str| world.run(None, &["show", path, "--at", "trunk"], "").0.contains(text);
    let is_told = || on_trunk("AGENTS.md", "versioned with Knujia");
    let said = world.ok(&["connect"]);
    assert!(said.contains("landed: C") && is_told(), "{said}");
    let (said, ok) = world.run(Some("s1"), &["start", "One"], "");
    assert!(ok && world.desk("claude").join("AGENTS.md").exists(), "{said}");
    // There is nothing to do any more, and so nothing to land.
    let said = world.ok(&["connect"]);
    assert!(!said.contains("landed") && !said.contains("changed"), "{said}");
    let said = world.ok(&["disconnect"]);
    assert!(said.contains("landed: C") && !is_told(), "{said}");

    std::fs::write(world.dir.join("notes.txt"), "Mine.\n").unwrap();
    let said = world.ok(&["connect"]);
    assert!(said.contains("not landed: ") && said.contains("knujia land"), "{said}");
    assert!(world.dir.join("AGENTS.md").exists() && !is_told() && !on_trunk("notes.txt", "Mine."));
    world.ok(&["land", "Notes", "To remember them."]);
    assert!(is_told() && on_trunk("notes.txt", "Mine."));
}

#[test]
fn a_persons_folder_gets_what_agents_land_and_keeps_what_the_person_has_edited() {
    let world = World::with(&[("a.txt", "one\n"), ("b.txt", "one\n")]);
    let read = |path: &str| std::fs::read_to_string(world.dir.join(path)).unwrap();
    std::fs::write(world.dir.join("a.txt"), "The person was here.\n").unwrap();
    let (said, ok) = world.run(Some("s1"), &["start", "Two"], "");
    assert!(ok, "{said}");
    std::fs::write(world.desk("claude").join("b.txt"), "two\n").unwrap();
    let (said, ok) = world.run(Some("s1"), &["land", "Two", "One wasn't enough."], "");
    assert!(ok && said.contains("landed: C"), "{said}");
    // Nobody types anything in the folder.
    wait_for("what has landed", || read("b.txt") == "two\n");
    assert_eq!(read("a.txt"), "The person was here.\n");
}

#[test]
fn git_sees_nothing_of_ours_also_when_it_comes_later() {
    let world = World::with(&[("a.txt", "one\n")]);
    world.agent("ada").start("Look");
    let git = |words: &str| {
        let out = Command::new("/usr/bin/git").current_dir(&world.dir).env("HOME", &world.dir).args(words.split(' ')).output().unwrap();
        assert!(out.status.success(), "{words}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    git("init -q");
    git("add -A");
    let seen = git("ls-files");
    assert!(seen.contains("a.txt") && !seen.contains(".knujia"), "{seen}");
}

#[test]
fn whoever_asks_for_help_gets_it_and_starts_nothing() {
    let world = World::with(&[]);
    for (word, begins) in [("mcp", "Knujia: "), ("hook", "Knujia: "), ("serve", "knujia serve\n"), ("stop", "knujia stop\n")] {
        assert!(world.ok(&[word, "--help"]).starts_with(begins), "{word}");
    }
    assert_eq!(world.has_ended(), None);
}

#[test]
fn the_folder_of_everything_does_not_become_a_project() {
    let world = World::with(&[]);
    let home = world.dir.with_file_name("");
    let said = type_knujia(&world, &home, "y\n");
    assert!(said.contains("cd <folder>") && !said.contains("[Y/n]"), "{said}");
    assert!(!home.join(".knujia").exists());
}

/// Opens a page as a browser does, with this cookie.
fn get(world: &World, address: &str, cookie: &str) -> String {
    let host = world.address.strip_prefix("http://").unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    write!(stream, "GET {address} HTTP/1.1\r\nhost: {host}\r\ncookie: {cookie}\r\nconnection: close\r\n\r\n").unwrap();
    let mut answer = vec![];
    stream.read_to_end(&mut answer).unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn the_link_opens_the_website_once() {
    let world = World::with(&[]);
    let said = world.ok(&["open", "--print"]);
    let link = said.trim().rsplit_once(&world.address).unwrap().1;
    let answer = get(&world, link, "");
    let cookie = answer.lines().find_map(|line| line.strip_prefix("set-cookie: ")?.split(';').next()).unwrap_or_else(|| panic!("{answer}"));
    let page = get(&world, "/p/p", cookie);
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("<html"), "{page}");
    assert!(!get(&world, link, "").contains("set-cookie"));
    assert_ne!(get(&world, "/p/p", "").lines().next(), page.lines().next());
}

#[test]
fn nobody_else_can_read_the_link_on_its_way_to_the_browser() {
    let world = World::with(&[]);
    let browser = world.dir.with_file_name("browser");
    std::os::unix::fs::symlink(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/it/program.sh"), &browser).unwrap();
    std::fs::write(world.dir.with_file_name("browser.sh"), "echo \"$@\" > \"$0.words\"; cat \"$1\" > \"$0.page\"").unwrap();
    let out = world.command().env("BROWSER", &browser).arg("open").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let [words, page] = ["words", "page"].map(|name| std::fs::read_to_string(browser.with_extension(name)).unwrap());
    let link = page.split_once("url=").unwrap().1.split_once('"').unwrap().0;
    assert!(!words.contains(&world.address), "{words}");
    assert!(get(&world, link.strip_prefix(&world.address).unwrap(), "").contains("set-cookie"), "{page}");
    assert_eq!(std::fs::metadata(words.trim()).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_file_that_cannot_be_read_stops_everything_before_it_begins() {
    let world = World::with(&[]);
    let dir = world.dir.with_file_name("latin");
    std::fs::create_dir_all(&dir).unwrap();
    let text = b"Caf\xe9 rules\n";
    std::fs::write(dir.join("AGENTS.md"), text).unwrap();
    let (said, ok) = world.run_in("latin", &["init", "--yes", "--hub", &world.address]);
    assert!(!ok && said.contains("AGENTS.md") && said.contains("can't be read"), "{said}");
    assert_eq!(std::fs::read(dir.join("AGENTS.md")).unwrap(), text);
    assert!(!dir.join(".knujia").exists());
}

#[test]
fn a_project_is_ready_before_anybody_knows_if_its_tests_work() {
    let world = World::with(&[]);
    let dir = world.dir.with_file_name("old");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("Makefile"), "test:\n\tsleep 60\n").unwrap();
    for words in ["init -q", "add .", "-c user.name=Eve -c user.email=eve@example.com commit -q -m Begin"] {
        assert!(Command::new("/usr/bin/git").current_dir(&dir).env("HOME", &dir).args(words.split(' ')).status().unwrap().success());
    }
    let (said, ok) = world.run_in("old", &["init", "--yes", "--hub", &world.address]);
    assert!(ok && said.contains("make test"), "{said}");
    let (said, _) = world.run_in("old", &["show"]);
    assert!(said.contains("old as it was when it came to Knujia") && !said.contains("landing"), "{said}");
}
