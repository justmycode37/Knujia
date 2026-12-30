use super::*;

#[test]
fn a_check_that_passes_says_nothing() {
    let outcome = World::new(1).check(&check("cat a.txt"));
    assert_eq!((outcome.ended, &*outcome.detail, &*outcome.output), (Ended::Passed, "", ""));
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
fn a_check_that_takes_too_long_is_ended_with_everything_it_started() {
    let mut world = World::new(1);
    let outcome = world.check(&Check { timeout_s: 1, ..check("sleep 60 & echo $!; echo so far; wait") });
    assert_eq!((outcome.ended, &*outcome.detail), (Ended::TimedOut, "Stopped after 1 s, the limit for this check."));
    let (pid, rest) = outcome.output.split_once('\n').unwrap();
    assert_eq!(rest, "so far");
    assert!(gone(pid));
}

#[test]
fn a_check_nobody_needs_any_more_is_ended() {
    let mut world = World::new(1);
    let tree = world.tree(&[("a", "1")]);
    let stop = Stop::default();
    let slot = world.slots.take(&world.store, tree, &stop).unwrap();
    let switch = stop.clone();
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        switch.stop();
    });
    let outcome = run(&slot, &check("sleep 60"), &stop);
    later.join().unwrap();
    assert!(outcome.ended == Ended::Stopped, "{outcome:?}");
    // The slot is still taken, and waiting for another one ends as well.
    assert!(world.slots.take(&world.store, tree, &stop).err().unwrap().is("stopped"));
}

#[test]
fn what_a_check_leaves_running_ends_with_it() {
    let mut world = World::new(1);
    let output = world.says("sleep 60 & echo $!");
    assert!(gone(&output), "{output}");
    if !sandboxed() {
        // It gets away from its process group and holds on to the output, and is found anyway.
        let output = world.says("perl -e 'use POSIX; exit if fork; setsid; exit if fork; $|=1; open F, q(>pid); print F $$; close F; exec qw(sleep 60)'; until [ -s pid ]; do sleep 0.02; done; cat pid");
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
    let slot = slots(dir.as_ref(), 1).take(&store.store, tree, &Stop::default()).unwrap();
    run(&slot, &check("sleep 60 & echo $! > pid1; perl -e 'use POSIX; exit if fork; setsid; open F, \">pid2\"; print F $$; close F; exec qw(sleep 60)'; wait"), &Stop::default());
}

#[test]
fn a_killed_hub_leaves_nothing_running() {
    let world = World::new(1);
    let mut hub = Command::new(std::env::current_exe().unwrap()).args(["--exact", "endings::hub_to_be_killed"]).env("KNUJIA_TEST_HUB", world.dir.path()).stdout(std::process::Stdio::null()).spawn().unwrap();
    let pid = |name: &str| fs::read_to_string(world.path("hub/slots/1/files").join(name)).ok().filter(|text| !text.trim().is_empty());
    let (child, daemon) = (wait_for("the child", || pid("pid1")), wait_for("the daemon", || pid("pid2")));
    assert!(running(child.trim()));
    hub.kill().unwrap();
    hub.wait().unwrap();
    assert!(gone(child.trim()));
    if sandboxed() {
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
