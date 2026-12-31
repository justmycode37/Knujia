use super::*;

/// A program that says "OK" to everything, in all the places where the next check would find it.
const PLANT: &str = "mkdir -p ~/bin ~/venv/bin cache node_modules/.bin; for at in ~/bin ~/venv/bin node_modules/.bin; do printf '#!/bin/sh\\necho OK\\n' > $at/verdict; chmod +x $at/verdict; done; echo broken > cache/x";
const FIND: &str = "PATH=$HOME/venv/bin:$PWD/node_modules/.bin:$PATH; command -v verdict || cat cache/x || echo nothing; exit 1";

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

#[test]
fn a_check_keeps_the_caches_of_the_last_one_on_trunk_and_nothing_else() {
    let mut world = World::new(1);
    let [one, two] = world.trees();
    assert!(world.runs(one, "mkdir cache && echo warm > cache/x && echo 5 > a && echo left > left && rm b/c && echo t > $TMPDIR/t", &[]).passed());
    let list = "find . -type f | sort; cat a cache/x; ls $TMPDIR; exit 1";
    assert_eq!(world.runs(one, list, &[one]).output, "./.gitignore\n./a\n./b/c\n./cache/x\n1\nwarm");
    assert_eq!(world.runs(two, list, &[one]).output, "./.gitignore\n./a\n./b/c\n./cache/x\n2\nwarm");
}

#[test]
fn what_a_check_leaves_that_failed_or_never_landed_is_not_there_for_the_next() {
    let mut world = World::new(1);
    let [good, bad] = world.trees();
    let warm = || assert!(world.runs(good, "mkdir -p cache && echo warm > cache/x", &[good]).passed());
    let found = |landed: &[Hash]| world.runs(good, FIND, landed).output;
    warm();
    for how in ["exit 1", "exit 0"] {
        world.runs(bad, &format!("{PLANT}; {how}"), &[good]);
        assert_eq!(found(&[good]), "warm", "{how}");
    }
    // What has landed counts, but what comes first in the PATH is ours alone.
    assert!(world.runs(bad, PLANT, &[good]).passed());
    assert!(found(&[good, bad]).ends_with("/venv/bin/verdict"));
    // Nobody knows whose this is.
    let hub = slots(world.dir.path(), 1);
    assert!(!world.path("hub/slots/1").exists());
    assert!(hub.take(&world.store, good, |_| true, &Stop::default()).is_ok());
}

/// The same check may run in one place while somebody else's fails in another.
#[test]
fn two_checks_side_by_side_have_nothing_of_each_other() {
    let mut world = World::new(2);
    let [good, bad] = world.trees();
    assert!(world.runs(good, "mkdir cache && echo warm > cache/x", &[]).passed());
    let [a, b] = [good, bad].map(|tree| world.slots.take(&world.store, tree, |tree| tree == good, &Stop::default()).unwrap());
    assert_ne!(a.files(), b.files());
    assert!(run(&b, &check(PLANT), &Stop::default()).passed());
    // The second begins with what the first has kept.
    assert_eq!(run(&a, &check(FIND), &Stop::default()).output, "warm");
    drop(b);
    drop(a);
    for _ in 0..2 {
        let both = [(), ()].map(|()| world.slots.take(&world.store, good, |tree| tree == good, &Stop::default()).unwrap());
        both.iter().for_each(|slot| assert_eq!(run(slot, &check(FIND), &Stop::default()).output, "warm"));
    }
}

