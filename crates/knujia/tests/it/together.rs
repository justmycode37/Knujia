//! Two people on two computers and a hub on the internet, which only knows them by what they send.

use crate::person::type_knujia;
use crate::player::wait_for;
use crate::world::{World, finish, free_port, listen};
use crate::{command, hints};
use knujia_client::local::is_there;
use knujia_hub::Hub;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Child;

const SECRET: &str = "0123456789abcdef0123456789abcdef";

/// A hub for everybody, on a computer where nobody works.
struct Public {
    root: tempfile::TempDir,
    /// Where what stands in front of it is.
    address: String,
    /// Its own port.
    behind: u16,
    hub: Child,
    _ports: [UdpSocket; 2],
}

/// Passes on what somebody sends, with the secret in each request.
fn pass_on(near: TcpStream, port: u16) -> std::io::Result<()> {
    let far = TcpStream::connect(("127.0.0.1", port))?;
    let (mut back, mut to) = (far.try_clone()?, near.try_clone()?);
    std::thread::spawn(move || (std::io::copy(&mut back, &mut to), to.shutdown(Shutdown::Both)));
    let (mut from, mut far) = (BufReader::new(near), far);
    loop {
        let (mut head, mut size) = (String::new(), 0);
        while !head.ends_with("\r\n\r\n") {
            let begin = head.len();
            if from.read_line(&mut head)? == 0 {
                return far.shutdown(Shutdown::Both);
            }
            size = head[begin..].strip_prefix("content-length: ").and_then(|size| size.trim().parse().ok()).unwrap_or(size);
        }
        write!(far, "{}knujia-front: {SECRET}\r\n\r\n", head.strip_suffix("\r\n").unwrap())?;
        std::io::copy(&mut (&mut from).take(size), &mut far)?;
    }
}

impl Public {
    fn new() -> Public {
        let root = tempfile::tempdir().unwrap();
        let ((port, first), (behind, second)) = (free_port(), free_port());
        let address = format!("http://localhost:{port}");
        fs::write(root.path().join("front"), SECRET).unwrap();
        let door = listen(port);
        std::thread::spawn(move || door.incoming().map_while(Result::ok).for_each(|near| _ = std::thread::spawn(move || pass_on(near, behind))));
        let hub = Public::serve(root.path(), &address, behind);
        Public { root, address, behind, hub, _ports: [first, second] }
    }

    fn serve(root: &Path, address: &str, behind: u16) -> Child {
        let log = File::create(root.join("log")).unwrap();
        let mut hub = command(root).args(["serve", "--port", &behind.to_string(), "--public", address, "--front", "front"]).stderr(log).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(hub.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains("The hub is at"), "{line}");
        hub
    }

    /// What its only project runs from now on. That takes a passkey, and here is none, so the hub stops for it.
    fn checks(&mut self, run: &str) {
        self.hub.kill().unwrap();
        self.hub.wait().unwrap();
        let hub = Hub::open(&self.root.path().join("home")).unwrap();
        let project = hub.project(&hub.projects().unwrap()[0]).unwrap();
        project.set_policy(serde_json::from_value(json!({ "checks": [{ "name": "there", "run": run }] })).unwrap()).unwrap();
        drop((project, hub));
        self.hub = Public::serve(self.root.path(), &self.address, self.behind);
    }

    /// What it says to whoever has set it up.
    fn first(&self) -> String {
        let log = fs::read_to_string(self.root.path().join("log")).unwrap();
        log.split_whitespace().find(|word| word.contains("/join/")).unwrap_or_else(|| panic!("{log}")).into()
    }
}

impl Drop for Public {
    fn drop(&mut self) {
        self.hub.kill().unwrap();
        self.hub.wait().unwrap();
    }
}

/// Types something in a directory, such as the one where all projects of a person are.
fn types(world: &World, dir: &Path, words: &[&str], input: &str) -> (String, bool) {
    let (said, ok) = finish(world.command().current_dir(dir).args(words), input);
    hints::check_text(&said);
    (said, ok)
}

