//! Finds the lines that say why a command failed. An agent pays for every line it reads, and the
//! reason is rarely at the very end.

#[cfg(test)]
use knujia_core::reply::short;
use std::borrow::Cow;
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

/// Printable ASCII plus `\t`: never needs escape stripping or UTF-8 decoding in [`plain_into`].
#[inline(always)]
fn is_plain_ascii(b: u8) -> bool {
    (b.wrapping_sub(0x20) < 0x5f) | (b == b'\t')
}

#[inline(always)]
fn is_digit(b: u8) -> bool {
    b.wrapping_sub(b'0') < 10
}

/// Offset of the first non-plain-ASCII byte, or `bytes.len()` if all bytes are plain ASCII.
#[inline]
fn first_non_plain_ascii(bytes: &[u8]) -> usize {
    let (chunks, rem) = bytes.as_chunks::<32>();
    let mut i = 0;
    for chunk in chunks {
        if !chunk.iter().fold(true, |ok, &b| ok & is_plain_ascii(b)) {
            return i + chunk.iter().position(|&b| !is_plain_ascii(b)).unwrap_or(0);
        }
        i += 32;
    }
    if rem.iter().fold(true, |ok, &b| ok & is_plain_ascii(b)) {
        return bytes.len();
    }
    i + rem.iter().position(|&b| !is_plain_ascii(b)).unwrap_or(0)
}

/// Last ASCII digit index in `bytes`, scanning 32-byte chunks backwards.
#[inline]
fn last_ascii_digit(bytes: &[u8]) -> Option<usize> {
    let mut end = bytes.len();
    while end >= 32 {
        let start = end - 32;
        let chunk = &bytes[start..end];
        if chunk.iter().fold(false, |found, &b| found | is_digit(b)) {
            return chunk.iter().rposition(|&b| is_digit(b)).map(|p| start + p);
        }
        end = start;
    }
    bytes[..end].iter().rposition(|&b| is_digit(b))
}

#[inline]
fn trim_end_fast(s: &str) -> &str {
    match s.as_bytes().last() {
        Some(&b) if b > 0x20 && b < 0x80 => s,
        _ => s.trim_end(),
    }
}

/// Truncates `out` in place to at most `max` chars with a trailing `…`, matching `short(out, max)`.
#[inline]
fn short_in_place(out: &mut String, max: usize) {
    if out.len() <= max {
        return;
    }
    let keep = max.saturating_sub(1);
    if out.is_ascii() {
        out.truncate(keep);
        out.push('…');
        return;
    }
    if let Some((idx, c)) = out.char_indices().nth(keep)
        && idx + c.len_utf8() < out.len()
    {
        out.truncate(idx);
        out.push('…');
    }
}

fn plain_slow(line: &str, out: &mut String) {
    out.clear();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if is_plain_ascii(b) {
            let max_take = 2001 - out.len();
            let avail = (bytes.len() - i).min(max_take);
            let run = 1 + first_non_plain_ascii(&bytes[i + 1..i + avail]);
            out.push_str(&line[i..i + run]);
            i += run;
        } else if b == b'\x1b' {
            i += 1;
            if i < bytes.len() {
                match bytes[i] {
                    b'[' => {
                        i += 1;
                        while i < bytes.len() {
                            let c = bytes[i];
                            i += 1;
                            if c.is_ascii_alphabetic() {
                                break;
                            }
                        }
                    }
                    b']' => {
                        i += 1;
                        while i < bytes.len() {
                            let c = bytes[i];
                            i += 1;
                            if c == 0x07 || c == b'\\' {
                                break;
                            }
                        }
                    }
                    _ => {
                        if let Some(c) = line[i..].chars().next() {
                            i += c.len_utf8();
                        }
                    }
                }
            }
        } else if b < 0x80 {
            i += 1;
        } else {
            let Some(c) = line[i..].chars().next() else { break };
            i += c.len_utf8();
            if !c.is_control() {
                out.push(c);
            }
        }
        if out.len() > 2000 {
            break;
        }
    }
    let trimmed_len = trim_end_fast(out).len();
    out.truncate(trimmed_len);
    short_in_place(out, 220);
}

/// Terminal-visible form of `line`, borrowing directly on clean ASCII `<= 220` bytes and otherwise
/// writing into `buf`.
fn plain_into<'a>(line: &'a str, buf: &'a mut String) -> &'a str {
    let line = trim_end_fast(line);
    if line.len() <= 2000 && first_non_plain_ascii(line.as_bytes()) == line.len() {
        if line.len() <= 220 {
            return line;
        }
        buf.clear();
        buf.push_str(&line[..219]);
        buf.push('…');
        return buf.as_str();
    }
    let line = match line.as_bytes().iter().rposition(|&b| b == b'\r') {
        Some(pos) => &line[pos + 1..],
        None => line,
    };
    let scan_len = line.len().min(2001);
    if first_non_plain_ascii(&line.as_bytes()[..scan_len]) == scan_len {
        let trimmed = if line.len() > 2000 { line[..2001].trim_ascii_end() } else { line };
        if trimmed.len() <= 220 {
            return trimmed;
        }
        buf.clear();
        buf.push_str(&trimmed[..219]);
        buf.push('…');
        return buf.as_str();
    }
    plain_slow(line, buf);
    buf.as_str()
}

