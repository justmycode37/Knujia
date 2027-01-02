//! Files that the hub can't read. What clients send here is sealed with a made-up key.

use super::world::{Agent, World};
use knujia_core::objects::Kind;
use knujia_core::sealed::Keys;
use serde_json::json;

fn keys() -> Keys {
    Keys::new(&[[1; 32]])
}

/// As a client sends it, and as it finds it again.
fn write(ann: &mut Agent, path: &str, plain: &str) {
    let before = ann.files.get(path).map(|(_, data)| data.clone()).unwrap_or_default();
    let sealed = keys().seal(path.ends_with(".env"), plain.as_bytes(), &before).unwrap();
    ann.files.insert(path.into(), (Kind::Sealed, sealed.into()));
}

fn read(ann: &Agent, path: &str) -> String {
    String::from_utf8(keys().open(&ann.files[path].1, b"").unwrap()).unwrap()
}

#[test]
fn everybody_sees_the_names_and_nobody_a_value() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, ".env", "# hunter1\nKEY=hunter2\nOTHER=hunter3\n");
    write(&mut ann, "deploy.pem", "hunter4");
    ann.land("Two secrets");
    ann.start("Two");
    write(&mut ann, ".env", "# hunter1\nKEY=hunter5\nOTHER=hunter3\n");
    ann.land("Another key");
    let mut ben = world.agent("ben");
    ben.start("Look");
    let mut said = String::new();
    for (what, path, expected) in [
        (".env", None, "KEY=sealed\nOTHER=sealed"),
        ("deploy.pem", None, "sealed"),
        ("C3", Some(".env"), "+KEY=sealed"),
        ("C4", Some(".env"), "+KEY=sealed anew"),
        ("KEY", None, ".env"),
        (".env:1-9", None, "OTHER=sealed"),
    ] {
        let reply = ben.ok("show", json!({ "what": what, "path": path }));
        let text = serde_json::to_string(&reply).unwrap().replace("\\n", "\n");
        assert!(text.contains(expected), "{what}: {text}");
        said += &text;
    }
    assert!(!said.contains("sealed:") && !said.contains("hunter"), "{said}");
    // Only their own client gets what it can open.
    assert_eq!(read(&ben, ".env"), "# hunter1\nKEY=hunter5\nOTHER=hunter3\n");
}

#[test]
fn a_value_that_everybody_would_lose_goes_only_if_somebody_says_so() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, ".env", "KEY=hunter2\nOLD_KEY=hunter3\nPORT=hunter4\n");
    ann.land("Three values");
    ann.start("Two");
    for plain in ["KEY=hunter2\nPORT=hunter4\n", "KEY=hunter2\nOLD_KEY=\nPORT=hunter4\n", "KEY=hunter2\nOLD_KEY=hunter3\nOLD_KEY=your-key-here\nPORT=hunter4\n"] {
        write(&mut ann, ".env", plain);
        let error = ann.fails("land", json!({ "summary": "Tidy up", "why": "KEY and OLD are old." }));
        assert!(error.is("takes_a_value") && error.message.contains("OLD_KEY") && !error.message.contains("PORT"), "{error:?}");
    }
    write(&mut ann, ".env", "KEY=hunter2\nPORT=hunter4\n");
    ann.ok("land", json!({ "summary": "Tidy up", "why": "Nothing reads OLD_KEY." }));
    ann.start("Three");
    let sealed = ann.files.remove(".env").unwrap();
    assert!(ann.fails("land", json!({ "summary": "Tidy up", "why": "Less files." })).is("takes_a_value"));
    // In the open, too.
    let text = String::from_utf8(sealed.1.to_vec()).unwrap();
    let port = text.lines().find(|line| line.starts_with("PORT=")).unwrap();
    ann.files.insert(".env".into(), (Kind::Sealed, text.replace(&format!("{port}\n"), "PORT=3000\n# public: PORT=3000\n").into_bytes().into()));
    let error = ann.fails("land", json!({ "summary": "Tidy up", "why": "For GitHub." }));
    assert!(error.is("opens_a_value") && error.message.contains("PORT"), "{error:?}");
    ann.ok("land", json!({ "summary": "PORT is no secret", "why": "For GitHub." }));
    ann.start("Four");
    ann.remove(".env");
    ann.ok("land", json!({ "summary": "Nothing needs .env.", "why": "It is gone." }));
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt"]);
}