fn link(said: &str) -> &str {
    said.split_whitespace().find(|word| word.contains("/join/")).unwrap_or_else(|| panic!("{said}"))
}

/// Ben has made the project on the hub, with this file.
fn ben(hub: &Public) -> World {
    let ben = World::empty();
    fs::write(ben.dir.join("a.txt"), "one\n").unwrap();
    let (said, ok) = types(&ben, &ben.dir, &["join", &hub.first(), "ben"], "");
    assert!(ok && said.contains(&hub.address), "{said}");
    ben.ok(&["init", "--hub", &hub.address]);
    ben
}

/// A keeper that has found it away once waits for this, and until then no folder follows trunk.
#[test]
fn a_hub_for_others_is_there_also_without_https() {
    let mut hub = Public::new();
    assert!(is_there(&hub.address));
    hub.hub.kill().unwrap();
    hub.hub.wait().unwrap();
    assert!(!is_there(&hub.address));
    hub.hub = Public::serve(hub.root.path(), &hub.address, hub.behind);
    assert!(is_there(&hub.address));
}

/// Otherwise a folder would be where nobody else sees it, or where others do, and its person finds out later.
#[test]
fn whoever_has_an_account_elsewhere_says_where_a_project_belongs() {
    let (hub, ben) = (Public::new(), World::empty());
    let (said, ok) = types(&ben, &ben.dir, &["join", &hub.first(), "ben"], "");
    assert!(ok && said.contains("In the folder of a project"), "{said}");
    let (said, ok) = ben.run(None, &["init", "my shop"], "");
    let places = [&hub.address, &ben.address].map(|hub| said.lines().any(|line| line.ends_with(&format!(": knujia init 'my shop' --hub {hub}"))));
    assert!(!ok && places == [true; 2] && !ben.dir.join(".knujia/config.json").exists(), "{said}");
    // Whoever sits there is asked, in the same question. A yes alone doesn't say where.
    let shop = ben.dir.with_file_name("shop");
    fs::create_dir(&shop).unwrap();
    let asked = type_knujia(&ben, &shop, "n\n");
    assert!(asked.contains(&format!("1  Yes, at {}", hub.address)) && asked.contains("Nothing has changed."), "{asked}");
    let asked = type_knujia(&ben, &shop, "y\n1\n");
    assert!(asked.matches("Which one?").count() > 1, "{asked}");
    let config: Value = serde_json::from_slice(&fs::read(shop.join(".knujia/config.json")).unwrap()).unwrap();
    assert_eq!(config["hub"], hub.address, "{asked}");
}