/// A line as it would look on a terminal in the end, without colours.
fn plain(line: &str) -> String {
    let mut buf = String::new();
    plain_into(line, &mut buf).to_owned()
}

/// The last number in an output: "p99: 4.25 ms" gives 4.25.
pub fn last_number(output: &[u8]) -> Option<f64> {
    let mut end = output.len();
    let mut plain_buf = String::new();
    while let Some(digit_pos) = last_ascii_digit(&output[..end]) {
        let line_start = output[..digit_pos].iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
        let raw = match output[digit_pos..end].iter().position(|&b| b == b'\n') {
            Some(rel) => {
                let raw = &output[line_start..digit_pos + rel];
                raw.strip_suffix(b"\r").unwrap_or(raw)
            }
            None => &output[line_start..end],
        };
        let text = match std::str::from_utf8(raw) {
            Ok(s) => Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(raw),
        };
        let line = plain_into(&text, &mut plain_buf);
        if let Some(n) = line
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .rev()
            .find_map(|word| word.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite()))
        {
            return Some(n);
        }
        if line_start == 0 {
            break;
        }
        end = line_start;
    }
    None
}

const SWAR_HI: u64 = 0x8080_8080_8080_8080;
const SWAR_LO: u64 = 0x0101_0101_0101_0101;

#[inline(always)]
fn swar_eq(w: u64, byte: u8) -> u64 {
    let x = w ^ (SWAR_LO * u64::from(byte));
    x.wrapping_sub(SWAR_LO) & !x & SWAR_HI
}

#[inline(always)]
fn swar_digit(w: u64) -> u64 {
    let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
    !w & !(lo + 0x4646_4646_4646_4646) & (lo + 0x5050_5050_5050_5050) & SWAR_HI
}

#[inline(always)]
fn swar_non_plain(w: u64) -> u64 {
    let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
    let printable = !w & !(lo + SWAR_LO) & (lo + 0x6060_6060_6060_6060) & SWAR_HI;
    let tab = swar_eq(w, b'\t');
    !(printable | tab) & SWAR_HI
}

const SEP_RIGHT: u8 = 1;
const SEP_LEFT: u8 = 2;
const RAN_BYTE: [u8; 256] = {
    let mut t = [0u8; 256];
    t[b' ' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b',' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b';' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'(' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b')' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'|' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'\t' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'=' as usize] = SEP_LEFT;
    t[b':' as usize] = SEP_LEFT;
    // Line terminators act as right boundaries when scanning directly in the input buffer.
    t[b'\n' as usize] = SEP_RIGHT;
    t[b'\r' as usize] = SEP_RIGHT;
    t
};

#[inline]
fn check_u32_at(bytes: &[u8], start: usize) -> bool {
    let left_ok = if start == 0 {
        true
    } else {
        let prev = bytes[start - 1];
        if (RAN_BYTE[prev as usize] & SEP_LEFT) != 0 {
            true
        } else if prev == b'+' {
            start == 1 || (RAN_BYTE[bytes[start - 2] as usize] & SEP_LEFT) != 0
        } else {
            false
        }
    };
    if !left_ok {
        return false;
    }
    let mut end = start + 1;
    while end < bytes.len() && is_digit(bytes[end]) {
        end += 1;
    }
    while end < bytes.len() && bytes[end] == b'.' {
        end += 1;
    }
    end == bytes.len() || (RAN_BYTE[bytes[end] as usize] & SEP_RIGHT) != 0
}

#[inline]
fn word_has_u32(bytes: &[u8], base: usize, dm: u64, prev_was_digit: bool) -> bool {
    let prev_dm = (dm << 8) | if prev_was_digit { 0x80 } else { 0 };
    let mut starts = dm & !prev_dm;
    while starts != 0 {
        let lane = (starts.trailing_zeros() >> 3) as usize;
        if check_u32_at(bytes, base + lane) {
            return true;
        }
        starts &= starts - 1;
    }
    false
}