#[test]
fn what_github_reads_is_not_taken_away_without_a_word() {
    // As it comes in from Git.
    let (from, world) = (tempfile::tempdir().unwrap(), World::new());
    std::fs::write(from.path().join(".env"), "API_URL=https://a.example.com\nPORT=3000\n").unwrap();
    super::mirror::repository(from.path());
    world.person("kim").ok("import", super::mirror::came(from.path()));
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, ".env", "API_URL=https://b.example.com\nPORT=3000\n");
    let error = ann.fails("land", json!({ "summary": "Another address", "why": "The old one is gone." }));
    assert!(error.is("hides_a_value") && error.message.contains("API_URL") && !error.message.contains("PORT"), "{error:?}");
    // It says how.
    write(&mut ann, ".env", "# public: API_URL=https://b.example.com\nAPI_URL=https://b.example.com\nPORT=3000\n");
    ann.ok("land", json!({ "summary": "Another address", "why": "The old one is gone." }));
    assert_eq!(world.trunk()[".env"], "# public: API_URL=https://b.example.com\nAPI_URL=https://b.example.com\nPORT=3000\n");
}

#[test]
fn a_file_that_has_only_moved_takes_nothing_from_anybody() {
    let (from, world) = (tempfile::tempdir().unwrap(), World::new());
    let key = "-----BEGIN PRIVATE KEY-----\nfor tests\n";
    for (path, text) in [(".env", "PORT=3000\n"), ("test.pem", key), ("all.env", "PORT=1\n")] {
        std::fs::write(from.path().join(path), text).unwrap();
    }
    super::mirror::repository(from.path());
    world.person("kim").ok("import", super::mirror::came(from.path()));
    world.shared_with("ben");
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, ".env", "PORT=3000\nKEY=hunter2\n");
    write(&mut ann, "a.p12", "hunter3");
    ann.ok("land", json!({ "summary": "Payments", "why": "They need KEY." }));
    ann.start("Two");
    for path in [".env", "a.p12", "test.pem", "all.env"] {
        let file = ann.files.remove(path).unwrap();
        ann.files.insert(format!("web/{path}"), file);
    }
    assert!(ann.ok("save", json!({}))["not_saved"].is_null());
    ann.land("All of it is in web now");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "web/.env", "web/a.p12", "web/all.env", "web/test.pem"]);
    // A copy of what goes doesn't make room for something else.
    ann.start("Three");
    ann.remove("web/all.env");
    ann.write("web/b.env", "PORT=2\n");
    assert!(ann.ok("save", json!({}))["not_saved"].to_string().contains("web/b.env: has secrets in it"));
}

#[test]
fn what_has_no_names_is_not_replaced_without_a_word() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.shared_with("ben");
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, "deploy.pem", "hunter2");
    ann.land("A key");
    ann.start("Two");
    for now in ["", "hunter3"] {
        write(&mut ann, "deploy.pem", now);
        let error = ann.fails("land", json!({ "summary": "Tidy up", "why": "It was wrong." }));
        assert!(error.is("takes_a_value") && error.message.contains("deploy.pem"), "{error:?}");
    }
    ann.ok("land", json!({ "summary": "Another key", "why": "deploy.pem has run out." }));
}

#[test]
fn what_is_only_mine_does_not_become_everybodys_by_accident() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    write(&mut ann, ".env", "KEY=hunter2\n");
    ann.land("Alone, nobody has to be asked");
    world.shared_with("ben");
    ann.start("Two");
    write(&mut ann, ".env", "KEY=hunter2\nMY_KEY=hunter3\nEMPTY=\n");
    let error = ann.fails("land", json!({ "summary": "A typo", "why": "It was wrong." }));
    assert!(error.is("gives_a_value") && error.message.contains("MY_KEY") && error.next.join(" ").contains(".env.local"), "{error:?}");
    // Another value for something that everybody has is what they are waiting for.
    write(&mut ann, ".env", "KEY=hunter4\n");
    ann.land("A typo");
    ann.start("Three");
    write(&mut ann, ".env", "KEY=hunter4\nMY_KEY=hunter3\n");
    ann.ok("land", json!({ "summary": "Payments", "why": "They need MY_KEY." }));
}