#[test]
fn from_a_link_to_the_same_project_on_two_computers() {
    let hub = Public::new();
    let (ben, ana) = (ben(&hub), World::empty());
    let kim = ben.agent("kim");
    kim.start("Look after a.txt");
    let said = ben.ok(&["invite"]);

    // Her agent gets the link, and asks for what only she knows.
    let above = ana.dir.parent().unwrap();
    let (asked, ok) = types(&ana, above, &["join", link(&said)], "");
    assert!(!ok && asked.contains("Which username") && asked.contains("knujia join http"), "{asked}");
    // Where nothing can be made, nothing is used up.
    let shut = above.join("shut");
    fs::create_dir(&shut).unwrap();
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o500)).unwrap();
    let (refused, ok) = types(&ana, &shut, &["join", link(&said), "ana"], "");
    assert!(!ok && refused.contains("No folder can be made in") && refused.contains("another folder"), "{refused}");
    fs::remove_dir(&shut).unwrap();
    let (came, ok) = types(&ana, above, &["join", link(&said), "ana"], "");
    assert!(ok && came.contains("ben/p") && came.contains(&format!("cd '{}'", ana.dir.display())), "{came}");
    assert_eq!(fs::read_to_string(ana.dir.join("a.txt")).unwrap(), "one\n");

    let opus = ana.agent("opus");
    opus.start("Two");
    opus.write("a.txt", "two\n");
    opus.land("Say two instead of one");
    wait_for("ben's folder", || ben.person().read("a.txt") == "two\n");
    let heard = kim.ok(&["show"]).to_string();
    assert!(heard.contains("Say two instead of one"), "{heard}");
    // And back.
    kim.ok(&["save"]);
    assert_eq!(kim.read("a.txt"), "two\n");
    kim.write("a.txt", "three\n");
    let landed = kim.land("Three");
    assert!(landed.get("landed").is_some(), "{landed}");
    wait_for("ana's folder", || ana.person().read("a.txt") == "three\n");

    // Whoever types it again has it already, also with the link that they have used, and nobody else gets in as her.
    let (again, ok) = types(&ana, above, &["join", link(&said), "ana"], "");
    assert!(ok && again.contains(ana.dir.to_str().unwrap()), "{again}");
    let (other, ok) = types(&ana, above, &["join", &ben_invites(&ben), "cid"], "");
    assert!(!ok && other.contains("This computer is ana's on this hub"), "{other}");
    // The site opens from everywhere.
    let (open, ok) = types(&ana, above, &["open", &hub.address, "--print"], "");
    assert!(ok && open.contains(&format!("{}/in/", hub.address)), "{open}");
    // And inside of it.
    let (again, ok) = types(&ana, &ana.dir, &["join", &ben_invites(&ben)], "");
    assert!(ok && again.contains(ana.dir.to_str().unwrap()) && !above.join("p-2").exists(), "{again}");
}

fn ben_invites(ben: &World) -> String {
    link(&ben.ok(&["invite"])).into()
}

/// Whoever has the hub chooses what the checks run.
#[test]
fn each_computer_asks_its_person_once_what_the_checks_may_run_and_again_when_that_changes() {
    let mut hub = Public::new();
    let (ben, ana) = (ben(&hub), World::empty());
    let (came, ok) = types(&ana, ana.dir.parent().unwrap(), &["join", &ben_invites(&ben), "ana"], "");
    assert!(ok, "{came}");
    let both = [(&ben, ben.agent("kim"), "ben.txt"), (&ana, ana.agent("opus"), "ana.txt")];
    for run in ["test -e a.txt", "test -s a.txt"] {
        hub.checks(run);
        for (world, agent, file) in &both {
            // It hears once what is in the way, with whatever it does next.
            let mut heard = agent.start(run).to_string();
            agent.write(file, run);
            heard += &agent.land(run).to_string();
            wait_for("the question", || {
                let is_asked = heard.contains("hasn't said yes yet");
                heard += &agent.ok(&["show"]).to_string();
                is_asked
            });
            let said = type_knujia(world, &world.dir, "n\n");
            assert!(said.contains(run) && said.contains("nothing of yours can land"), "{said}");
            assert_ne!(fs::read_to_string(ana.dir.join(file)).unwrap_or_default(), run, "it ran without a yes");
        }
        for (world, _, file) in &both {
            let said = type_knujia(world, &world.dir, "y\n");
            assert!(said.contains(run) && said.contains("Your yes is noted"), "{said}");
            wait_for(&format!("{file} after the yes to {run}"), || [&ben, &ana].iter().all(|world| fs::read_to_string(world.dir.join(file)).is_ok_and(|text| text == run)));
        }
        // That was it, also for whatever comes next.
        for (world, agent, file) in &both {
            agent.start("Once more");
            agent.write(file, "more");
            agent.land("Once more");
            wait_for(&format!("{file} once more, after {run}"), || fs::read_to_string(world.dir.join(file)).unwrap() == "more");
            let said = type_knujia(world, &world.dir, "n\n");
            assert!(!said.contains(run), "{said}");
        }
    }
}

/// As if nothing had been handed in on this computer for more than a week.
fn is_long_ago(world: &World) {
    let files = fs::read_dir(world.home().join("yes")).unwrap().map(|file| file.unwrap().path());
    for file in files.filter(|file| file.extension().is_some_and(|what| what == "handed")) {
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        File::options().write(true).open(file).unwrap().set_modified(long_ago).unwrap();
    }
}

