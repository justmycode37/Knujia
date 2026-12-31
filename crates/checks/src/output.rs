//! Finds the lines that say why a command failed. An agent pays for every line it reads, and the
//! reason is rarely at the very end.

use knujia_core::reply::short;
use std::path::Path;

const LINES: usize = 28;

/// Lines that name the reason. Compared in lower case.
const STRONG: [&str; 17] = [
    "error:", "error[", "error ts", "panicked at", "assertion", "assert ", "failed:", "fail ", "fail:", "fatal", "exception", "traceback", "not ok", "✗", "✕", "undefined reference", "segmentation",
];
const WEAK: [&str; 10] = ["error", "fail", "expected", "actual", "cannot", "can't", "not found", "denied", "not permitted", "no such"];
/// What a summary of a success looks like.
const FINE: [&str; 6] = ["0 failed", "0 failures", "0 errors", "no errors", "... ok", "warning"];

/// Where languages and packages call each other. Nobody can change anything there.
const FOREIGN: [&str; 5] = ["node:internal/", "/node_modules/", "/rustc/", "java.base/", "/usr/local/go/src/"];

/// The lines of an output that tell the most, in their order, with gaps marked. Files in `dir`, where
/// the command ran, are named as they are in the project.
pub fn telling(output: &[u8], dir: &Path) -> String {
    let dir = format!("{}/", dir.display());
    let text = String::from_utf8_lossy(output).replace(&format!("file://{dir}"), "").replace(&dir, "");
    let foreign = |line: &str| line.trim_start().starts_with("at ") && FOREIGN.iter().any(|place| line.contains(place));
    let is_rule = |line: &str| line.len() >= 8 && line.bytes().all(|b| matches!(b, b'=' | b'-' | b'_' | b'*'));
    let mut lines: Vec<String> = text.split('\n').filter(|line| !foreign(line)).map(plain).map(|line| if is_rule(&line) { String::new() } else { line }).collect();
    lines.dedup_by(|a, b| a == b && a.is_empty());
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let weight = |line: &String| {
        let low = line.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
        if has(&FINE) { 0 } else if has(&STRONG) { 2 } else { has(&WEAK) as u8 }
    };
    let mut keep = vec![lines.len() <= LINES; lines.len()];
    let mut left = LINES;
    let mut add = |range: std::ops::Range<usize>| {
        let end = range.end.min(keep.len());
        for keep in keep[range.start..end].iter_mut().filter(|keep| !**keep).take(left) {
            *keep = true;
            left -= 1;
        }
    };
    if lines.len() > LINES {
        add(lines.len() - 6..lines.len());
        let weights: Vec<u8> = lines.iter().map(weight).collect();
        // The first reason often causes the rest, so it gets the most room.
        for wanted in [2, 1] {
            let mut room = 9;
            for i in (0..lines.len()).filter(|i| weights[*i] == wanted) {
                add(i.saturating_sub(1)..i + room);
                room = 4;
            }
        }
        // Nothing that looks like a reason: the end is the best guess.
        (0..lines.len()).rev().for_each(|i| add(i..i + 1));
    }
    let mut out = String::new();
    let mut gap = 0;
    for (line, keep) in lines.iter().zip(keep) {
        if !keep {
            gap += 1;
            continue;
        }
        if gap > 0 {
            out += &format!("[{gap} lines]\n");
            gap = 0;
        }
        out += line;
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out
}

/// A line as it would look on a terminal in the end, without colours.
pub fn plain(line: &str) -> String {
    let line = line.trim_end();
    let line = line.rsplit('\r').next().unwrap_or(line);
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.next_if_eq(&'[').is_some() => _ = chars.find(|c| c.is_ascii_alphabetic()),
            '\x1b' if chars.next_if_eq(&']').is_some() => _ = chars.find(|c| *c == '\x07' || *c == '\\'),
            '\x1b' => _ = chars.next(),
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
        if out.len() > 2000 {
            break;
        }
    }
    short(out.trim_end(), 220)
}

/// The last number in an output: "p99: 4.25 ms" gives 4.25.
pub fn last_number(output: &[u8]) -> Option<f64> {
    let text = String::from_utf8_lossy(output);
    let lines = text.lines().rev().map(plain);
    lines.into_iter().find_map(|line| {
        line.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).rev().find_map(|word| word.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite()))
    })
}

