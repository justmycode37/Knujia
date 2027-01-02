//! Files that somebody shows with a message, from the outside.

use crate::world::World;
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;

/// One red point.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

fn png() -> Vec<u8> {
    let value = |c: u8| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|l| *l == c).unwrap_or(0) as u32;
    let all: Vec<u8> = PNG.as_bytes().chunks(4).flat_map(|four| four.iter().fold(0, |bits, c| bits << 6 | value(*c)).to_be_bytes()[1..].to_vec()).collect();
    all[..all.len() - PNG.matches('=').count()].into()
}

#[test]
fn a_picture_comes_into_the_answer_and_to_the_command_line_as_a_path() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    let shot = world.dir.with_file_name("it's a shot.png");
    fs::write(&shot, png()).unwrap();
    ben.ok(&["save"]);
    kim.ok(&["say", "Red, isn't it?", "--to", "ben", "--show", shot.to_str().unwrap()]);
    let news = ben.ok(&["save"])["news"].to_string();
    assert!(news.contains("It shows it's a shot.png: show M"), "{news}");

    let answer = world.answer("eve", "show", json!({ "what": "M1" }));
    assert_eq!(answer["content"][1], json!({ "type": "image", "data": PNG, "mimeType": "image/png" }), "{answer:#}");
    let path = ben.ok(&["show", "M1"])["files"][0].as_str().unwrap().to_string();
    assert!(path.ends_with("-it_s_a_shot.png") && path.contains("/ben/"), "{path}");
    assert_eq!(fs::read(path).unwrap(), png());
    // Looking at it is no edit.
    assert!(!ben.ok(&["show", "me"]).to_string().contains("shot"));
}

#[test]
fn a_very_long_name_is_cut_and_not_the_message() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.write(&format!("{}.log", "ä".repeat(110)), "It ran\n");
    ben.ok(&["save"]);
    let name = format!("{}.log", "ä".repeat(110));
    kim.ok(&["say", "Look", "--to", "ben", "--show", &name]);
    let path = ben.ok(&["show", "M1"])["files"][0].as_str().unwrap().to_string();
    assert_eq!(fs::read_to_string(&path).unwrap(), "It ran\n", "{path}");
}

#[test]
fn what_is_shown_is_written_nowhere_else() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    ben.ok(&["save"]);
    kim.write("x.log", "It ran\n");
    kim.ok(&["say", "Look", "--to", "ben", "--show", "x.log"]);
    let path = ben.ok(&["show", "M1"])["files"][0].as_str().unwrap().to_string();
    // Somebody puts a link in the place of the file, and then of the folder.
    let mine = world.dir.with_file_name("mine.txt");
    fs::write(&mine, "mine").unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&mine, &path).unwrap();
    ben.ok(&["show", "M1"]);
    assert_eq!((fs::read_to_string(&mine).unwrap(), fs::read_to_string(&path).unwrap()), ("mine".into(), "It ran\n".into()));
    let (folder, elsewhere) = (ben.dir.join(".knujia/shown"), world.dir.with_file_name("elsewhere"));
    fs::remove_dir_all(&folder).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, &folder).unwrap();
    ben.say(&["show", "M1"]);
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

/// Programs keep the sign-ins of a person there, and somebody else's agent only has to ask nicely.
#[test]
fn from_a_hidden_folder_only_pictures_are_shown() {
    let world = World::with(&[("a.txt", "a\n"), (".github/ci.yml", "on: push\n")]);
    let kim = world.agent("kim");
    let folder = world.dir.with_file_name(".program");
    let temporary = world.dir.with_file_name(".temporary");
    [&folder, &temporary].iter().for_each(|dir| fs::create_dir(dir).unwrap());
    // All that a test has lies in the temporary directory, where nothing is hidden. So these have another one.
    let say = |words: &[&str]| {
        let out = kim.command(words).arg("--json").env("TMPDIR", &temporary).output().unwrap();
        (out.status.success(), serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap())
    };
    fs::write(folder.join("auth.json"), "{\"access\": \"abc\"}\n").unwrap();
    fs::write(folder.join("shot.png"), png()).unwrap();
    symlink(folder.join("auth.json"), world.dir.with_file_name("fine.png")).unwrap();
    for file in [folder.join("auth.json"), world.dir.with_file_name("fine.png")] {
        let file = file.to_str().unwrap();
        for words in [["say", "Look", "--show", file].as_slice(), &["land", "It works", "It has to.", "--proof", file]] {
            let (ok, said) = say(words);
            assert!(!ok && said["error"]["code"] == "private", "{words:?}: {said:#}");
        }
    }
    fs::write(temporary.join("run.log"), "It ran\n").unwrap();
    for file in [folder.join("shot.png"), ".github/ci.yml".into(), temporary.join("run.log")] {
        let (ok, said) = say(&["say", "Look", "--show", file.to_str().unwrap()]);
        assert!(ok, "{said:#}");
    }
}

#[test]
fn what_is_secret_is_not_shown_whatever_it_is_called() {
    let world = World::with(&[("a.txt", "a\n")]);
    let kim = world.agent("kim");
    let at = |name: &str| world.dir.with_file_name(name);
    fs::write(at(".env.local"), "TOKEN=1\n").unwrap();
    fs::write(at("notes.txt"), "-----BEGIN PRIVATE KEY-----\nabc\n").unwrap();
    symlink(at(".env.local"), at("log.txt")).unwrap();
    for name in [".env.local", "notes.txt", "log.txt"] {
        let said = kim.say(&["say", "Look", "--show", at(name).to_str().unwrap()]);
        assert!(!said.ok && said.reply.to_string().contains("nobody else gets to see it"), "{name}: {:#}", said.reply);
    }
}
