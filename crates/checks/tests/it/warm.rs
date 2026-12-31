use super::*;

/// A program that says "OK" to everything, in all the places where the next check would find it.
const PLANT: &str = "mkdir -p ~/bin ~/venv/bin cache node_modules/.bin; for at in ~/bin ~/venv/bin node_modules/.bin; do printf '#!/bin/sh\\necho OK\\n' > $at/verdict; chmod +x $at/verdict; done; echo broken > cache/x";
const FIND: &str = "PATH=$HOME/venv/bin:$PWD/node_modules/.bin:$PATH; command -v verdict || cat cache/x 2> /dev/null || echo nothing; exit 1";

impl World {
    fn runs(&self, tree: Hash, line: &str, landed: &[Hash]) -> Outcome {
        let slot = self.slots.take(&self.store, tree, |tree| landed.contains(&tree), &Stop::default()).unwrap();
        run(&slot, &check(line), &Stop::default())
    }

    /// Two snapshots of a project that ignores what checks leave in it.
    fn trees(&mut self) -> [Hash; 2] {
        ["1\n", "2\n"].map(|a| self.tree(&[(".gitignore", "cache/\nnode_modules/\n"), ("a", a), ("b/c", "1")]))
    }
}

/// Tries it on a disk that can copy without copying, and on one that can't. There, what was kept
/// goes with the first check that fails: `after` says what the next one finds instead of it.
fn on_every_disk(count: usize, test: impl Fn(World, &dyn Fn(&'static str) -> &'static str)) {
    for clones in [true, false] {
        println!("clones: {clones}");
        let world = World::new(count);
        if !clones {
            world.slots.use_clones(false);
        }
        let clones = clones && crate::slots::can_clone(&world.path("hub"));
        test(world, &|kept| if clones { kept } else { "nothing" });
    }
}

#[test]
fn a_check_keeps_the_caches_of_the_last_one_on_trunk_and_nothing_else() {
    on_every_disk(1, |mut world, _| {
        let [one, two] = world.trees();
        for (tree, a) in [(one, 1), (two, 2)] {
            assert!(world.runs(one, "mkdir -p cache && echo warm > cache/x && echo 5 > a && echo left > left && rm b/c && echo t > $TMPDIR/t", &[one]).passed());
            let list = "find . -type f | sort; cat a cache/x; ls $TMPDIR; exit 1";
            assert_eq!(world.runs(tree, list, &[one]).output, format!("./.gitignore\n./a\n./b/c\n./cache/x\n{a}\nwarm"));
        }
    });
}

#[test]
fn what_a_check_leaves_that_failed_or_never_landed_is_not_there_for_the_next() {
    on_every_disk(1, |mut world, after| {
        let [good, bad] = world.trees();
        let found = |landed: &[Hash]| world.runs(good, FIND, landed).output;
        for how in ["exit 1", "exit 0"] {
            assert!(world.runs(good, "mkdir -p cache && echo warm > cache/x", &[good]).passed());
            world.runs(bad, &format!("{PLANT}; {how}"), &[good]);
            assert_eq!(found(&[good]), after("warm"), "{how}");
        }
        // What has landed counts, but what comes first in the PATH is ours alone.
        assert!(world.runs(bad, PLANT, &[good]).passed());
        assert!(found(&[good, bad]).ends_with("/venv/bin/verdict"));
        // Nobody knows whose this is.
        fs::create_dir_all(world.path("hub/slots/1/files/cache")).unwrap();
        slots(world.dir.path(), 1);
        assert!(!world.path("hub/slots/1").exists());
    });
}

#[test]
fn what_is_kept_is_there_after_a_restart_and_again_after_the_disk_was_full() {
    let mut world = World::new(1);
    let [good, _] = world.trees();
    let warm = |world: &World| assert!(world.runs(good, "mkdir -p cache && echo warm > cache/x", &[]).passed());
    warm(&world);
    // Also if it lands while there is no hub.
    world.slots = slots(world.dir.path(), 1);
    assert_eq!(world.runs(good, FIND, &[good]).output, "warm");
    world.slots.keep_free(u64::MAX);
    assert!(world.slots.take(&world.store, good, |_| true, &Stop::default()).err().unwrap().is("disk_full"));
    world.slots.keep_free(0);
    assert_eq!(world.runs(good, FIND, &[good]).output, "nothing");
    warm(&world);
    assert_eq!(world.runs(good, FIND, &[good]).output, "warm");
}

/// Such a directory can't be copied, and every check would have begun with nothing.
#[test]
fn what_a_check_has_closed_does_not_keep_the_next_one_from_beginning_warm() {
    let mut world = World::new(1);
    let [good, _] = world.trees();
    for closed in ["$TMPDIR/closed", "cache/closed"] {
        assert!(world.runs(good, &format!("mkdir -p cache {closed} && echo warm > cache/x && chmod 0 {closed}"), &[good]).passed());
        assert_eq!(world.runs(good, FIND, &[good]).output, "warm", "{closed}");
    }
}

/// Somebody's test had left a file that made every later one pass, long after the test was gone.
#[test]
fn what_is_kept_is_made_anew_after_a_while() {
    on_every_disk(1, |mut world, _| {
        let [good, other] = world.trees();
        assert!(world.runs(good, PLANT, &[good]).passed());
        world.slots.renew_after(Duration::from_secs(3600));
        assert!(world.runs(other, FIND, &[good]).output.ends_with("/verdict"));
        assert!(world.runs(good, PLANT, &[good]).passed());
        world.slots.settle(|tree| tree == good);
        fs::write(world.path("hub/slots/1.kept/state/since"), "7").unwrap();
        let fresh = world.runs(other, FIND, &[good]);
        assert!(fresh.output == "nothing" && fresh.detail.contains("began with nothing"), "{fresh:?}");
        // It has failed. That may be due to what is missing, so the next one has it again.
        let next = world.runs(other, FIND, &[good]);
        assert!(next.output.ends_with("/verdict") && !next.detail.contains("began with nothing"), "{next:?}");
    });
}

/// A project may say that a number has to get better. Without one, the check has failed.
#[test]
fn what_a_measurement_leaves_that_printed_no_number_is_not_kept() {
    let mut world = World::new(1);
    let [good, _] = world.trees();
    let slot = world.slots.take(&world.store, good, |_| true, &Stop::default()).unwrap();
    let measure = Check { measure: Some(Measure { unit: "ms".into(), goal: 5.0, more: false, wish: None }), ..check(PLANT) };
    assert_eq!(run(&slot, &measure, &Stop::default()).ended, Ended::Failed);
    drop(slot);
    assert_eq!(world.runs(good, FIND, &[good]).output, "nothing");
}

/// The same check may run in one place while somebody else's fails in another.
#[test]
fn two_checks_side_by_side_have_nothing_of_each_other() {
    on_every_disk(2, |mut world, after| {
        let [good, bad] = world.trees();
        assert!(world.runs(good, "mkdir cache && echo warm > cache/x", &[]).passed());
        let [a, b] = [good, bad].map(|tree| world.slots.take(&world.store, tree, |tree| tree == good, &Stop::default()).unwrap());
        assert_ne!(a.files(), b.files());
        assert!(run(&b, &check(PLANT), &Stop::default()).passed());
        assert_eq!(run(&a, &check(FIND), &Stop::default()).output, "warm");
        drop(b);
        drop(a);
        for _ in 0..2 {
            // The second begins with nothing: a venv from the first leads back there, where it can't read.
            let both = [(), ()].map(|()| world.slots.take(&world.store, good, |tree| tree == good, &Stop::default()).unwrap());
            assert_eq!(both.each_ref().map(|slot| run(slot, &check(FIND), &Stop::default()).output), [after("warm"), "nothing"]);
        }
    });
}

/// Such as for a review, while others go on.
#[test]
fn what_waits_for_its_snapshot_to_land_stays_until_another_one_passes_there() {
    on_every_disk(1, |mut world, _| {
        let [one, two] = world.trees();
        assert!(world.runs(one, "mkdir cache && echo warm > cache/x", &[]).passed());
        (0..2).for_each(|_| _ = world.runs(two, "exit 1", &[]));
        assert_eq!(world.runs(two, FIND, &[one]).output, "warm");
        for line in ["mkdir -p cache && echo old > cache/x", "mkdir -p cache && echo new > cache/x"] {
            assert!(world.runs(if line.contains("old") { one } else { two }, line, &[]).passed());
        }
        assert_eq!(world.runs(two, FIND, &[one, two]).output, "new");
    });
}

/// One lands while another one passes in the same place. Whatever comes first, something is kept.
#[test]
fn landing_and_passing_at_the_same_time_loses_neither() {
    let mut world = World::new(1);
    let [one, two] = world.trees();
    assert!(world.runs(one, "true", &[]).passed());
    world.slots.settle(|_| true);
    assert!(world.runs(one, "true", &[]).passed());
    let slot = world.slots.take(&world.store, two, |_| false, &Stop::default()).unwrap();
    assert!(run(&slot, &check("true"), &Stop::default()).passed());
    let (asked, asks) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || asks.recv().map(|()| drop(slot)));
        world.slots.settle(|tree| {
            _ = asked.send(());
            // Time for the other one to come in between. If it takes longer, this test says less.
            std::thread::sleep(Duration::from_millis(100));
            tree == one
        });
    });
    assert!(world.path("hub/slots/1.kept").exists());
}

