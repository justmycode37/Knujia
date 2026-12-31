use super::*;

#[test]
fn a_check_that_passes_says_nothing() {
    let outcome = World::new(1).check(&check("cat a.txt"));
    assert_eq!((outcome.ended, &*outcome.detail, &*outcome.output), (Ended::Passed, "", ""));
}

#[test]
fn a_check_that_passes_tells_how_many_tests_ran() {
    let mut world = World::new(1);
    assert_eq!(world.check(&check("echo 'test result: ok. 12 passed; 1 ignored'")).ran, Some(12));
    assert_eq!(world.check(&check("echo fine")).ran, None);
}

#[test]
fn a_check_that_fails_says_why() {
    let mut world = World::new(1);
    let outcome = world.check(&check("echo out; echo err >&2; exit 3"));
    assert_eq!((outcome.ended, &*outcome.detail, &*outcome.output), (Ended::Failed, "Exit code 3.", "out\nerr"));
    let outcome = world.check(&check("kill -SEGV $$"));
    assert_eq!((outcome.ended, &*outcome.detail), (Ended::Failed, "Killed by signal 11."));
    let outcome = world.check(&check("no-such-tool --now"));
    assert_eq!(outcome.ended, Ended::Failed);
    assert!(outcome.detail.contains("not found") && outcome.output.contains("no-such-tool"), "{outcome:?}");
}

#[test]
fn a_check_that_something_killed_says_nothing_about_the_snapshot() {
    let mut world = World::new(1);
    for line in ["kill -9 $$", "sh -c 'kill -9 $$'; exit $?"] {
        assert_eq!(world.check(&check(line)).ended, Ended::NotRun, "{line}");
    }
}

#[test]
fn without_room_nothing_begins_and_the_idle_slots_go() {
    let mut world = World::new(2);
    let tree = world.tree(&[("a", "1")]);
    assert!(world.check(&check("true")).passed());
    let slots = world.path("hub/slots");
    let there = || fs::read_dir(&slots).unwrap().count();
    assert!(there() > 0);
    world.slots.keep_free(u64::MAX);
    assert!(world.slots.take(&world.store, tree, |_| false, &Stop::default()).err().unwrap().is("disk_full"));
    assert_eq!(there(), 0);
    world.slots.keep_free(0);
    assert!(world.check(&check("true")).passed());
}

/// It may go on writing, and the hub needs the last of it.
#[test]
fn a_check_ends_before_the_disk_is_full() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    let slot = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
    world.slots.keep_free(u64::MAX);
    let outcome = run(&slot, &check("sleep 60"), &Stop::default());
    assert_eq!((outcome.ended, &*outcome.detail), (Ended::NoDisk, "The disk was full."));
}

/// A disk of its own, in memory. Gone when dropped.
#[cfg(target_os = "macos")]
struct SmallDisk {
    device: String,
    dir: tempfile::TempDir,
}

#[cfg(target_os = "macos")]
impl SmallDisk {
    fn new(mb: usize) -> SmallDisk {
        let out = Command::new("hdiutil").args(["attach", "-nomount", &format!("ram://{}", mb * 2048)]).output().unwrap();
        let disk = SmallDisk { device: String::from_utf8(out.stdout).unwrap().trim().into(), dir: tempfile::tempdir().unwrap() };
        assert!(Command::new("newfs_hfs").arg(&disk.device).output().unwrap().status.success());
        assert!(Command::new("mount").args(["-t", "hfs", "-o", "nobrowse", &disk.device]).arg(disk.dir.path()).status().unwrap().success());
        disk
    }
}

#[cfg(target_os = "macos")]
impl Drop for SmallDisk {
    fn drop(&mut self) {
        _ = Command::new("umount").arg("-f").arg(self.dir.path()).status();
        _ = Command::new("hdiutil").args(["detach", "-quiet", &self.device]).status();
    }
}

