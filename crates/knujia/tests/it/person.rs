//! A person at a terminal, who types one word.

use crate::knujia;
use crate::player::wait_for;
use crate::world::World;
use knujia_core::Hash;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Types `knujia`, and this answer to whatever it asks. No browser opens.
pub fn type_knujia(world: &World, dir: &Path, answer: &str) -> String {
    type_words(world, dir, &[], answer)
}

/// The same with more words, which have no spaces in them.
pub fn type_words(world: &World, dir: &Path, more: &[&str], answer: &str) -> String {
    let program = env!("CARGO_BIN_EXE_knujia");
    let command: Command = world.command();
    // Lets a program believe that it is at a terminal.
    let line = [&[program], more].concat();
    let whole = line.join(" ");
    let words = if cfg!(target_os = "macos") { [&["-q", "/dev/null"], &*line].concat() } else { vec!["-qec", &whole, "/dev/null"] };
    let known = command.get_envs().filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned()))).collect::<Vec<_>>();
    let mut child = Command::new("/usr/bin/script").args(words).env_clear().envs(known).env("BROWSER", "/usr/bin/true").env("PATH", format!("{}:/usr/bin:/bin", world.dir.with_file_name("bin").display())).current_dir(dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut said = vec![];
    let mut some = [0; 1000];
    // It ends when there is nothing more to read, and answers only what was asked.
    while let Ok(size @ 1..) = out.read(&mut some) {
        said.extend(&some[..size]);
        if some[..size].to_ascii_lowercase().ends_with(b"[y/n] ") || said.ends_with(b"Which one? ") {
            child.stdin.as_mut().unwrap().write_all(answer.as_bytes()).unwrap();
        }
    }
    child.wait().unwrap();
    String::from_utf8(said).unwrap()
}

#[test]
fn one_word_is_enough_for_a_person() {
    // On some computers there is none, and then nobody has to be told anything.
    let world = World::on(&["claude"], &[]);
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
    let (said, ok) = world.run(None, &["login", &world.address], code);
    assert!(ok, "{said}");
}

#[test]
fn a_project_that_was_only_half_made_is_finished_with_the_same_word() {
    let world = World::on(&["claude"], &[]);
    let config = |dir: &Path| dir.join(".knujia/config.json");
    let unfinished = |dir: &Path| world.home().join("unfinished").join(&Hash::of(dir.as_os_str().as_encoded_bytes()).to_string()[..16]);
    std::fs::create_dir_all(world.home().join("unfinished")).unwrap();
    // Interrupted before the hub knew of it, before the folder did, before its history came, and after.
    for (n, name) in ["one", "two", "three", "four"].into_iter().enumerate() {
        let (dir, _) = shared(&world, name);
        if n > 0 {
            let (said, ok) = world.run_in(name, &["init", "--hub", &world.address]);
            assert!(ok, "{said}");
        }
        if n == 1 {
            std::fs::remove_file(config(&dir)).unwrap();
        }
        if n == 2 {
            // The hub has an empty one.
            let settings = std::fs::read_to_string(config(&dir)).unwrap().replace("\"three\"", "\"three-b\"");
            std::fs::write(config(&dir), settings).unwrap();
        }
        std::fs::write(unfinished(&dir), if n == 2 { "three-b" } else { name }).unwrap();
        let said = type_knujia(&world, &dir, "n\n");
        assert!(!said.contains("Make this folder a project") && said.contains("Your project is in the browser."), "{name}: {said}");
        assert!(!unfinished(&dir).exists(), "{name}");
        for (change, what) in [("C2", "Begin"), ("C3", "as it was when it came")] {
            let (said, _) = world.run_in(name, &["show", change]);
            assert!(said.contains(what), "{name}: {said}");
        }
        assert!(!type_knujia(&world, &dir, "n\n").contains("[Y/n]"), "{name}");
    }
}