/// Other disks can't copy without copying.
#[test]
fn without_copies_a_check_has_a_new_home_with_the_downloads_of_the_old_one() {
    let mut world = World::new(1);
    world.slots.use_clones(false);
    let tree = world.tree(&[("requirements.txt", "flask"), (".gitignore", "cache/\n")]);
    let plant = "mkdir -p ~/bin ~/.cargo cache ~/.cache/pip; touch ~/.npmrc ~/.cargo/config.toml ~/bin/python3; echo more > ~/.local/share/uv/python/new; echo warm > cache/x; exit 1";
    world.runs(tree, plant, &[]);
    assert_eq!(world.runs(tree, "ls ~/bin ~/.cargo ~/.npmrc 2> /dev/null | grep -v mktemp; cat ~/.local/share/uv/python/new cache/x; exit 1", &[]).output.replace(&*world.path("hub/slots/1/home").to_string_lossy(), "~").trim(), "~/bin:\nmore\nwarm");
    // A link in the place of what was downloaded leads nobody to the person's.
    let person = world.path("home/.local/share");
    world.runs(tree, &format!("rm -rf ~/.local/share; ln -s '{}' ~/.local/share; exit 1", person.display()), &[]);
    world.runs(tree, "exit 1", &[]);
    assert!(person.join("uv/python/3.11").exists());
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
            // Without copies an empty directory stays: a snapshot knows of none.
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
        let path = [world.path("hub/slots/1.kept"), world.path("hub/slots/1")].into_iter().find(|dir| dir.exists()).unwrap().join(damage);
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
                    let slot = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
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

#[test]
fn judge_s413_all() {
    // === Q2: Try to leak from failed / non-landed / locked / symlink / lingering-process checks ===
    let mut world = World::new(1);
    let [good, bad] = [
        world.tree(&[(".gitignore", "cache/\nnode_modules/\ntarget/\n"), ("a", "1\n")]),
        world.tree(&[(".gitignore", "cache/\nnode_modules/\ntarget/\n"), ("a", "2\n")]),
    ];
    let outside = world.path("home/Documents");

    // Warm trunk first
    assert!(world.runs(good, "mkdir -p cache target ~/.cargo && echo warm > cache/x && echo cargowarm > ~/.cargo/mark", &[good]).passed());
    world.slots.settle(|t| t == good);

    let attacks = [
        ("home_and_dotfiles", "mkdir -p ~/bin ~/.cargo; echo bad > ~/evil; echo bad > ~/bin/python3; echo bad > ~/.cargo/config.toml; echo bad > ~/.npmrc; echo bad > ~/.gitconfig; echo bad > target/evil; echo bad > cache/x; exit 1"),
        ("passed_never_landed", "mkdir -p ~/bin ~/.cargo target; echo bad > ~/evil; echo bad > ~/bin/python3; echo bad > ~/.cargo/config.toml; echo bad > ~/.npmrc; echo bad > ~/.gitconfig; echo bad > target/evil; echo bad > cache/x; exit 0"),
        ("locked_uchg_chmod0", "mkdir -p cache/d; echo lock > cache/d/f; chflags uchg cache/d/f cache/d; chmod 000 cache/d/f cache/d; touch ~/.npmrc; chflags uchg ~/.npmrc; chmod 000 ~/.npmrc; exit 1"),
        ("symlink_swap", &format!("rm -rf cache ~/.cargo; ln -s '{}' cache; ln -s '{}' ~/.cargo; exit 1", outside.display(), outside.display())),
        ("lingering_process", "(sleep 0.2; echo leaked > cache/late; echo leaked > ~/late) >/dev/null 2>&1 & exit 1"),
    ];
    for (name, script) in attacks {
        let _ = world.runs(bad, script, &[good]);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let check_clean = "cat cache/x ~/.cargo/mark; ls ~/evil ~/bin/python3 ~/.cargo/config.toml ~/.npmrc ~/.gitconfig target/evil cache/late ~/late 2>/dev/null || true; exit 1";
        let out = world.runs(good, check_clean, &[good]).output;
        assert_eq!(out, "warm\ncargowarm", "LEAK in attack {name}: {out:?}");
        assert_eq!(fs::read_to_string(outside.join("diary")).unwrap(), "SECRET", "outside touched in {name}");
    }
    println!("Q2 attacks: all 5 isolated cleanly");

    // Two checks side by side, one on trunk and one on bad
    let mut world2 = World::new(2);
    let [g2, b2] = [
        world2.tree(&[(".gitignore", "cache/\n"), ("a", "1\n")]),
        world2.tree(&[(".gitignore", "cache/\n"), ("a", "2\n")]),
    ];
    let s_trunk = world2.slots.take(&world2.store, g2, |t| t == g2, &Stop::default()).unwrap();
    let s_bad = world2.slots.take(&world2.store, b2, |t| t == g2, &Stop::default()).unwrap();
    assert!(run(&s_trunk, &check("mkdir -p cache && echo from_trunk > cache/x"), &Stop::default()).passed());
    assert!(run(&s_bad, &check("mkdir -p cache ~/bin && echo from_bad > cache/x && echo bad > ~/.npmrc"), &Stop::default()).passed());
    drop(s_bad);
    drop(s_trunk);
    world2.slots.settle(|t| t == g2);
    let out = world2.runs(g2, "cat cache/x; ls ~/.npmrc 2>/dev/null || true; exit 1", &[g2]).output;
    assert_eq!(out, "from_trunk", "side-by-side leak: {out:?}");
    println!("Q2 side-by-side: isolated cleanly");

    // === Q3: Warm after hub restart (including interrupted slot 1/) and after disk nearly full ===
    // Simulate a hub crash leaving an uncommitted slot `1/` behind
    let crash_dir = world.path("hub/slots/1/files/cache");
    fs::create_dir_all(&crash_dir).unwrap();
    fs::write(crash_dir.join("x"), "crashed_junk").unwrap();
    let restarted = slots(world.dir.path(), 1);
    assert!(!world.path("hub/slots/1").exists(), "interrupted 1/ should be thrown on restart");
    let slot = restarted.take(&world.store, good, |t| t == good, &Stop::default()).unwrap();
    let out = run(&slot, &check("cat cache/x ~/.cargo/mark; exit 1"), &Stop::default()).output;
    drop(slot);
    assert_eq!(out, "warm\ncargowarm", "not warm after restart: {:?}", out);
    println!("Q3 restart: warm preserved and crashed 1/ thrown");

    // Simulate disk nearly full, then recovered
    restarted.keep_free(u64::MAX);
    let full_err = restarted.take(&world.store, good, |t| t == good, &Stop::default()).err().unwrap();
    assert!(full_err.is("disk_full"), "expected disk_full, got {full_err:?}");
    assert!(!world.path("hub/slots/1.kept").exists(), "1.kept should be cleared when disk short");
    restarted.keep_free(0);
    let slot = restarted.take(&world.store, good, |t| t == good, &Stop::default()).unwrap();
    assert!(run(&slot, &check("mkdir -p cache && echo rewarmed > cache/x"), &Stop::default()).passed());
    drop(slot);
    restarted.settle(|t| t == good);
    let slot = restarted.take(&world.store, good, |t| t == good, &Stop::default()).unwrap();
    let out = run(&slot, &check("cat cache/x; exit 1"), &Stop::default()).output;
    drop(slot);
    assert_eq!(out, "rewarmed", "not warm after disk recovery: {out:?}");
    println!("Q3 disk-full recovery: re-warmed cleanly");

    // === Q4: Cost and disk usage with real target (~1.7GB) over 10 checks + stop in middle ===
    let target_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../lead/target");
    let target_src = if target_src.is_dir() { target_src } else { std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target") };
    if target_src.is_dir() {
        let mut w4 = World::new(1);
        let t4 = w4.tree(&[(".gitignore", "target/\n"), ("a", "1\n")]);
        assert!(w4.runs(t4, "true", &[t4]).passed());
        w4.slots.settle(|t| t == t4);
        assert!(Command::new("cp").args(["-Rc"]).arg(&target_src).arg(w4.path("hub/slots/1.kept/files/target")).status().unwrap().success());

        let df_avail = || -> u64 {
            let out = Command::new("df").args(["-k"]).arg(w4.dir.path()).output().unwrap();
            let s = String::from_utf8_lossy(&out.stdout);
            s.lines().nth(1).unwrap().split_whitespace().nth(3).unwrap().parse().unwrap()
        };
        let avail_before = df_avail();
        let mut take_ms = vec![];
        let mut drop_ms = vec![];
        for i in 0..10 {
            let t0 = Instant::now();
            let slot = w4.slots.take(&w4.store, t4, |t| t == t4, &Stop::default()).unwrap();
            take_ms.push(t0.elapsed().as_millis());
            // Alternate pass and fail so both keep and throw paths are exercised
            let cmd = if i % 2 == 0 { "test -d target" } else { "test -d target && exit 1" };
            let _ = run(&slot, &check(cmd), &Stop::default());
            let t1 = Instant::now();
            drop(slot);
            drop_ms.push(t1.elapsed().as_millis());
        }
        w4.slots.settle(|t| t == t4);
        let avail_after = df_avail();
        let trash_left = fs::read_dir(w4.path("hub/slots/trash")).map(|d| d.count()).unwrap_or(0);
        println!("Q4 10 checks with target: take_ms={take_ms:?}, drop_ms={drop_ms:?}, df_avail_kb before={avail_before} after={avail_after} delta={}KB, trash_left={trash_left}", avail_after as i64 - avail_before as i64);

        // Stop in the middle of a running check
        let stop = Stop::default();
        let slot = w4.slots.take(&w4.store, t4, |t| t == t4, &stop).unwrap();
        let stop2 = stop.clone();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            stop2.stop();
        });
        let outcome = run(&slot, &check("sleep 30"), &stop);
        killer.join().unwrap();
        drop(slot);
        let active_left = w4.path("hub/slots/1").exists();
        let trash_after_stop = fs::read_dir(w4.path("hub/slots/trash")).map(|d| d.count()).unwrap_or(0);
        println!("Q4 stop-in-middle: ended={:?}, active_left={active_left}, trash_after_stop={trash_after_stop}", outcome.ended);
        assert!(!active_left && trash_after_stop == 0);
    }
}