/// How many tests a command says it has run, all its summaries together. Nearly every runner says
/// it, as "57 passed", "# pass 57" or "Tests run: 57, Skipped: 2". `None` if it says nothing. One that
/// failed counts as little as one that was left out: a runner can be told to go on all the same.
pub fn ran(output: &[u8]) -> Option<i64> {
    let text = String::from_utf8_lossy(output).to_lowercase();
    let (mut passed, mut all, mut left_out) = (None, None, 0);
    let add = |sum: &mut Option<i64>, more: Option<i64>| *sum = more.map(|n| sum.unwrap_or(0) + n).or(*sum);
    // Files are no tests, and what is announced hasn't run yet.
    for line in text.lines().filter(|l| l.len() < 300 && !["files", "suites", "running", "collected"].iter().any(|w| l.contains(w))) {
        let line = plain(line);
        add(&mut passed, beside(&line, &["passed", "passing", "pass"]));
        add(&mut all, beside(&line, &["tests", "test", "examples", "runs", "run"]));
        left_out += beside(&line, &["skipped", "pending", "ignored", "skips", "disabled", "incomplete"]).unwrap_or(0);
        if line.contains("fail") {
            left_out += beside(&line, &["failures", "failure"]).unwrap_or(0) + beside(&line, &["errors", "error"]).unwrap_or(0);
        }
    }
    passed.or(all.map(|n| (n - left_out).max(0)))
}

/// The number that stands next to one of these words: before it, or behind it in "Skipped: 2". What
/// is below zero or above four billion counts no tests, and is none. So no sum of them is too big.
fn beside(line: &str, names: &[&str]) -> Option<i64> {
    let words: Vec<&str> = line.split([' ', ',', ';', '(', ')', '|', '\t']).filter(|w| !w.is_empty()).collect();
    let count = |word: &str| word.parse::<u32>().ok().map(i64::from);
    let number = |at: usize| count(words.get(at)?.trim_end_matches('.'));
    words.iter().enumerate().find_map(|(i, word)| {
        let (name, value) = word.split_once(['=', ':']).unwrap_or((word, ""));
        if !names.contains(&name.trim_end_matches('.')) {
            return None;
        }
        let behind = || count(value).or_else(|| number(i + 1));
        if name.len() < word.len() { behind() } else { i.checked_sub(1).and_then(number).or_else(behind) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_runner_says_how_many_tests_ran() {
        for (output, wanted) in [
            ("4294967295 tests, 4294967295 skipped\n9 tests, 9 skipped", Some(0)),
            ("running 7 tests\ntest a ... ok\ntest result: ok. 6 passed; 0 failed; 1 ignored\n\ntest result: ok. 4 passed; 0 failed", Some(10)),
            ("collected 60 items\n\x1b[32m===== 57 passed, 2 skipped, 1 xfailed in 1.20s =====\x1b[0m", Some(57)),
            ("Ran 12 tests in 0.001s\n\nOK (skipped=3)", Some(9)),
            (" Test Files  3 passed (3)\n      Tests  40 passed | 1 skipped (41)\n   Duration  1.20s", Some(40)),
            ("Test Suites: 3 passed, 3 total\nTests:       1 skipped, 40 passed, 41 total", Some(40)),
            ("  12 passing (30ms)\n  1 pending", Some(12)),
            ("# tests 12\n# suites 2\n# pass 11\n# skipped 1", Some(11)),
            ("ℹ tests 12\nℹ pass 12", Some(12)),
            ("12 examples, 0 failures, 1 pending", Some(11)),
            ("12 examples, 1 failure", Some(11)),
            ("Ran 12 tests in 0.001s\n\nFAILED (failures=2, errors=1)", Some(9)),
            ("Tests run: 12, Failures: 3, Errors: 1, Skipped: 1", Some(7)),
            ("12 runs, 30 assertions, 0 failures, 0 errors, 1 skips", Some(11)),
            ("OK (12 tests, 30 assertions)", Some(12)),
            ("Tests: 12, Assertions: 30, Skipped: 1.", Some(11)),
            ("[INFO] Tests run: 12, Failures: 0, Errors: 0, Skipped: 1", Some(11)),
            ("Passed!  - Failed:     0, Passed:    11, Skipped:     1, Total:    12", Some(11)),
            ("Executed 12 tests, with 0 failures (0 unexpected)", Some(12)),
            ("ok | 12 passed | 0 failed (30ms)", Some(12)),
            ("ok  \texample.com/a\t0.1s\nBUILD SUCCESSFUL in 3s", None),
            ("9223372036854775808 passed", None),
            ("-3 passed, 4 passing", Some(4)),
            ("", None),
        ] {
            assert_eq!(ran(output.as_bytes()), wanted, "{output}");
        }
        ran(&b"99999999999999999999999 passed = : ( 7 passed".repeat(10_000));
    }

    #[test]
    fn telling_drops_separator_bars_and_caps_lines() {
        let mut raw = String::new();
        for i in 0..8 {
            raw += &format!("{}\nFAIL: test_{i}\n{}\nTraceback:\n  File \"t.py\", line {i}\nAssertionError: bad {i}\n", "=".repeat(70), "-".repeat(70));
        }
        let out = telling(raw.as_bytes(), Path::new("/tmp/x"));
        assert!(!out.contains("======") && !out.contains("------"), "{out}");
        assert!(out.contains("FAIL: test_0") && out.contains("AssertionError: bad 0"), "{out}");
        assert!(out.lines().count() <= LINES + 4, "{out}");
    }
}