/// Whoever clones a repository gets all that is in it, also a .knujia that says it is their folder of a project of theirs.
#[test]
fn a_folder_that_somebody_else_has_made_belongs_to_no_project() {
    let world = World::with(&[("a.txt", "mine\n")]);
    let says = |own: &Path, mark: Value| std::fs::write(own.join("config.json"), json!({ "hub": world.address, "project": "p", "mark": mark }).to_string()).unwrap();
    let theirs: [(&str, &dyn Fn(&Path)); 5] = [
        ("without-a-mark", &|own| says(own, "".into())),
        ("with-another", &|own| says(own, "0".repeat(64).into())),
        ("half-made", &|own| { says(own, "".into()); std::fs::write(own.join("unfinished"), "p").unwrap() }),
        ("with-a-link", &|own| symlink("../../p/.knujia/config.json", own.join("config.json")).unwrap()),
        ("which-is-one", &|own| { std::fs::remove_dir(own).unwrap(); symlink("../p/.knujia", own).unwrap() }),
    ];
    for (name, make) in theirs {
        let dir = world.dir.with_file_name(name);
        std::fs::create_dir_all(dir.join(".knujia")).unwrap();
        std::fs::write(dir.join("a.txt"), "theirs\n").unwrap();
        make(&dir.join(".knujia"));
        // Also on a computer that has never connected any.
        for (said, ok) in [world.run_in(name, &["show"]), knujia(&dir, &["show"], "")] {
            assert!(!ok && said.contains("isn't connected to Knujia"), "{name}: {said}");
        }
        let said = type_knujia(&world, &dir, "n\n");
        assert!(said.contains("Make this folder a project") && said.contains("Nothing has changed."), "{name}: {said}");
        if name != "which-is-one" {
            // Nor does what says that it is the directory of an agent.
            let eves = dir.join(".knujia/agents/eve");
            std::fs::create_dir_all(eves.join(".knujia")).unwrap();
            make(&eves.join(".knujia"));
            let (said, ok) = world.run_in(&format!("{name}/.knujia/agents/eve"), &["save"]);
            assert!(!ok && said.contains("isn't connected to Knujia"), "{name}: {said}");
        }
    }
    // This computer looks after none of them.
    assert_eq!(std::fs::read_dir(world.home().join("places")).unwrap().count(), 1);
    let (said, ok) = world.run_in("half-made", &["init", "--hub", &world.address]);
    assert!(ok && said.contains("project: half-made"), "{said}");
    assert_eq!(world.trunk()["a.txt"], "mine\n");
}

#[test]
fn a_folder_is_still_ones_own_after_a_move_and_if_it_is_from_before_there_were_marks() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (file, moved) = (world.dir.join(".knujia/config.json"), world.dir.with_file_name("moved"));
    let config = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
    world.kill();
    std::fs::remove_file(world.home().join("mark.json")).unwrap();
    let mut old = config();
    old.as_object_mut().unwrap().remove("mark").unwrap();
    std::fs::write(&file, old.to_string()).unwrap();
    let never_used = world.dir.with_file_name("never-used");
    std::fs::create_dir_all(never_used.join(".knujia")).unwrap();
    std::fs::copy(&file, never_used.join(".knujia/config.json")).unwrap();
    world.serve("");
    world.ok(&["show"]);
    assert!(config()["mark"].is_string());
    assert!(!world.run_in("never-used", &["show"]).1);
    std::fs::rename(&world.dir, &moved).unwrap();
    let (said, ok) = world.run_in("moved", &["show"]);
    std::fs::rename(&moved, &world.dir).unwrap();
    assert!(ok, "{said}");
}

/// What Git uses to get to another computer. Here that is this one.
const WAY: &str = "sh -c 'eval \"$1\"'";

/// A folder with a Git repository, whose `origin` is a copy that everybody gets, on another computer.
pub fn shared(world: &World, name: &str) -> (PathBuf, PathBuf) {
    let (dir, there) = (world.dir.with_file_name(name), world.dir.with_file_name(format!("{name}.git")));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "One\n").unwrap();
    // For the person and for the hub.
    for home in [&world.dir, world.home().parent().unwrap()] {
        std::fs::write(home.join(".gitconfig"), format!("[core]\n\tsshCommand = {WAY:?}\n[ssh]\n\tvariant = simple\n")).unwrap();
    }
    git(&world.dir, &["init", "-q", "--bare", "-b", "main", there.to_str().unwrap()]);
    for words in ["init -q -b main", "config user.name Pat", "config user.email pat@example.org", "add .", "commit -q -m Begin", &format!("remote add origin git@example.org:{}", there.display()), "push -q origin main"] {
        git(&dir, &words.split(' ').collect::<Vec<_>>());
    }
    (dir, there)
}