/// Yields `(raw_line, has_digit, all_plain_ascii, has_standalone_u32)` in a single SWAR pass,
/// matching `String::from_utf8_lossy(output).lines()` byte-for-byte.
#[inline]
fn next_ran_line<'a>(rest: &mut &'a [u8]) -> Option<(&'a [u8], bool, bool, bool)> {
    let bytes = *rest;
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut has_digit = false;
    let mut non_plain = false;
    let mut maybe_u32 = false;
    let mut prev_was_digit = false;
    let (chunks, tail) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let w = u64::from_le_bytes(*chunk);
        let lf = swar_eq(w, b'\n');
        if lf != 0 {
            let lane = (lf.trailing_zeros() >> 3) as usize;
            let end = i + lane;
            let line = &bytes[..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.len() > i {
                let mask = (1u64 << ((line.len() - i) * 8)) - 1;
                let dm = swar_digit(w) & mask;
                if dm != 0 {
                    has_digit = true;
                    if !maybe_u32 && !non_plain {
                        maybe_u32 = word_has_u32(bytes, i, dm, prev_was_digit);
                    }
                }
                non_plain |= (swar_non_plain(w) & mask) != 0;
            }
            *rest = &bytes[end + 1..];
            return Some((line, has_digit, !non_plain, maybe_u32));
        }
        let dm = swar_digit(w);
        non_plain |= swar_non_plain(w) != 0;
        if dm != 0 {
            has_digit = true;
            if !maybe_u32 && !non_plain {
                maybe_u32 = word_has_u32(bytes, i, dm, prev_was_digit);
            }
            prev_was_digit = (dm & (0x80u64 << 56)) != 0;
        } else {
            prev_was_digit = false;
        }
        i += 8;
    }
    for (j, &b) in tail.iter().enumerate() {
        if b == b'\n' {
            let end = i + j;
            let line = &bytes[..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            *rest = &bytes[end + 1..];
            return Some((line, has_digit, !non_plain, maybe_u32));
        }
        let d = is_digit(b);
        if d {
            has_digit = true;
            if !maybe_u32 && !non_plain && !prev_was_digit {
                maybe_u32 = check_u32_at(bytes, i + j);
            }
        }
        prev_was_digit = d;
        non_plain |= !is_plain_ascii(b);
    }
    *rest = &[];
    Some((bytes, has_digit, !non_plain, maybe_u32))
}

#[derive(Default)]
struct RanCounts {
    passed: Option<i64>,
    all: Option<i64>,
    skipped: Option<i64>,
    failures: Option<i64>,
    errors: Option<i64>,
}

/// Single-pass extraction of all runner count categories without allocating a token `Vec`.
/// Preserves the first-match semantics of scanning each keyword group independently.
fn scan_ran_line(line: &str) -> RanCounts {
    let mut out = RanCounts::default();
    let mut has_fail: Option<bool> = None;
    let count = |word: &str| word.parse::<u32>().ok().map(i64::from);
    let number = |word: Option<&str>| count(word?.trim_end_matches('.'));

    let mut words = line.split([' ', ',', ';', '(', ')', '|', '\t']).filter(|w| !w.is_empty()).peekable();
    let mut prev: Option<&str> = None;
    while let Some(word) = words.next() {
        let next = words.peek().copied();
        let b0 = word.as_bytes()[0];
        if matches!(b0, b'p' | b't' | b'e' | b'r' | b's' | b'i' | b'd' | b'f') {
            let (name, value) = word.split_once(['=', ':']).unwrap_or((word, ""));
            let key = name.trim_end_matches('.');
            let slot: Option<&mut Option<i64>> = match b0 {
                b'p' => match key {
                    "passed" | "passing" | "pass" => Some(&mut out.passed),
                    "pending" => Some(&mut out.skipped),
                    _ => None,
                },
                b't' => match key {
                    "tests" | "test" => Some(&mut out.all),
                    _ => None,
                },
                b'e' => match key {
                    "examples" => Some(&mut out.all),
                    "errors" | "error" => {
                        if *has_fail.get_or_insert_with(|| line.contains("fail")) {
                            Some(&mut out.errors)
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                b'r' => match key {
                    "runs" | "run" => Some(&mut out.all),
                    _ => None,
                },
                b's' => match key {
                    "skipped" | "skips" => Some(&mut out.skipped),
                    _ => None,
                },
                b'i' => match key {
                    "ignored" | "incomplete" => Some(&mut out.skipped),
                    _ => None,
                },
                b'd' => (key == "disabled").then_some(&mut out.skipped),
                b'f' => match key {
                    "failures" | "failure" => Some(&mut out.failures),
                    _ => None,
                },
                _ => None,
            };
            if let Some(slot) = slot
                && slot.is_none()
            {
                let behind = || count(value).or_else(|| number(next));
                let found = if name.len() < word.len() { behind() } else { number(prev).or_else(behind) };
                if found.is_some() {
                    *slot = found;
                }
            }
        }
        prev = Some(word);
    }
    out
}

#[inline]
fn apply_ran(plain_line: &str, raw_low: &str, passed: &mut Option<i64>, all: &mut Option<i64>, left_out: &mut i64) {
    let counts = scan_ran_line(plain_line);
    if counts.passed.is_none() && counts.all.is_none() && counts.skipped.is_none() && counts.failures.is_none() && counts.errors.is_none() {
        return;
    }
    // Files are no tests, and what is announced hasn't run yet.
    if raw_low.contains("files") || raw_low.contains("suites") || raw_low.contains("running") || raw_low.contains("collected") {
        return;
    }
    if let Some(n) = counts.passed {
        *passed = Some(passed.unwrap_or(0) + n);
    }
    if let Some(n) = counts.all {
        *all = Some(all.unwrap_or(0) + n);
    }
    *left_out += counts.skipped.unwrap_or(0) + counts.failures.unwrap_or(0) + counts.errors.unwrap_or(0);
}

/// How many tests a command says it has run, all its summaries together. Nearly every runner says
/// it, as "57 passed", "# pass 57" or "Tests run: 57, Skipped: 2". `None` if it says nothing. One that
/// failed counts as little as one that was left out: a runner can be told to go on all the same.
pub fn ran(output: &[u8]) -> Option<i64> {
    let (mut passed, mut all, mut left_out) = (None, None, 0);
    let mut low_buf = String::new();
    let mut plain_buf = String::new();
    let mut rest = output;
    while let Some((raw, has_digit, all_plain, maybe_u32)) = next_ran_line(&mut rest) {
        // Any valid UTF-8 char is at most 4 bytes and lowercases to >= 1 byte, so >= 1200 raw bytes
        // can never lowercase to < 300 bytes.
        if !has_digit || raw.len() >= 1200 {
            continue;
        }
        if all_plain && raw.len() < 300 {
            if !maybe_u32 {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(raw) {
                low_buf.clear();
                low_buf.push_str(s);
                low_buf.make_ascii_lowercase();
                let p = plain_into(&low_buf, &mut plain_buf);
                apply_ran(p, &low_buf, &mut passed, &mut all, &mut left_out);
            }
            continue;
        }
        if raw.is_ascii() {
            if raw.len() >= 300 {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(raw) {
                low_buf.clear();
                low_buf.push_str(s);
                low_buf.make_ascii_lowercase();
                let p = plain_into(&low_buf, &mut plain_buf);
                apply_ran(p, &low_buf, &mut passed, &mut all, &mut left_out);
            }
        } else {
            let text = match std::str::from_utf8(raw) {
                Ok(s) => Cow::Borrowed(s),
                Err(_) => String::from_utf8_lossy(raw),
            };
            let low = text.to_lowercase();
            if low.len() >= 300 {
                continue;
            }
            let p = plain_into(&low, &mut plain_buf);
            apply_ran(p, &low, &mut passed, &mut all, &mut left_out);
        }
    }
    passed.or(all.map(|n| (n - left_out).max(0)))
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

    // --- Verbatim reference implementations for differential equivalence testing ---

    fn ref_plain(line: &str) -> String {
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

    fn ref_telling(output: &[u8], dir: &Path) -> String {
        let dir = format!("{}/", dir.display());
        let text = String::from_utf8_lossy(output).replace(&format!("file://{dir}"), "").replace(&dir, "");
        let foreign = |line: &str| line.trim_start().starts_with("at ") && FOREIGN.iter().any(|place| line.contains(place));
        let is_rule = |line: &str| line.len() >= 8 && line.bytes().all(|b| matches!(b, b'=' | b'-' | b'_' | b'*'));
        let mut lines: Vec<String> = text.split('\n').filter(|line| !foreign(line)).map(ref_plain).map(|line| if is_rule(&line) { String::new() } else { line }).collect();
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
            for wanted in [2, 1] {
                let mut room = 9;
                for i in (0..lines.len()).filter(|i| weights[*i] == wanted) {
                    add(i.saturating_sub(1)..i + room);
                    room = 4;
                }
            }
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

    fn ref_last_number(output: &[u8]) -> Option<f64> {
        let text = String::from_utf8_lossy(output);
        let lines = text.lines().rev().map(ref_plain);
        lines.into_iter().find_map(|line| {
            line.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).rev().find_map(|word| word.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite()))
        })
    }

    fn ref_beside(line: &str, names: &[&str]) -> Option<i64> {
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

    fn ref_ran(output: &[u8]) -> Option<i64> {
        let text = String::from_utf8_lossy(output).to_lowercase();
        let (mut passed, mut all, mut left_out) = (None, None, 0);
        let add = |sum: &mut Option<i64>, more: Option<i64>| *sum = more.map(|n| sum.unwrap_or(0) + n).or(*sum);
        for line in text.lines().filter(|l| l.len() < 300 && !["files", "suites", "running", "collected"].iter().any(|w| l.contains(w))) {
            let line = ref_plain(line);
            add(&mut passed, ref_beside(&line, &["passed", "passing", "pass"]));
            add(&mut all, ref_beside(&line, &["tests", "test", "examples", "runs", "run"]));
            left_out += ref_beside(&line, &["skipped", "pending", "ignored", "skips", "disabled", "incomplete"]).unwrap_or(0);
            if line.contains("fail") {
                left_out += ref_beside(&line, &["failures", "failure"]).unwrap_or(0) + ref_beside(&line, &["errors", "error"]).unwrap_or(0);
            }
        }
        passed.or(all.map(|n| (n - left_out).max(0)))
    }

    fn assert_same_f64(actual: Option<f64>, expected: Option<f64>, ctx: &str) {
        assert_eq!(actual.map(f64::to_bits), expected.map(f64::to_bits), "{ctx}: actual={actual:?} expected={expected:?}");
    }

    #[test]
    fn plain_matches_reference_on_escapes_controls_and_boundaries() {
        let cases: Vec<String> = vec![
            "".into(),
            "   \t\x0b\x0c\r\u{00a0}".into(),
            "plain ascii line".into(),
            "tab\tkept\there".into(),
            "progress 10%\rprogress 50%\rprogress 100%".into(),
            "trailing cr\r".into(),
            "trailing cr and spaces\r   \t\u{00a0}".into(),
            "before\r\x1b[32mafter\x1b[0m   ".into(),
            "\x1b[1;38;5;208mcolored\x1b[0m text".into(),
            "\x1b[12345unterminated".into(),
            "\x1b[12345".into(),
            "\x1b[é31mhi".into(),
            "\x1b]0;window title\x07visible".into(),
            "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\".into(),
            "\x1b]0;unterminated osc".into(),
            "\x1bMtwo-byte escape".into(),
            "\x1b\x1b[31mdouble esc".into(),
            "lone esc at end\x1b".into(),
            "\x1béafter multibyte esc".into(),
            "ctrl\x00\x01\x07\x08\x0b\x0c\x7f\u{0080}\u{0085}\u{009f}end".into(),
            "spaces before ctrl   \x00".into(),
            "spaces before ansi   \x1b[0m".into(),
            "a".repeat(219),
            "a".repeat(220),
            "a".repeat(221),
            "ä".repeat(219),
            "ä".repeat(220),
            "ä".repeat(221),
            "🦀".repeat(219),
            "🦀".repeat(220),
            "🦀".repeat(221),
            "a".repeat(1999),
            "a".repeat(2000),
            "a".repeat(2001),
            "a".repeat(2002),
            format!("{}{}tail", "hello", " ".repeat(2000)),
            format!("{}{}tail", "hello", " ".repeat(1995)),
            format!("{}{}\x1b[31mred", "a".repeat(2001), "b".repeat(50)),
            format!("{}\rshort", "a".repeat(2500)),
            format!("{}€€", "a".repeat(1999)),
            format!("{}   €", "a".repeat(1999)),
            format!("{}\x1b[32m{}", "a".repeat(150), "b".repeat(100)),
        ];
        for line in &cases {
            assert_eq!(plain(line), ref_plain(line), "line={line:?}");
        }
    }

    #[test]
    fn last_number_matches_reference_on_edge_cases() {
        let cases: Vec<&[u8]> = vec![
            b"",
            b"\n",
            b"\r\n",
            b"\n\n\r\n",
            b"no numbers here\nat all\n",
            b"123",
            b"123\n",
            b"123\r",
            b"123\r\n",
            b"123\r\r\n",
            b"123\n\n",
            b"p99: 4.25 ms\n",
            b"delta: -0.005s\n",
            b"trailing dots: 42...\n",
            b"leading dot: .5\n",
            b"neg leading dot: -.25\n",
            b"not numbers: ... --- -. 1.2.3\n",
            b"99\n1.2.3 --- ...\n",
            b"42\n\x1b[32mhello\x1b[0m\n",
            b"10\r20\rdone\n",
            b"42\r\xc2\xa0\n",
            b"1e400 1.2.3\n",
            b"999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999\n",
            b"7.5\n999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999\n",
            b"-0.0\n",
            b"123\xff\n\x80\xfe\r\n",
            b"\xe2\x80\n45.6\xe2\x80\r\n\xff",
            b"100\xff\r\n\x1b[31mnope\x1b[0m\r\n",
        ];
        for raw in cases {
            assert_same_f64(last_number(raw), ref_last_number(raw), &format!("raw={raw:?}"));
        }
    }

    #[test]
    fn ran_matches_reference_on_edge_cases() {
        let kelvin_line = format!("{} 5 tests\n", "K".repeat(100)); // 300 raw bytes -> 100 lowercase bytes (< 300)
        let dotted_i_line = format!("{} 5 passed\n", "İ".repeat(145)); // 290 raw bytes -> 435 lowercase bytes (>= 300)
        let exact_299 = format!("{} 5 passed\n", "a".repeat(290));
        let exact_300 = format!("{} 5 passed\n", "a".repeat(291));
        let exact_301 = format!("{} 5 passed\n", "a".repeat(292));
        let cr_299 = format!("{} 5 passed\r", "a".repeat(290));
        let cases: Vec<&[u8]> = vec![
            b"",
            b"\n\r\n",
            b"4294967295 passed\n",
            b"4294967296 passed\n",
            b"+5 passed\n",
            b"-3 passed, 4 passing\n",
            b"10 tests, skipped=3.\n",
            b"10 tests, skipped: 3.\n",
            b"10 tests, 2 skipped:\n",
            b"10 tests, 2 skipped: 3\n",
            b"10 tests, skipped= 4\n",
            b"test foo test 5\n",
            b"5 tests, 2 errors\n",
            b"5 tests, failed, 2 errors, 1 failure\n",
            b"5 tests, fail, errors=2, failures=1\n",
            b"5 tests, 10 skipped\n",
            b"57 pa\x1b[0mssed\n",
            b"5\x1b[32m7\x1b[0m passed\n",
            b"files\r57 passed\n",
            b"57 passed\rfiles\n",
            b"RUNNING 7 tests\n",
            b"Test Suites: 3 passed\n",
            b"collected 12 items\n",
            b"12 tests, 2 s\xe2\x84\xaaipped\n", // Kelvin U+212A -> 'k'
            b"\xff\xfe 12 passed \x80\n",
            b"12\r\n5 passed\r",
            kelvin_line.as_bytes(),
            dotted_i_line.as_bytes(),
            exact_299.as_bytes(),
            exact_300.as_bytes(),
            exact_301.as_bytes(),
            cr_299.as_bytes(),
        ];
        for raw in cases {
            assert_eq!(ran(raw), ref_ran(raw), "raw={raw:?}");
        }
    }

    #[test]
    fn telling_matches_reference_on_edge_cases() {
        let mut many_clean = String::new();
        for i in 0..80 {
            many_clean += &format!("line {i} normal output\n");
        }
        let mut many_with_weights = String::new();
        for i in 0..100 {
            match i {
                10 => many_with_weights += "warning: error: 0 failures\n",
                20 => many_with_weights += "something expected here\n",
                35 => many_with_weights += "error[E0308]: mismatched types\n",
                50 => many_with_weights += "✗ test_unicode_cross\n",
                55 => many_with_weights += "0 failed ✕ should be fine\n",
                60 => many_with_weights += "not oK kelvin strong\n",
                70 => many_with_weights += "... oK kelvin fine error:\n",
                _ => many_with_weights += &format!("step {i} ok\n"),
            }
        }
        let mut foreign_and_rules = String::new();
        for i in 0..40 {
            foreign_and_rules += &format!(
                "========\n-------\n________\n********\n=-_*=-_*\n\x1b[33m========\x1b[0m\n  at foo (node:internal/a.js:{i})\n\tat bar (/tmp/work/node_modules/x.js:{i})\n/tmp/work/at baz (/rustc/abc/lib.rs:{i})\n\x1b[31m  at ansi (/rustc/abc/lib.rs:{i})\x1b[0m\n  at cr (/rustc/abc/lib.rs:{i})\rimportant {i}\nfile:///tmp/work/src/a.rs:{i}: error: boom\n/tmp/work/src/b.rs:{i}\n\n\n"
            );
        }
        let overlap_dir = b"afile://ab/b/\nfile://ab/x\nab/y\nerror: file://ab/z\n";
        let newline_dir_log = b"line1 /tmp/a\nb/foo.rs\nfile:///tmp/a\nb/bar.rs\nerror: bad\n";
        let invalid_utf8: &[u8] = b"\xff\xfe\nerror: bad \x80\xe2\x80\n\x1b[31mfail:\x1b[0m \xf0\x9f\n\n\n";
        let only_blanks = b"\n\n   \n\t\n========\n\n";
        let trailing_empty_after_many = format!("{}error: first\n{}{}", "ok\n".repeat(30), "tail\n".repeat(10), "\n\n========\n");
        let many_strongs = (0..120).map(|i| format!("error: fail {i}\n")).collect::<String>();
        let many_weaks = (0..120).map(|i| format!("cannot open {i}\n")).collect::<String>();
        let strong_at_very_end = format!("{}error: last\n", "ok\n".repeat(40));
        let all_keywords = format!(
            "{}{}\n{}\n{}\n{}",
            "ok\n".repeat(30),
            STRONG.join("\n"),
            WEAK.join("\n"),
            FINE.join("\n"),
            "tail\n".repeat(10),
        );

        let dir_cases: Vec<(&[u8], &Path)> = vec![
            (b"", Path::new("/tmp/work")),
            (only_blanks, Path::new("/tmp/work")),
            (many_clean.as_bytes(), Path::new("/tmp/work")),
            (many_with_weights.as_bytes(), Path::new("/tmp/work")),
            (foreign_and_rules.as_bytes(), Path::new("/tmp/work")),
            (overlap_dir, Path::new("ab")),
            (newline_dir_log, Path::new("/tmp/a\nb")),
            (b"a/b/c\nerror: /x/y\n", Path::new("")),
            (invalid_utf8, Path::new("/tmp/work")),
            (trailing_empty_after_many.as_bytes(), Path::new("/tmp/work")),
            (many_strongs.as_bytes(), Path::new("/tmp/work")),
            (many_weaks.as_bytes(), Path::new("/tmp/work")),
            (strong_at_very_end.as_bytes(), Path::new("/tmp/work")),
            (all_keywords.as_bytes(), Path::new("/tmp/work")),
        ];
        for (raw, dir) in dir_cases {
            assert_eq!(telling(raw, dir), ref_telling(raw, dir), "dir={dir:?} len={}", raw.len());
        }
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn usize(&mut self, max: usize) -> usize {
            (self.next() as usize) % max
        }
    }

    #[test]
    fn random_and_hostile_logs_match_reference_byte_for_byte() {
        const SEED: u64 = 0x5EED_C4EC_4500_2027;
        let mut rng = Rng(SEED);
        let fragments: &[&[u8]] = &[
            b"normal log line ",
            b"ERROR: ",
            b"error[E0001] ",
            b"Error TS2304 ",
            b"panicked at ",
            b"Assertion ",
            b"assert ",
            b"FAILED: ",
            b"fail ",
            b"fail:",
            b"FATAL ",
            b"Exception ",
            b"Traceback ",
            b"not ok ",
            b"undefined reference ",
            b"segmentation ",
            "✗ ".as_bytes(),
            "✕ ".as_bytes(),
            b"error ",
            b"fail",
            b"expected ",
            b"actual ",
            b"cannot ",
            b"can't ",
            b"not found ",
            b"denied ",
            b"not permitted ",
            b"no such ",
            b"0 failed ",
            b"0 failures ",
            b"0 errors ",
            b"no errors ",
            b"... ok ",
            b"Warning ",
            b"  at fn (node:internal/a.js:1) ",
            b"\tat fn (/rustc/abc/a.rs:1) ",
            b"  at fn (/tmp/work/node_modules/a.js:1) ",
            b"==========",
            b"----------",
            b"________",
            b"********",
            b"file:///tmp/work/src/a.rs ",
            b"/tmp/work/src/b.rs ",
            b"afile://ab/b/ ",
            b"\x1b[31m",
            b"\x1b[0m",
            b"\x1b[1;32m",
            b"\x1b]0;title\x07",
            b"\x1b]8;;url\x1b\\",
            b"\x1bM",
            b"\x1b",
            b"\r",
            b"\r\n",
            b"\n",
            b"\t",
            b"\x00\x08\x0b\x0c\x7f",
            "\u{0085}\u{009f}\u{00a0}".as_bytes(),
            "İKẞΣΑΣäöü🦀".as_bytes(),
            b"\xff\xfe\x80\xc2\xe2\x80\xf0\x9f",
            b"57 passed, ",
            b"12 tests ",
            b"skipped=3 ",
            b"Skipped: 2. ",
            b"failures=1, errors=2 ",
            b"4294967295 passing ",
            b"4294967296 passed ",
            b"+7 pass ",
            b"-4.25 ms ",
            b"0.001s ",
            b"1.2.3 ",
            b"files ",
            b"suites ",
            b"running ",
            b"collected ",
        ];
        let dirs = [Path::new("/tmp/work"), Path::new("ab"), Path::new("/tmp/a\nb"), Path::new("")];

        for case in 0..500 {
            let lines = rng.usize(45);
            let mut raw = Vec::with_capacity(lines * 40);
            for _ in 0..lines {
                let parts = rng.usize(6);
                for _ in 0..parts {
                    raw.extend_from_slice(fragments[rng.usize(fragments.len())]);
                }
                match rng.usize(5) {
                    0 => raw.push(b'\n'),
                    1 => raw.extend_from_slice(b"\r\n"),
                    2 => raw.push(b'\r'),
                    3 => raw.extend_from_slice(b"\n\n"),
                    _ => {}
                }
            }
            let dir = dirs[case % dirs.len()];
            assert_eq!(telling(&raw, dir), ref_telling(&raw, dir), "seed={SEED:#x} case={case} telling");
            assert_same_f64(last_number(&raw), ref_last_number(&raw), &format!("seed={SEED:#x} case={case} last_number"));
            assert_eq!(ran(&raw), ref_ran(&raw), "seed={SEED:#x} case={case} ran");
            let lossy = String::from_utf8_lossy(&raw);
            if let Some(first_line) = lossy.split('\n').next() {
                assert_eq!(plain(first_line), ref_plain(first_line), "seed={SEED:#x} case={case} plain");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_output_hot_paths() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let dir = Path::new("/Users/dev/workspace/knujia");

        // 1. ~2 MiB cargo/test log with compiler output, ANSI colors, paths in `dir`, stack traces, failure in middle
        let mut cargo_log = Vec::with_capacity(2_200_000);
        for i in 0..30_000usize {
            if i == 15_000 {
                cargo_log.extend_from_slice(b"\x1b[1;31merror[E0308]\x1b[0m: mismatched types at /Users/dev/workspace/knujia/crates/checks/src/output.rs:42:9\n");
                cargo_log.extend_from_slice(b"  at check (file:///Users/dev/workspace/knujia/crates/checks/src/output.rs:42)\n");
                cargo_log.extend_from_slice(b"  at core::ops::function::FnOnce::call_once (/rustc/abcdef123/library/core/src/ops/function.rs:250)\n");
            } else if i % 6 == 0 {
                cargo_log.extend_from_slice(format!("\x1b[1;32m   Compiling\x1b[0m crate_{i:05} v0.1.0 (/Users/dev/workspace/knujia/crates/c_{i:05})\n").as_bytes());
            } else if i % 6 == 1 {
                cargo_log.extend_from_slice(format!("  at helper (/rustc/abcdef123/library/std/src/panicking.rs:{})\n", i % 500).as_bytes());
            } else if i % 6 == 2 {
                cargo_log.extend_from_slice(format!("\x1b[36m    Checking\x1b[0m module_{:03}::unit_{:05} in /Users/dev/workspace/knujia/crates/checks\n", i % 100, i).as_bytes());
            } else {
                cargo_log.extend_from_slice(format!("   --> src/module_{:03}/case_{:05}.rs:{}:12: compiling target artifact cleanly\n", i % 100, i, i % 997).as_bytes());
            }
        }

        // 2. ~2 MiB clean ASCII log with 1 error line in the middle
        let mut plain_log = Vec::with_capacity(2_200_000);
        for i in 0..30_000usize {
            if i == 15_000 {
                plain_log.extend_from_slice(b"error: assertion failed in worker step 15000: expected 42, got 0\n");
            } else {
                plain_log.extend_from_slice(format!("info worker step {i:05} completed processing batch item alpha beta gamma\n").as_bytes());
            }
        }

        // 3. ~2 MiB mixed pytest/cargo test log with summary lines
        let mut test_log = Vec::with_capacity(2_200_000);
        for i in 0..32_000usize {
            if i == 0 {
                test_log.extend_from_slice(b"running 15000 tests\ncollected 15000 items\n");
            } else if i == 15_999 {
                test_log.extend_from_slice(b"test result: ok. 14990 passed; 0 failed; 10 ignored; 0 measured; 0 filtered out\n");
            } else if i == 31_999 {
                test_log.extend_from_slice(b"\x1b[32m===== 14995 passed, 5 skipped in 12.34s =====\x1b[0m\n");
            } else if i % 3 == 0 {
                test_log.extend_from_slice(b"   Compiling workspace check target helper module without warnings or notes\n");
            } else if i % 3 == 1 {
                test_log.extend_from_slice(format!("test suite_{:03}::module_{:02}::case_{:05} ... ok\n", i % 200, i % 50, i).as_bytes());
            } else {
                test_log.extend_from_slice(format!("tests/test_mod_{:03}.py::test_case_{:05} PASSED [ {:02}%] (0.001s) duration ok\n", i % 200, i, i % 100).as_bytes());
            }
        }

        // 4. ~2 MiB bench log ending with "p99: 4.25 ms\n"
        let mut bench_log = Vec::with_capacity(2_200_000);
        for i in 0..31_000usize {
            bench_log.extend_from_slice(format!("warmup sample iteration {i:05} throughput nominal latency stable ok\n").as_bytes());
        }
        bench_log.extend_from_slice(b"p99: 4.25 ms\n");

        assert_eq!(telling(&cargo_log, dir), ref_telling(&cargo_log, dir));
        assert_eq!(telling(&plain_log, dir), ref_telling(&plain_log, dir));
        assert_eq!(ran(&test_log), ref_ran(&test_log));
        assert_same_f64(last_number(&bench_log), ref_last_number(&bench_log), "bench_log");

        fn measure<R>(name: &str, bytes: usize, mut f: impl FnMut() -> R) {
            black_box(f()); // warm up
            let mut times: Vec<Duration> = (0..5)
                .map(|_| {
                    let t0 = Instant::now();
                    black_box(f());
                    t0.elapsed()
                })
                .collect();
            times.sort();
            let med = times[2];
            eprintln!("BENCH {name:<28} size={bytes:>7} B  median={:>10.3} us", med.as_secs_f64() * 1e6);
        }

        measure("telling_2mb_cargo_log", cargo_log.len(), || telling(&cargo_log, dir));
        measure("telling_2mb_plain_ascii", plain_log.len(), || telling(&plain_log, dir));
        measure("ran_2mb_pytest_cargo_log", test_log.len(), || ran(&test_log));
        measure("last_number_2mb_bench_log", bench_log.len(), || last_number(&bench_log));
    }
}