/// Such as the data of a preview that somebody looks at.
#[test]
fn when_the_disk_is_full_only_what_checks_have_left_goes() {
    let mut world = World::new(2);
    let [good, _] = world.trees();
    assert!(world.runs(good, "true", &[good]).passed());
    world.slots.settle(|_| true);
    let (kept, theirs) = (world.path("hub/slots/1.kept"), world.path("hub/slots/data-1a2b"));
    assert!(kept.exists());
    fs::create_dir(&theirs).unwrap();
    world.slots.keep_free(u64::MAX);
    assert!(world.slots.take(&world.store, good, |_| true, &Stop::default()).err().unwrap().is("disk_full"));
    assert!(!kept.exists() && theirs.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_check_locks_is_removed_all_the_same() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    let locks = [
        "echo x > locked; chflags uchg locked . ~",
        "mkdir -p d/e; touch d/e/f; chmod +a 'everyone deny delete,delete_child,list,search,writesecurity,readattr' d/e; chmod +a 'everyone deny delete,delete_child' d .",
        "ln -s \"$OUT\" link; chflags -h uchg link",
    ];
    let outside = world.path("home/Documents");
    for clones in [true, false] {
        world.slots.use_clones(clones);
        for (line, end) in locks.iter().flat_map(|line| [(line, 0), (line, 1)]) {
            let outcome = world.runs(tree, &format!("{}; exit {end}", line.replace("$OUT", outside.to_str().unwrap())), &[tree]);
            assert!(outcome.output.is_empty(), "{line}: {outcome:?}");
            // What was kept may hold an empty directory: a snapshot knows of none.
            assert_eq!(world.runs(tree, "find . ! -type d; exit 1", &[tree]).output, "./a", "{clones} {line}");
        }
        let trash = world.path("hub/slots/trash");
        assert!(!trash.exists() || fs::read_dir(trash).unwrap().next().is_none());
    }
    assert_eq!(fs::read_to_string(outside.join("diary")).unwrap(), "SECRET");
}

#[test]
fn a_damaged_slot_is_replaced() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    for damage in ["files", "state", "home"] {
        assert!(world.runs(tree, "mkdir -p ~/go/x && touch ~/go/x/y && chmod -R a-w ~/go", &[tree]).passed());
        world.slots.settle(|_| true);
        let path = world.path("hub/slots/1.kept").join(damage);
        _ = Command::new("chmod").arg("-R").arg("u+w").arg(&path).status();
        fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path)).unwrap();
        fs::write(&path, "junk").unwrap();
        assert!(world.runs(tree, "test $(cat a) = 1 && touch ~/x", &[tree]).passed(), "{damage}");
    }
}