/// Otherwise it waits for a computer that is there and never asks.
#[test]
fn a_computer_takes_part_again_after_a_review_there_or_when_its_person_types_knujia() {
    let mut hub = Public::new();
    let (ben, ana) = (ben(&hub), World::empty());
    let (came, ok) = types(&ana, ana.dir.parent().unwrap(), &["join", &ben_invites(&ben), "ana"], "");
    assert!(ok, "{came}");
    let (kim, opus) = (ben.agent("kim"), ana.agent("opus"));
    hub.checks("test -e a.txt");
    type_knujia(&ana, &ana.dir, "y\n");
    is_long_ago(&ana);
    // It waits for ben's yes, and then for nobody but ana: what her agent has repaired runs on her side.
    kim.start("Something");
    kim.write("b.txt", "b");
    let id = kim.land("Something")["handed_in"].as_str().unwrap().to_string();
    opus.start(&id);
    opus.write("c.txt", "c");
    opus.ok(&["review", "approve", "I have added c."]);
    wait_for("what was repaired there", || fs::read_to_string(ana.dir.join("c.txt")).is_ok());

    hub.checks("test -s a.txt");
    opus.start("More");
    opus.write("d.txt", "d");
    opus.land("More");
    is_long_ago(&ana);
    type_knujia(&ana, &ana.dir, "y\n");
    wait_for("what waited for her", || fs::read_to_string(ana.dir.join("d.txt")).is_ok());
}

#[test]
fn another_computer_of_the_same_person_needs_one_line() {
    let hub = Public::new();
    let (ben, far) = (ben(&hub), World::empty());
    let said = ben.ok(&["login"]);
    let line = said.lines().find_map(|line| line.trim_start_matches("- ").split_once("curl ")).unwrap_or_else(|| panic!("{said}")).1;
    let code = line.split("/get/").nth(1).unwrap().split_whitespace().next().unwrap();
    // What the script does with it.
    let (said, ok) = types(&far, &far.dir, &["login", &hub.address], &format!("{code}\n"));
    assert!(ok && said.contains("projects") && said.contains("knujia init <project>"), "{said}");
    far.ok(&["init", "p", "--hub", &hub.address]);
    assert_eq!(far.person().read("a.txt"), "one\n");
    // A lost one can't throw out the one that was there first.
    let said = far.person().ok(&["logout"]);
    assert!(said.to_string().contains("stays (1)"), "{said}");
    ben.ok(&["show"]);
    // Whoever came in by an invitation from there is named, with the page where they are sent away.
    let eve = World::empty();
    let invited = far.run(None, &["invite"], "").0;
    let (said, ok) = types(&eve, &eve.dir, &["join", link(&invited), "eve"], "");
    assert!(ok, "{invited}{said}");
    let said = ben.ok(&["logout"]).to_string();
    assert!(said.contains("ben/p: eve.") && said.contains(&format!("{}/ben/p/team", hub.address)), "{said}");
    let (said, ok) = types(&far, &far.dir, &["login", &hub.address], &format!("{code}\n"));
    assert!(!ok && said.contains("too old"), "{said}");
}

#[test]
fn whoever_invites_from_the_wrong_place_hears_what_to_do() {
    let own = World::with(&[("a.txt", "a\n")]);
    let (said, ok) = own.run(None, &["invite"], "");
    assert!(!ok && said.contains("only on this computer"), "{said}");
    let (said, ok) = types(&own, own.dir.parent().unwrap(), &["invite"], "");
    assert!(!ok && said.contains("in the folder of the project"), "{said}");
    for words in [&["join"][..], &["join", "nonsense"], &["join", "a", "b", "c"]] {
        let (said, ok) = types(&own, &own.dir, words, "");
        assert!(!ok && said.contains("https://<hub>/join/<code>"), "{said}");
    }
}
