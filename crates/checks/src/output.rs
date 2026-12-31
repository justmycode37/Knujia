//! Finds the lines that say why a command failed. An agent pays for every line it reads, and the
//! reason is rarely at the very end.

use knujia_core::reply::short;
use std::path::Path;

const LINES: usize = 40;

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
    let mut lines: Vec<String> = text.split('\n').filter(|line| !foreign(line)).map(plain).collect();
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
fn plain(line: &str) -> String {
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
    short(out.trim_end(), 300)
}

/// The last number in an output: "p99: 4.25 ms" gives 4.25.
pub fn last_number(output: &[u8]) -> Option<f64> {
    let text = String::from_utf8_lossy(output);
    let lines = text.lines().rev().map(plain);
    lines.into_iter().find_map(|line| {
        line.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).rev().find_map(|word| word.trim_end_matches('.').parse().ok())
    })
}