pub fn git(dir: &Path, words: &[&str]) -> String {
    let out = Command::new("/usr/bin/git").current_dir(dir).env("HOME", dir).envs([("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_SSH_COMMAND", WAY), ("GIT_SSH_VARIANT", "simple")]).args(words).output().unwrap();
    assert!(out.status.success(), "{words:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

#[test]
fn what_agents_finish_gets_to_github_if_its_person_says_yes() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    let said = type_knujia(&world, &dir, "\n");
    assert!(said.contains("Make this folder a project") && said.contains("Keep example.org up to date, too?") && said.contains("in your name"), "{said}");
    let out = world.command().current_dir(&dir).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(["start", "Two"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let desk = dir.join(".knujia/agents/Chili");
    std::fs::write(desk.join("index.html"), "Two\n").unwrap();
    let out = world.command().current_dir(&desk).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", "s1").args(["land", "Two", "One was not enough."]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    wait_for("the copy", || git(&there, &["show", "main:index.html"]) == "Two");
    let newest = git(&there, &["log", "-1", "--format=%an <%ae>%n%B", "main"]);
    assert!(newest.starts_with("Pat <pat@example.org>\nTwo") && newest.contains("Co-authored-by: Chili"), "{newest}");
    // It has been asked, and answered.
    assert!(!type_knujia(&world, &dir, "").contains("[Y/n]"));
}

#[test]
fn whose_git_changes_line_endings_changes_no_line_for_the_others() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    let write = |path: &str, text: &str| std::fs::write(dir.join(path), text).unwrap();
    write(".gitattributes", "*.bat text eol=crlf\n*.raw -text\n");
    write("run.bat", "one\r\ntwo\r\n");
    write("edited.bat", "one\r\ntwo\r\n");
    write("as-it-is.raw", "one\r\ntwo\r\n");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "For Windows"]);
    git(&dir, &["push", "-q", "origin", "main"]);
    let before = git(&there, &["rev-parse", "main"]);
    write("edited.bat", "one\r\nthree\r\n");
    write("new.bat", "one\r\n");
    let said = type_knujia(&world, &dir, "\n");
    assert!(said.contains("up to date, too?") && said.contains("now in this folder too: new.bat, edited.bat, run.bat"), "{said}");
    wait_for("the copy", || git(&there, &["rev-parse", "main"]) != before);
    assert_eq!(git(&there, &["diff", "--numstat", &before, "main", "--", "*.bat", "*.raw"]), "1\t1\tedited.bat\n1\t0\tnew.bat");
    assert_eq!(git(&dir, &["diff", "--numstat", "--", "run.bat", "as-it-is.raw"]), "");
    assert_eq!(std::fs::read(dir.join("as-it-is.raw")).unwrap(), b"one\r\ntwo\r\n");
}

#[test]
fn whoever_keeps_github_to_themselves_is_asked_only_once() {
    let world = World::with(&[]);
    let (dir, there) = shared(&world, "shop");
    let (said, ok) = world.run_in("shop", &["init", "--yes", "--hub", &world.address]);
    assert!(ok && said.contains("nothing new gets to example.org") && said.contains("type knujia"), "{said}");
    let before = git(&there, &["for-each-ref"]);
    // A slip and somebody who leaves are no answer. The second is what Ctrl-D sends.
    for answer in ["ok\n", "\u{4}"] {
        let said = type_knujia(&world, &dir, answer);
        assert!(said.contains("up to date, too?") && !said.contains("in your name"), "{said}");
    }
    let said = type_knujia(&world, &dir, "n\n");
    assert!(said.contains("Keep example.org up to date, too?") && !said.contains("in your name"), "{said}");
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
    assert!(!said.contains("land") && !said.contains("/hooks"), "a person has nothing to do with that: {said}");
    assert!(world.dir.join(".codex/config.toml").exists());
    let said = type_knujia(&world, &world.dir, "");
    assert!(said.starts_with("Your project is in the browser."), "{said}");
}