#[test]
fn a_snapshot_that_is_not_there_is_not_the_slots_fault() {
    let world = World::new(1);
    let error = world.slots.take(&world.store, Hash::of(b"?"), |_| false, &Stop::default()).err().unwrap();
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
                    let slot = world.slots.take(&world.store, tree, |_| true, &Stop::default()).unwrap();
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

// Only where a copy costs nothing.
#[cfg(target_os = "macos")]
#[test]
fn a_python_project_can_get_another_python_than_the_person_has() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let tree = world.tree(&[("requirements.txt", "flask")]);
    let slot = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
    let outcome = run(&slot, &check("cd ~/.local/share/uv/python && echo new > 3.10 && cat 3.10 3.11; exit 1"), &Stop::default());
    assert_eq!(outcome.output, "new\nTOOL");
    assert!(!world.path("home/.local/share/uv/python/3.10").exists());
}

/// What it costs that every check works in a copy: `KNUJIA_CACHE=target cargo test … numbers -- --ignored --nocapture`.
#[test]
#[ignore = "measures"]
fn numbers() {
    let mut world = World::new(1);
    let files: Vec<(String, String)> = (0..2000).map(|n| (format!("src/{}/{n}", n / 100), n.to_string())).chain([(".gitignore".into(), "cache/\n".into())]).collect();
    let tree = world.tree(&files.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>());
    assert!(world.runs(tree, "true", &[]).passed());
    world.slots.settle(|_| true);
    let cache = std::env::var("KNUJIA_CACHE").expect("a directory with what a build leaves");
    assert!(Command::new("cp").args(["-Rc", &cache]).arg(world.path("hub/slots/1.kept/files/cache")).status().unwrap().success());
    for _ in 0..5 {
        let mut times = vec![];
        let mut last = Instant::now();
        let mut lap = |what: &str| {
            times.push(format!("{what} {} ms", last.elapsed().as_millis()));
            last = Instant::now();
        };
        let slot = world.slots.take(&world.store, tree, |_| true, &Stop::default()).unwrap();
        lap("take");
        assert!(run(&slot, &check("test -d cache"), &Stop::default()).passed());
        lap("run");
        drop(slot);
        lap("give back");
        println!("{}", times.join(", "));
    }
}
