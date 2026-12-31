use super::*;

#[test]
fn a_slot_keeps_caches_and_nothing_else() {
    let mut world = World::new(1);
    let one = world.tree(&[(".gitignore", "cache/\n"), ("a", "1\n"), ("b/c", "1")]);
    let two = world.tree(&[(".gitignore", "cache/\n"), ("a", "2\n")]);
    let stop = Stop::default();
    let slot = world.slots.take(&world.store, one, &stop).unwrap();
    assert!(run(&slot, &check("mkdir cache && echo warm > cache/x && echo 5 > a && echo left > left && rm b/c && echo t > $TMPDIR/t"), &stop).passed());
    drop(slot);
    let slot = world.slots.take(&world.store, one, &stop).unwrap();
    let outcome = run(&slot, &check("find . -type f | sort; cat a cache/x; ls $TMPDIR; exit 1"), &stop);
    assert_eq!(outcome.output, "./.gitignore\n./a\n./b/c\n./cache/x\n1\nwarm");
    drop(slot);
    let slot = world.slots.take(&world.store, two, &stop).unwrap();
    assert_eq!(run(&slot, &check("find . -type f | sort; cat a; exit 1"), &stop).output, "./.gitignore\n./a\n./cache/x\n2");
}

#[test]
fn a_new_slot_starts_warm() {
    let mut world = World::new(2);
    let tree = world.tree(&[(".gitignore", "cache/\n"), ("a", "1")]);
    let stop = Stop::default();
    let slot = world.slots.take(&world.store, tree, &stop).unwrap();
    assert!(run(&slot, &check("mkdir cache && echo warm > cache/x"), &stop).passed());
    drop(slot);
    let slots = [(), ()].map(|()| world.slots.take(&world.store, tree, &stop).unwrap());
    assert_ne!(slots[0].files(), slots[1].files());
    if cfg!(target_os = "macos") {
        slots.iter().for_each(|slot| assert!(run(slot, &check("test -e cache/x"), &stop).passed()));
    }
}

#[test]
fn a_damaged_slot_is_replaced() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    assert!(world.check(&check("mkdir -p ~/go/x && touch ~/go/x/y && chmod -R a-w ~/go")).passed());
    for damage in ["files", "state", "home", "alive"] {
        let path = world.path("hub/slots/1").join(damage);
        _ = Command::new("chmod").arg("-R").arg("u+w").arg(&path).status();
        fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path)).unwrap();
        if damage != "alive" {
            fs::write(&path, "junk").unwrap();
        }
        let slot = world.slots.take(&world.store, tree, &Stop::default()).unwrap();
        assert!(run(&slot, &check("test $(cat a) = 1 && touch ~/x"), &Stop::default()).passed(), "{damage}");
    }
}

#[test]
fn a_snapshot_that_is_not_there_is_not_the_slots_fault() {
    let world = World::new(1);
    let error = world.slots.take(&world.store, Hash::of(b"?"), &Stop::default()).err().unwrap();
    assert!(error.is("missing_object"));
}

#[test]
fn whatever_a_check_leaves_the_next_one_finds_the_snapshot() {
    let mess = [
        "rm -r b && ln -s \"$OUT\" b",
        "rm -r d && ln -s ../home d && touch d/f",
        "rm a && mkdir -p a/x/y && chmod 0 a/x",
        "chmod 0 b/c && chmod a-w b d d/e .",
        "rm a && mkfifo a",
        "rm -rf ./* .gitignore; mkdir .gitignore",
        "mkdir new; seq 300 | sed s,^,new/, | xargs mkdir; seq 300 | sed 's,.*,new/&/x,' | xargs touch; touch \"$(printf 'new/\\001\\n')\"",
        "cd .. && rm -rf files home tmp",
    ];
    std::thread::scope(|scope| {
        for line in mess {
            scope.spawn(move || {
                let mut world = World::new(1);
                let tree = world.tree(&[(".gitignore", "cache/\n"), ("a", "1"), ("b/c", "2"), ("d/e/f", "3")]);
                let outside = world.path("home/Documents");
                let then = |line: &str| {
                    let slot = world.slots.take(&world.store, tree, &Stop::default()).unwrap();
                    run(&slot, &check(line), &Stop::default())
                };
                let outcome = then(&format!("{}; true", line.replace("$OUT", outside.to_str().unwrap())));
                assert!(outcome.passed(), "{line}: {outcome:?}");
                let outcome = then("find . ! -type d | sort; cat a b/c d/e/f && touch ~/x $TMPDIR/x b/x; exit 9");
                assert_eq!(outcome.output, "./.gitignore\n./a\n./b/c\n./d/e/f\n123", "{line}: {outcome:?}");
                assert_eq!(fs::read_to_string(outside.join("diary")).unwrap(), "SECRET");
            });
        }
    });
}

#[test]
fn a_python_project_can_get_another_python_than_the_person_has() {
    let mut world = World::new(1);
    // Only where a copy costs nothing.
    if sandboxed() || !cfg!(target_os = "macos") {
        return;
    }
    let tree = world.tree(&[("requirements.txt", "flask")]);
    let slot = world.slots.take(&world.store, tree, &Stop::default()).unwrap();
    let outcome = run(&slot, &check("cd ~/.local/share/uv/python && echo new > 3.10 && cat 3.10 3.11; exit 1"), &Stop::default());
    assert_eq!(outcome.output, "new\nTOOL");
    assert!(!world.path("home/.local/share/uv/python/3.10").exists());
}
