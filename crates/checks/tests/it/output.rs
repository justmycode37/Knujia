use super::*;

#[test]
fn a_long_output_comes_down_to_the_lines_that_tell() {
    let output = World::new(1).says(
        "seq 1 5000 | sed 's/^/test number /;s/$/ ... ok/'; printf '\\033[31merror[E0308]\\033[0m: mismatched types\\n --> src/a.rs:7:3\\n  expected u32\\n'; seq 1 90000 | sed 's/^/compiling /'; echo 'test result: FAILED. 1 failed'",
    );
    let lines: Vec<_> = output.lines().collect();
    assert!(lines.len() <= 45, "{}", lines.len());
    let at = lines.iter().position(|l| *l == "error[E0308]: mismatched types").expect(&output);
    assert_eq!(lines[at + 1..at + 3], [" --> src/a.rs:7:3", "  expected u32"]);
    assert_eq!(*lines.last().unwrap(), "test result: FAILED. 1 failed");
}

#[test]
fn files_have_the_names_they_have_in_the_project() {
    let output = World::new(1).says("echo \"at mine (file://$PWD/src/a.js:1)\"; echo ' at theirs (node:internal/test:2)'; echo \"$PWD/b.rs:3\"");
    assert_eq!(output, "at mine (src/a.js:1)\nb.rs:3");
}

#[test]
fn an_output_can_be_anything() {
    let mut world = World::new(1);
    let output = world.says("head -c 3000000 /dev/zero | tr '\\0' 'x'; head -c 300000 /dev/urandom; yes error | head -c 3000000");
    assert!(output.len() < 40 * 1300, "{}", output.len());
    assert_eq!(world.says("printf ' 10%%\\r 50%%\\r100%%\\n\\n\\n\\nend\\n\\n'"), "100%\n\nend");
}

/// Whoever tests colours fails if they are turned off.
#[test]
fn colours_are_not_turned_off_but_taken_out() {
    let mut world = World::new(1);
    assert_eq!(world.says("printf '\\033[31mred\\033[0m %s' ${NO_COLOR-unset}"), "red unset");
}

/// Its own words don't say that it is the walls, and what works instead.
#[test]
fn a_check_that_needs_what_the_walls_take_away_hears_what_works_instead() {
    let mut world = World::new(1);
    for (says, hint) in [("CoreSimulatorService connection became invalid.", "from your own directory"), ("webkit.launch: Target closed", "Chromium and Firefox do"), ("sandbox-exec: sandbox_apply: Operation not permitted", "--disable-sandbox"), ("rm: x: Operation not permitted", "only below their directory")] {
        let outcome = world.check(&check(&format!("echo '{says}'; exit 1")));
        assert!(outcome.detail.contains(hint), "{outcome:?}");
    }
}
