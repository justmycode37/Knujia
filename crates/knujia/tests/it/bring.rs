//! Somebody has a project on GitHub, and brings it over with one command. GitHub is a repository next to it here.

use crate::person::{commit, git, shared, type_words, write};
use crate::player::wait_for;
use crate::world::World;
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
        if child.try_wait().unwrap().is_some() {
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