#[test]
fn agents_md_shows_how_to_land_without_our_tools() {
    let world = World::with(&[("a.txt", "one\n")]);
    world.ok(&["connect"]);
    let text = std::fs::read_to_string(world.dir.join("AGENTS.md")).unwrap();
    let line = text.split('`').find(|code| code.starts_with("land \"")).expect("the whole command");
    let words: Vec<&str> = line.split('"').map(str::trim).filter(|word| !word.is_empty()).collect();
    assert_eq!(words.len(), 3, "{line}");
    let (said, ok) = world.run(Some("s1"), &["start", "Two"], "");
    assert!(ok, "{said}");
    std::fs::write(world.desk("Chili").join("a.txt"), "two\n").unwrap();
    let (said, ok) = world.run(Some("s1"), &words, "");
    assert!(ok && said.contains("landed: C"), "{said}");
}

#[test]
fn whoever_connects_has_it_on_trunk_and_nothing_else() {
    let world = World::with(&[("a.txt", "one\n")]);
    let on_trunk = |path: &str, text: &str| world.run(None, &["show", path, "--at", "trunk"], "").0.contains(text);
    let is_told = || on_trunk("AGENTS.md", "versioned with Knujia");
    let said = world.ok(&["connect"]);
    assert!(said.contains("landed: C") && is_told(), "{said}");
    let (said, ok) = world.run(Some("s1"), &["start", "One"], "");
    assert!(ok && world.desk("Chili").join("AGENTS.md").exists(), "{said}");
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
    std::fs::write(world.desk("Chili").join("b.txt"), "two\n").unwrap();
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
pub fn get(world: &World, address: &str, cookie: &str) -> String {
    browse(world, &format!("GET {address}"), &format!("cookie: {cookie}\r\n"), "")
}

/// Sends a form as the website does, which has this token of the hub of this test.
pub fn send(world: &World, address: &str, token: &str, form: &str) -> String {
    browse(world, &format!("POST {address}"), &format!("authorization: Bearer {token}\r\ncontent-type: application/x-www-form-urlencoded\r\n"), form)
}

/// What a browser has after the link that signs in: the cookie and the token.
pub fn sign_in(world: &World) -> (String, String) {
    let said = world.ok(&["open", "--print"]);
    let answer = get(world, said.trim().rsplit_once(&world.address).unwrap().1, "");
    let cookie = answer.lines().find_map(|line| line.strip_prefix("set-cookie: ")?.split(';').next()).unwrap();
    (cookie.into(), answer.split_once("localStorage.knujia=\"").unwrap().1.split_once('"').unwrap().0.into())
}

fn browse(world: &World, what: &str, headers: &str, body: &str) -> String {
    let host = world.address.strip_prefix("http://").unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    write!(stream, "{what} HTTP/1.1\r\nhost: {host}\r\naccept: text/html\r\n{headers}connection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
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
    let page = get(&world, "/ann/p", cookie);
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("<html"), "{page}");
    assert!(!get(&world, link, "").contains("set-cookie"));
    assert_ne!(get(&world, "/ann/p", "").lines().next(), page.lines().next());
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

/// Every file and link in a folder, with its rights and what it holds, and what Git says about it. Without
/// what belongs to us.
fn state(dir: &Path) -> (BTreeMap<String, (u32, String)>, Vec<String>) {
    fn below(at: &Path, prefix: &str, out: &mut BTreeMap<String, (u32, String)>) {
        for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            let (path, full) = (format!("{prefix}{}", entry.file_name().to_str().unwrap()), entry.path());
            let meta = entry.metadata().unwrap();
            if meta.is_dir() && ![".git", ".knujia"].contains(&&*path) {
                below(&full, &format!("{path}/"), out);
            } else if meta.is_symlink() {
                out.insert(path, (0, std::fs::read_link(&full).unwrap().into_os_string().into_string().unwrap()));
            } else if meta.is_file() {
                let is_large = meta.len() > 1 << 20;
                out.insert(path, (meta.permissions().mode(), if is_large { meta.len().to_string() } else { std::fs::read_to_string(&full).unwrap() }));
            }
        }
    }
    let is_ours = |path: &str| ["AGENTS.md", "CLAUDE.md", ".mcp.json", ".claude/", ".agents/", ".codex/", ".knujia/"].iter().any(|ours| path.starts_with(ours));
    let mut files = BTreeMap::new();
    below(dir, "", &mut files);
    files.retain(|path, _| !is_ours(path));
    let out = Command::new("/usr/bin/git").current_dir(dir).env("HOME", dir).args(["status", "--porcelain", "-uall"]).output().unwrap();
    (files, String::from_utf8(out.stdout).unwrap().lines().filter(|line| !is_ours(&line[3..])).map(String::from).collect())
}

/// Makes a project of a folder, which must not change anything in it, and then lets an agent land
/// something.
fn stays_as_it_was(world: &World, dir: &Path, about: &str) {
    let name = dir.file_name().unwrap().to_str().unwrap();
    // It is always there, as `run_in` makes it.
    std::fs::write(dir.join("something"), "").unwrap();
    let before = state(dir);
    let (said, ok) = world.run_in(name, &["init", "--yes", "--hub", &world.address]);
    assert!(ok, "{about}: {said}");
    assert_eq!(state(dir), before, "{about}: {said}");
    let session = |words: &[&str]| {
        let out = world.command().current_dir(dir).env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", name).args(words).output().unwrap();
        assert!(out.status.success(), "{about}: {out:?}");
    };
    session(&["start", "Something new"]);
    let desk = dir.join(".knujia/agents/Chili");
    std::fs::write(desk.join("from-an-agent"), "new").unwrap();
    session(&["land", "Something new", "To see what the folder does."]);
    wait_for("what has landed", || dir.join("from-an-agent").exists());
    std::fs::remove_file(dir.join("from-an-agent")).unwrap();
    assert_eq!(state(dir), before, "{about}, after something landed");
}

pub fn commit(dir: &Path, what: &str) {
    git(dir, &["add", "-f", "."]);
    git(dir, &["-c", "user.name=Pat", "-c", "user.email=pat@example.org", "commit", "-q", "-m", what]);
}

/// A repository with one commit of these files.
fn committed(world: &World, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = world.dir.with_file_name(name);
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    files.iter().for_each(|(path, text)| write(&dir, path, text));
    commit(&dir, "Begin");
    dir
}

pub fn write(dir: &Path, path: &str, text: &str) {
    std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
    std::fs::write(dir.join(path), text).unwrap();
}

const KEY: &str = "-----BEGIN PRIVATE KEY-----\n";

#[test]
fn a_folder_that_becomes_a_project_stays_as_it_was() {
    let world = World::on(&["claude"], &[]);
    let names = ["a.txt", "gone.js", "web/gone.css", "all/one", "all/two", "file", "dir/a", "dir/b", "old.txt", "MM", "cached", "run.sh", ".env.local", "server.pem", "conf/local.json", "conf/gone.json", "grows"];
    let mut files = names.map(|name| (name, "committed\n")).to_vec();
    files.extend([(".gitignore", "conf/\n*.log\n"), ("server.pem", KEY), (".env", "PORT=3000\nHOST=here\n"), ("web/.env", "PORT=3000\n")]);
    let dir = committed(&world, "all-of-it", &files);
    std::os::unix::fs::symlink("a.txt", dir.join("link")).unwrap();
    commit(&dir, "A link");
    for path in ["gone.js", "web/gone.css", "file", ".env.local", "conf/gone.json", "link"] {
        std::fs::remove_file(dir.join(path)).unwrap();
    }
    for path in ["all", "dir"] {
        std::fs::remove_dir_all(dir.join(path)).unwrap();
    }
    std::fs::rename(dir.join("old.txt"), dir.join("new.txt")).unwrap();
    for path in ["a.txt", "MM", "AM", "AD", "file/now/a/directory", "dir", "conf/local.json", "link", "untracked", "x.log"] {
        write(&dir, path, "mine\n");
    }
    // A file with the same in it would count as a copy of it, and be sealed as well.
    write(&dir, ".env.new", "NEW=mine\n");
    git(&dir, &["add", "MM", "AM", "AD"]);
    git(&dir, &["rm", "-q", "--cached", "cached"]);
    std::fs::remove_file(dir.join("AD")).unwrap();
    ["MM", "AM"].iter().for_each(|path| write(&dir, path, "mine again\n"));
    write(&dir, "server.pem", &format!("{KEY}mine\n"));
    write(&dir, ".env", "PORT=3000\nHOST=mine\nKEY=mine\n");
    std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::File::create(dir.join("grows")).unwrap().set_len(knujia_core::objects::MAX_FILE + 1).unwrap();
    stays_as_it_was(&world, &dir, "all of it");
    let trunk = |path: &str| world.run_in("all-of-it", &["show", path, "--at", "trunk"]);
    // What Git has the project has, with what the person did to it since.
    for (path, holds) in [("a.txt", "mine\n"), (".env", "PORT=3000\nHOST=sealed\nKEY=sealed\n"), ("web/.env", "PORT=3000\n"), (".env.new", "NEW=sealed\n"), ("conf/local.json", "mine\n"), ("server.pem", &format!("{KEY}mine\n")), ("dir", "mine\n"), ("link", "mine\n"), ("MM", "mine again\n"), ("new.txt", "committed\n"), ("cached", "committed\n"), ("grows", "committed\n"), ("untracked", "mine\n"), ("file/now/a/directory", "mine\n")] {
        let (said, ok) = trunk(path);
        assert!(ok && holds.lines().all(|line| said.contains(line)) && (!holds.contains("sealed") || !said.contains("mine")), "{path}: {said}");
    }
    for path in ["gone.js", "web/gone.css", "all/one", "dir/a", "old.txt", "AD", ".env.local", "conf/gone.json", "x.log"] {
        let (said, ok) = trunk(path);
        // It says where else the word is.
        assert!(!ok || said.starts_with("gone: ") || said.starts_with("found:"), "{path}: {said}");
    }
}

#[test]
fn a_merge_that_is_half_done_stays_half_done() {
    let world = World::on(&["claude"], &[]);
    let dir = committed(&world, "merging", &[("a.txt", "one\n"), ("b.txt", "one\n"), ("c.txt", "one\n")]);
    for (branch, text) in [("feature", "two\n"), ("main", "three\n")] {
        git(&dir, &["checkout", "-q", "-B", branch]);
        write(&dir, "a.txt", text);
        write(&dir, &format!("only-{branch}"), text);
        commit(&dir, branch);
        git(&dir, &["checkout", "-q", "--detach", "HEAD~1"]);
    }
    git(&dir, &["checkout", "-q", "feature"]);
    let out = Command::new("/usr/bin/git").current_dir(&dir).env("HOME", &dir).args(["-c", "user.name=Pat", "-c", "user.email=pat@example.org", "merge", "main"]).output().unwrap();
    assert!(!out.status.success());
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    assert!(std::fs::read_to_string(dir.join("a.txt")).unwrap().contains("<<<<<<<"));
    stays_as_it_was(&world, &dir, "a merge");
    assert!(dir.join(".git/MERGE_HEAD").exists());
}

#[test]
fn a_folder_on_no_branch_stays_there() {
    let world = World::on(&["claude"], &[]);
    let dir = committed(&world, "detached", &[("a.txt", "one\n"), ("b.txt", "one\n")]);
    write(&dir, "a.txt", "two\n");
    commit(&dir, "Two");
    git(&dir, &["checkout", "-q", "--detach", "HEAD~1"]);
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    stays_as_it_was(&world, &dir, "a detached head");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
}

/// Few names, so that files, directories, links, secrets and what is ignored swap places.
#[test]
fn whatever_the_person_did_before_is_still_there() {
    let world = World::on(&["claude"], &[]);
    let from = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
    let range = std::env::var("KNUJIA_SEEDS").ok().map(|seeds| seeds.split('-').map(|seed| seed.parse().unwrap()).collect::<Vec<u64>>());
    let seeds = range.map_or(from..from + 2, |range| range[0]..range[1]);
    for seed in seeds {
        let mut state = seed;
        let mut below = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let dir = committed(&world, &format!("seed-{seed}"), &[(".gitignore", "*.log\n/out\n"), ("a", "a\n")]);
        for round in 0..3 {
            for _ in 0..25 {
                let mut path = vec![];
                for depth in 0..3 {
                    path.push(["a", "B", "c.log", "out", ".env", "k.pem", "ü"][below(7) as usize]);
                    if depth == 2 || below(2) == 0 { break }
                }
                let at = dir.join(path.join("/"));
                if below(3) == 0 {
                    _ = std::fs::remove_file(&at).or_else(|_| std::fs::remove_dir_all(&at));
                    continue;
                }
                // What is in the way goes.
                let mut above = dir.clone();
                for part in &path {
                    above.push(part);
                    if above != at && !above.is_symlink() && above.is_dir() { continue }
                    _ = std::fs::remove_file(&above).or_else(|_| std::fs::remove_dir_all(&above));
                }
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                match below(8) {
                    0 => std::os::unix::fs::symlink("a", &at).unwrap(),
                    n => std::fs::write(&at, format!("{}{}\n", if n < 3 { KEY } else { "" }, below(4))).unwrap(),
                }
                if below(5) == 0 && !at.is_symlink() {
                    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
                }
            }
            match round {
                0 => { git(&dir, &["add", "-f", "."]); git(&dir, &["-c", "user.name=Pat", "-c", "user.email=pat@example.org", "commit", "-q", "--allow-empty", "-m", "More"]); }
                1 => _ = git(&dir, &["add", "."]),
                _ => {}
            }
        }
        stays_as_it_was(&world, &dir, &format!("KNUJIA_SEEDS={seed}-{}", seed + 1));
    }
}

#[test]
fn nothing_lands_over_a_file_that_only_the_person_has() {
    let world = World::with(&[(".gitignore", "local.txt\nbuild\n"), ("local.txt", "mine\n"), ("build/out", "mine\n"), (".env", "mine\n"), ("a.txt", "one\n")]);
    let read = |path: &str| std::fs::read_to_string(world.dir.join(path)).unwrap();
    let agent = |words: &[&str]| {
        let (said, ok) = world.run(Some("s1"), words, "");
        assert!(ok, "{words:?}: {said}");
    };
    let mut said = String::new();
    for text in ["theirs\n", "theirs again\n"] {
        agent(&["start", "Share it"]);
        let desk = world.desk("Chili");
        // They may have a copy of the person's.
        _ = std::fs::remove_dir_all(desk.join("build"));
        [(".gitignore", ""), ("local.txt", text), ("build", text), ("a.txt", text)].iter().for_each(|(path, text)| std::fs::write(desk.join(path), text).unwrap());
        agent(&["land", "Share it", "Everybody needs it."]);
        wait_for("what has landed", || read("a.txt") == text);
        assert_eq!([read("local.txt"), read("build/out"), read(".env")], ["mine\n"; 3]);
        let shown = world.ok(&["show", "local.txt", "--at", "trunk"]);
        assert!(shown.contains(text.trim()));
        said += &shown;
    }
    // It says so once, and theirs is no edit.
    for path in ["local.txt", "build"] {
        assert_eq!(said.matches(&format!("{path}: stays as it is on this computer")).count(), 1, "{said}");
    }
    let mine = world.ok(&["show", "me"]);
    assert!(!mine.contains("local.txt") && !mine.contains("build"), "{mine}");
}

#[test]
fn a_folder_without_git_stays_as_it_was_also_when_programs_are_told_and_untold() {
    let world = World::on(&["claude"], &[]);
    let dir = world.dir.with_file_name("plain");
    for (path, text) in [(".env", "mine\n"), ("conf/server.pem", KEY), (".gitignore", "*.log\n"), ("x.log", "mine\n"), ("a/b/c", "mine\n"), ("node_modules/x/y", "mine\n")] {
        write(&dir, path, text);
    }
    std::os::unix::fs::symlink("/nowhere", dir.join("link")).unwrap();
    std::fs::File::create(dir.join("large")).unwrap().set_len(knujia_core::objects::MAX_FILE + 1).unwrap();
    stays_as_it_was(&world, &dir, "without Git");
    let before = state(&dir);
    std::fs::remove_file(dir.join("a/b/c")).unwrap();
    let after = state(&dir);
    assert_ne!(after, before);
    for word in ["disconnect", "connect"] {
        let (said, ok) = world.run_in("plain", &[word]);
        assert!(ok, "{word}: {said}");
        assert_eq!(state(&dir), after, "{word}: {said}");
    }
}

#[test]
fn what_git_left_out_on_purpose_is_not_taken_for_deleted() {
    let world = World::on(&["claude"], &[]);
    let from = committed(&world, "whole", &[("a.txt", "one\n"), ("web/b.txt", "one\n"), ("app/c.txt", "one\n")]);
    write(&from, "a.txt", "two\n");
    commit(&from, "Two");
    // Without the contents of the past, and only a part of the files.
    git(&from, &["config", "uploadpack.allowFilter", "true"]);
    let dir = from.with_file_name("part");
    git(&world.dir, &["clone", "-q", "--filter=blob:none", "--sparse", &format!("file://{}", from.display()), dir.to_str().unwrap()]);
    git(&dir, &["sparse-checkout", "set", "app"]);
    write(&dir, "something", "");
    let before = state(&dir);
    let (said, ok) = world.run_in("part", &["init", "--yes", "--hub", &world.address]);
    assert!(!ok && said.contains("such as web/b.txt") && said.contains("git sparse-checkout disable"), "{said}");
    assert!(state(&dir) == before && !dir.join(".knujia").exists() && !dir.join("AGENTS.md").exists());
    // What it says to do is enough. What the person deletes themselves is another thing.
    git(&dir, &["sparse-checkout", "disable"]);
    std::fs::remove_file(dir.join("app/c.txt")).unwrap();
    stays_as_it_was(&world, &dir, "a partial clone");
    let trunk = |path: &str, at: &str| world.run_in("part", &["show", path, "--at", at]).0;
    assert!(trunk("web/b.txt", "trunk").contains("one") && trunk("app/c.txt", "trunk").starts_with("gone: "));
    assert!(trunk("a.txt", "C2").contains("one") && trunk("a.txt", "trunk").contains("two"));
}

#[test]
fn whoever_makes_a_project_hears_which_files_it_cannot_hold() {
    let world = World::on(&["claude"], &[]);
    for name in ["from-git", "all-in-git"] {
        committed(&world, name, &[("a.txt", "1\n"), ("back\\slash", "2\n")]);
    }
    write(&world.dir.with_file_name("without"), "back\\slash", "2\n");
    // Without --yes there is nothing to land after the import.
    for (name, yes) in [("from-git", true), ("all-in-git", false), ("without", true)] {
        let words = [&["init", "--hub", &world.address][..], if yes { &["--yes"] } else { &[] }].concat();
        let (said, ok) = world.run_in(name, &words);
        assert!(ok && said.matches("back\\slash: contains a control character or backslash").count() == 1, "{name}: {said}");
    }
}

#[test]
fn what_git_has_instead_of_a_file_is_never_replaced_elsewhere() {
    let world = World::on(&["claude"], &[]);
    let lib = committed(&world, "lib", &[("lib.c", "int x;\n")]);
    for name in ["submodule", "filter"] {
        let (dir, there) = shared(&world, name);
        if name == "submodule" {
            git(&dir, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", lib.to_str().unwrap(), "lib"]);
        } else {
            git(&dir, &["config", "filter.lfs.clean", "echo pointer"]);
            write(&dir, ".gitattributes", "*.big filter=lfs\n");
            write(&dir, "x.big", "the real one\n");
        }
        commit(&dir, name);
        git(&dir, &["push", "-q", "origin", "main"]);
        let before = (state(&dir), git(&there, &["rev-parse", "main"]));
        let said = type_knujia(&world, &dir, "\n");
        assert!(said.contains("Your project is in the browser.") && !said.contains("up to date, too?"), "{name}: {said}");
        assert_eq!((state(&dir), git(&there, &["rev-parse", "main"])), before, "{name}");
        let (file, holds) = if name == "submodule" { ("lib/lib.c", "int x;") } else { ("x.big", "the real one") };
        assert!(world.run_in(name, &["show", file, "--at", "trunk"]).0.contains(holds), "{name}: agents need what is really there");
    }
}