/// Whatever it says itself, and also if it has cleaned up behind itself.
#[cfg(target_os = "macos")]
#[test]
fn a_check_that_fills_the_disk_is_not_the_works_fault() {
    // Behind a wall nobody formats a disk.
    if inside() {
        return;
    }
    let disk = SmallDisk::new(40);
    let mut world = World::new(1);
    world.slots = Slots::new(&disk.dir.path().join("slots"), 1, &world.path("home"), &[]).unwrap();
    let outcome = world.check(&check("dd if=/dev/zero of=big bs=1m; echo the test failed; exit 1"));
    assert_eq!((outcome.ended, &*outcome.detail), (Ended::NoDisk, "The disk was full."), "{outcome:?}");
    let outcome = world.check(&check("dd if=/dev/zero of=big bs=1m; sleep 600; rm big; exit 1"));
    assert_eq!(outcome.ended, Ended::NoDisk, "{outcome:?}");
    // Its slot went at once, so there is room again, and what really fails still counts.
    assert_eq!(world.check(&check("exit 1")).ended, Ended::Failed);
    // Somebody else has filled it.
    let mut films = fs::File::create(disk.dir.path().join("films")).unwrap();
    while films.write_all(&[0; 1 << 20]).is_ok() {}
    let tree = world.tree(&[("a", "1")]);
    assert!(world.slots.take(&world.store, tree, |_| false, &Stop::default()).err().unwrap().is("disk_full"));
}

#[test]
fn a_check_that_takes_too_long_is_ended_with_everything_it_started() {
    let mut world = World::new(1);
    // On a busy computer a second can be over before its first word.
    let says = [1, 5, 30, 300].into_iter().find_map(|limit| {
        let outcome = world.check(&Check { timeout_s: limit, ..check("sleep 60 & echo $!; echo so far; wait") });
        assert!(outcome.ended == Ended::TimedOut && outcome.detail.starts_with(&format!("Stopped after {limit} s, the limit for this check. ")), "{}", outcome.detail);
        outcome.output.strip_suffix("\nso far").map(String::from)
    });
    assert!(gone(&says.unwrap()));
}

#[test]
fn a_check_nobody_needs_any_more_is_ended() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    let stop = Stop::default();
    let slot = world.slots.take(&world.store, tree, |_| false, &stop).unwrap();
    let switch = stop.clone();
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        switch.stop();
    });
    let outcome = run(&slot, &check("sleep 60"), &stop);
    later.join().unwrap();
    assert!(outcome.ended == Ended::Stopped, "{outcome:?}");
    // The slot is still taken, and waiting for another one ends as well.
    assert!(world.slots.take(&world.store, tree, |_| false, &stop).err().unwrap().is("stopped"));
}

#[test]
fn what_a_check_leaves_running_ends_with_it() {
    let mut world = World::new(1);
    let output = world.says("sleep 60 & echo $!");
    assert!(gone(&output), "{output}");
    if !inside() {
        // It gets away from its process group and holds on to the output, and is found anyway.
        let output = world.says("perl -e 'use POSIX; exit if fork; setsid; exit if fork; $|=1; open F, q(>pid); print F $$; close F; exec qw(sleep 60)'; until [ -s pid ]; do sleep 0.02; done; cat pid");
        assert!(!output.is_empty() && gone(&output), "{output}");
        // Nor does it help to forget where it comes from.
        let output = world.says("env -i PATH=$PATH perl -e 'use POSIX; exit if fork; setsid; exit if fork; $|=1; open F, q(>pid2); print F $$; close F; exec qw(env -i sleep 60)'; until [ -s pid2 ]; do sleep 0.02; done; cat pid2");
        assert!(!output.is_empty() && gone(&output), "{output}");
    }
}

#[test]
fn a_check_has_no_input_and_no_terminal() {
    let output = World::new(1).says("cat; test -t 0 || echo none; echo hi > /dev/tty && echo tty");
    assert!(output.starts_with("none") && !output.ends_with("\ntty"), "{output}");
}

#[test]
fn a_measurement_gives_a_number() {
    let mut world = World::new(1);
    let measure = Some(Measure { unit: "ms".into(), goal: 5.0, more: false, wish: None });
    let number = world.check(&Check { measure: measure.clone(), ..check("echo 'run 1: 7 ms'; echo 'p99: 4.25 ms.'; echo done") });
    assert_eq!((number.ended, number.number), (Ended::Passed, Some(4.25)));
    assert_eq!(world.check(&Check { measure, ..check("echo fast") }).ended, Ended::Failed);
}

