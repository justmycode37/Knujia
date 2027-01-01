//! A project is deleted on its page, and another one gets its name. Whoever still has the old one's files must not
//! write them into it.

use crate::player::wait_for;
use crate::world::World;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;

/// A button on the page of the project.
fn press(world: &World, what: &str) {
    let known: Value = serde_json::from_slice(&fs::read(world.home().join("credentials.json")).unwrap()).unwrap();
    let mut stream = TcpStream::connect(world.address.strip_prefix("http://").unwrap()).unwrap();
    write!(stream, "POST /ann/p/{what} HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer {}\r\nconnection: close\r\ncontent-length: 0\r\n\r\n", known[&world.address].as_str().unwrap()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 204"), "{what}: {}", answer.lines().next().unwrap_or_default());
}

#[test]
fn what_is_from_a_deleted_project_never_gets_into_the_next_one_of_that_name() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (person, mango) = (world.person(), world.agent("Mango"));
    mango.start("Something");
    mango.write("b.txt", "two\n");
    mango.land("Two");
    mango.write("b.txt", "three\n");
    let refused = |code: &str| {
        for (who, words) in [(&person, &["save"][..]), (&person, &["show"]), (&mango, &["save"]), (&mango, &["land", "Three", "Because."]), (&world.agent("Kiwi"), &["start", "Another"])] {
            let said = who.say(words);
            assert!(!said.ok && said.reply["error"]["code"] == code, "{words:?}: {:#}", said.reply);
        }
        assert_eq!((person.read("a.txt"), mango.read("b.txt")), ("one\n".into(), "three\n".into()));
    };
    press(&world, "off");
    refused("taken_off");
    press(&world, "on");
    mango.ok(&["save"]);
    person.ok(&["save"]);
    press(&world, "off");
    press(&world, "delete");

    let other = |words: &[&str]| {
        // Until nobody has the old one in their hands any more.
        wait_for("the new project", || {
            let (said, ok) = world.run_in("other", words);
            assert!(ok || said.contains("is just being deleted"), "{words:?}: {said}");
            ok
        });
    };
    other(&["init", "p", "--hub", &world.address]);
    refused("another_project");
    other(&["save"]);
    let new = world.dir.with_file_name("other");
    assert!(new.join("something").exists() && !new.join("a.txt").exists() && !new.join("b.txt").exists());

    // What the error says: the files become a project again, and everybody in the folder goes on.
    fs::remove_file(world.dir.join(".knujia/config.json")).unwrap();
    world.ok(&["init", "q", "--hub", &world.address]);
    mango.start("It goes on");
    assert_eq!(mango.read("b.txt"), "three\n");
    mango.land("Three");
    let expected: BTreeMap<String, String> = [("a.txt", "one\n"), ("b.txt", "three\n")].map(|(path, text)| (path.into(), text.into())).into();
    let trunk = world.trunk();
    assert!(expected.iter().all(|(path, text)| trunk.get(path) == Some(text)), "{trunk:?}");
}
