//! Text can be anything. Nothing here may panic, hang or take long.

use knujia_code::{Meaning, broken, changes, outline, uses};
use knujia_core::merge::Syntax;
use std::fs;

fn samples() -> Vec<(String, Vec<u8>)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");
    let mut list: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), fs::read(&p).unwrap())).collect();
    list.sort();
    list
}

fn random(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    move |max| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % max
    }
}

fn everything(path: &str, a: &[u8], b: &[u8]) {
    let lines = b.split(|c| *c == b'\n').count().max(1);
    for s in outline(path, b) {
        assert!(*s.lines.start() >= 1 && s.lines.start() <= s.lines.end() && *s.lines.end() <= lines, "{path}: {s:?} of {lines}");
    }
    for c in changes(&outline(path, a), &outline(path, b)) {
        assert!(!c.to_string().is_empty());
    }
    assert!(uses(path, b).iter().all(|u| u.line >= 1 && u.line <= lines));
    assert!(broken(path, a, b).is_none_or(|b| b.line >= 1 && b.line <= lines));
    Meaning.merge(path, a, b, a);
}

/// `KNUJIA_ROUNDS=2000 cargo test --release` tries more.
fn rounds(usual: u64) -> u64 {
    std::env::var("KNUJIA_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(usual)
}

#[test]
fn damaged_files_are_no_problem() {
    const NASTY: &[&[u8]] = &[b"{", b"}", b"(", b")", b"\"", b"'", b"`", b"/*", b"*/", b"//", b"#", b"\n", b"\n\n", b"\t", b"    ", b"\xff\xfe", b"\0", b"\\", b"<<EOF\n", b"\"\"\"", b"${", b"<", b">", b"@", b"|", b":", b"---\n", b"\r\n", "é😀\u{202e}".as_bytes(), b"R\"x("];
    for (path, text) in samples() {
        for seed in 1..rounds(3) {
            let mut next = random(seed);
            let mut edit = |text: &[u8]| {
                let mut out = text.to_vec();
                for _ in 0..1 + next(5) {
                    let at = next(out.len() + 1);
                    let end = at + next((out.len() - at).min(30) + 1);
                    out.splice(at..end, NASTY[next(NASTY.len())].iter().copied());
                }
                out
            };
            let (a, b) = (edit(&text), edit(&text));
            everything(&path, &a, &b);
            Meaning.merge(&path, &text, &a, &b);
        }
    }
}

#[test]
fn endless_repetition_is_given_up() {
    let size = if rounds(1) > 1 { 1 << 18 } else { 800 };
    let mut slow = vec![];
    for (path, _) in samples() {
        for piece in ["(", "{", "[", "<", "\"", "'", "/*", "a.", "a(", "- ", "a: ", "if x {\n", "#", "\n", " ", "\\", "`${", "=", "\"\"\"", "x\n  ", "<a>", "a,", "é"] {
            let text = piece.repeat(size / piece.len());
            // The time of this thread, as the computer may be busy with something else.
            let now = || rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
            let start = now();
            outline(&path, text.as_bytes());
            let took = (now() - start).tv_nsec / 1_000_000 + (now() - start).tv_sec * 1000;
            if took > 300 + size as i64 / 200 {
                slow.push((path.clone(), piece, took));
            }
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}