/// Not a test of its own: the hub that `a_killed_hub_leaves_nothing_running` kills.
#[test]
fn hub_to_be_killed() {
    let Some(dir) = std::env::var_os("KNUJIA_TEST_HUB") else { return };
    let mut store = World::new(1);
    let tree = store.tree(&[("a", "1")]);
    let slot = slots(dir.as_ref(), 1).take(&store.store, tree, |_| false, &Stop::default()).unwrap();
    run(&slot, &check("sleep 60 & echo $! > pid1; perl -e 'use POSIX; exit if fork; setsid; open F, \">pid2\"; print F $$; close F; exec qw(sleep 60)'; wait"), &Stop::default());
}

#[test]
fn a_killed_hub_leaves_nothing_running() {
    let world = World::new(1);
    let mut hub = Command::new(std::env::current_exe().unwrap()).args(["--exact", "it::endings::hub_to_be_killed"]).env("KNUJIA_TEST_HUB", world.dir.path()).stdout(std::process::Stdio::null()).spawn().unwrap();
    let pid = |name: &str| fs::read_to_string(world.path("hub/slots/1/files").join(name)).ok().filter(|text| !text.trim().is_empty());
    let (child, daemon) = (wait_for("the child", || pid("pid1")), wait_for("the daemon", || pid("pid2")));
    assert!(running(child.trim()));
    hub.kill().unwrap();
    hub.wait().unwrap();
    assert!(gone(child.trim()));
    if inside() {
        _ = Command::new("kill").args(["-9", daemon.trim()]).status();
    } else {
        // What has left its group ends when the next hub begins.
        slots(world.dir.path(), 1);
        assert!(gone(daemon.trim()));
    }
}

#[test]
fn a_check_gets_a_clean_environment() {
    let output = World::new(1).says("env");
    let names: Vec<_> = output.lines().map(|l| l.split('=').next().unwrap()).collect();
    assert!(names.contains(&"HOME") && names.contains(&"CI"));
    assert!(!names.iter().any(|name| name.starts_with("CARGO") || name.starts_with("CLAUDE")), "{names:?}");
}

/// Its watcher would give it a second only, and remove what the next one in its place has just got. So
/// it must not notice that the end has come.
#[test]
fn whoever_is_given_time_to_end_has_it() {
    let world = World::new(1);
    let (ready, is_ready) = std::sync::mpsc::channel();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "trap 'sleep 1.3; echo saved > work; exit' TERM; echo; while :; do sleep 0.01; done"]).current_dir(world.path("home"));
    let mut group = Group::start(command, &world.path("home"), move |mut says| {
        _ = says.read_exact(&mut [0]);
        _ = ready.send(());
        _ = says.read_to_end(&mut vec![]);
    }).unwrap();
    is_ready.recv().unwrap();
    group.end(Duration::from_secs(300));
    assert_eq!(fs::read_to_string(world.path("home/work")).unwrap(), "saved\n");
}

/// Whoever leaves the group doesn't get its signals, and the end waited for that for ever.
#[test]
fn a_command_that_leaves_its_group_and_ignores_everything_ends_too() {
    let world = World::new(1);
    let (ready, is_ready) = std::sync::mpsc::channel();
    let mut command = Command::new("perl");
    command.args(["-e", "use POSIX; $SIG{$_} = 'IGNORE' for qw(HUP INT QUIT TERM); setsid; $| = 1; print 1; sleep 60"]);
    let mut group = Group::start(command, &world.path("home"), move |mut says| {
        _ = says.read_exact(&mut [0]);
        _ = ready.send(());
        _ = says.read_to_end(&mut vec![]);
    }).unwrap();
    is_ready.recv().unwrap();
    let asked = Instant::now();
    group.end(Duration::from_millis(20));
    assert!(asked.elapsed() < Duration::from_secs(30));
}
