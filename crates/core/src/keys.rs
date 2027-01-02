//! Keys that open something, such as an account that costs money. Trunk is no place for them: it
//! is mirrored, and everybody who gets the project gets it with everything it ever was.

use crate::diff::is_text;
use std::collections::HashSet;

/// Whose key it is, what it begins with, and how much follows at least.
const KEYS: &[(&str, &str, usize)] = &[
    ("Anthropic", "sk-ant-", 80),
    ("OpenAI", "sk-proj-", 40),
    ("OpenAI", "sk-svcacct-", 40),
    ("OpenRouter", "sk-or-v1-", 60),
    ("Stripe", "sk_live_", 24),
    ("Stripe", "rk_live_", 24),
    // With this one nobody can pay.
    ("Stripe", "sk_test_", usize::MAX),
    ("ElevenLabs", "sk_", 48),
    ("GitHub", "ghp_", 36),
    ("GitHub", "gho_", 36),
    ("GitHub", "ghs_", 36),
    ("GitHub", "github_pat_", 80),
    ("GitLab", "glpat-", 20),
    ("AWS", "AKIA", 16),
    ("Google", "AIza", 35),
    ("Hugging Face", "hf_", 34),
    ("npm", "npm_", 36),
    ("Slack", "xoxb-", 40),
    ("Slack", "xoxp-", 40),
    ("Supabase", "sb_secret_", 30),
    ("xAI", "xai-", 70),
];

/// Shortest possible matching key (`AKIA` + 16 = 20).
const MIN_KEY_LEN: usize = {
    let mut min = usize::MAX;
    let mut i = 0;
    while i < KEYS.len() {
        let total = KEYS[i].1.len().saturating_add(KEYS[i].2);
        if total < min {
            min = total;
        }
        i += 1;
    }
    min
};

/// Bytes that stay inside a candidate key word.
const IS_WORD: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        table[i] = b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        i += 1;
    }
    table
};

/// Bitmasks of `KEYS` indices matching the byte at prefix positions 0, 1, and 2 (lowest bit first).
const BY_BYTE: [[u32; 256]; 3] = {
    assert!(KEYS.len() <= 32);
    assert!(MIN_KEY_LEN >= 3);
    let mut tables = [[0u32; 256]; 3];
    let mut i = 0;
    while i < KEYS.len() {
        let begin = KEYS[i].1.as_bytes();
        assert!(begin.len() >= 3);
        let mut j = 0;
        while j < begin.len() {
            assert!(IS_WORD[begin[j] as usize]);
            j += 1;
        }
        tables[0][begin[0] as usize] |= 1u32 << i;
        tables[1][begin[1] as usize] |= 1u32 << i;
        tables[2][begin[2] as usize] |= 1u32 << i;
        i += 1;
    }
    tables
};

pub struct Key<'a> {
    pub line: usize,
    pub whose: &'static str,
    pub text: &'a [u8],
}

struct Hit<'a> {
    offset: usize,
    is_word: bool,
    whose: &'static str,
    text: &'a [u8],
}

/// The first key in a file that wasn't in it before.
pub fn added<'a>(path: &str, before: &[u8], text: &'a [u8]) -> Option<Key<'a>> {
    new(path, before, text).into_iter().next()
}

/// All of them.
pub fn new<'a>(path: &str, before: &[u8], text: &'a [u8]) -> Vec<Key<'a>> {
    let mut found = find(path, text);
    if !found.is_empty() {
        let known: HashSet<_> = find(path, before).into_iter().map(|key| key.text).collect();
        found.retain(|key| !known.contains(key.text));
    }
    found
}

/// All keys in a file, except those that say they are fake, in their line or in the file's name,
/// and those that nobody has drawn at random.
pub fn find<'a>(path: &str, text: &'a [u8]) -> Vec<Key<'a>> {
    if !is_text(text) || says_fake(path.as_bytes()) {
        return vec![];
    }
    let mut hits = vec![];
    scan_keys(text, &mut hits);
    scan_pem(text, &mut hits);
    if hits.is_empty() {
        return vec![];
    }
    hits.sort_unstable_by_key(|h| (h.offset, h.is_word));
    let mut found = Vec::with_capacity(hits.len());
    let (mut pos, mut line) = (0usize, 1usize);
    for hit in hits {
        line += text[pos..hit.offset].iter().filter(|&&b| b == b'\n').count();
        pos = hit.offset;
        found.push(Key { line, whose: hit.whose, text: hit.text });
    }
    found
}

/// Stride-`MIN_KEY_LEN` probe: a non-word byte rules out any key overlapping the preceding window.
fn scan_keys<'a>(text: &'a [u8], hits: &mut Vec<Hit<'a>>) {
    let mut checked = 0;
    // Cache the last checked line so many keys on one long line never re-scan it.
    let mut line_cache: Option<(usize, bool)> = None;
    while checked + MIN_KEY_LEN <= text.len() {
        let probe = checked + MIN_KEY_LEN - 1;
        if !IS_WORD[text[probe] as usize] {
            checked = probe + 1;
            continue;
        }
        let mut start = probe;
        while start > checked && IS_WORD[text[start - 1] as usize] {
            start -= 1;
        }
        let mut end = probe + 1;
        while end < text.len() && IS_WORD[text[end] as usize] {
            end += 1;
        }
        if end - start >= MIN_KEY_LEN {
            let word = &text[start..end];
            if let Some(whose) = match_key(word) {
                let is_fake = match line_cache {
                    Some((line_end, fake)) if start < line_end => fake,
                    prev => {
                        let floor = prev.map_or(0, |(prev_end, _)| prev_end + 1);
                        let (line_start, line_end) = enclosing_line(text, floor, start, end);
                        let fake = says_fake(&text[line_start..line_end]);
                        line_cache = Some((line_end, fake));
                        fake
                    }
                };
                if !is_fake {
                    hits.push(Hit { offset: start, is_word: true, whose, text: word });
                }
            }
        }
        if end == text.len() {
            break;
        }
        checked = end + 1;
    }
}

/// Preserves exact `KEYS` order so earlier prefixes (such as `sk_test_`) shadow later ones (`sk_`).
fn match_key(word: &[u8]) -> Option<&'static str> {
    let first = BY_BYTE[0][word[0] as usize];
    if first == 0 {
        return None;
    }
    let mut mask = first & BY_BYTE[1][word[1] as usize] & BY_BYTE[2][word[2] as usize];
    while mask != 0 {
        let i = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        let (whose, begin, least) = KEYS[i];
        if word.starts_with(begin.as_bytes()) {
            return (word.len() - begin.len() >= least && is_random(&word[begin.len()..])).then_some(whose);
        }
    }
    None
}

fn enclosing_line(text: &[u8], floor: usize, start: usize, end: usize) -> (usize, usize) {
    let line_start = text[floor..start].iter().rposition(|&b| b == b'\n').map_or(floor, |i| floor + i + 1);
    let line_end = text[end..].iter().position(|&b| b == b'\n').map_or(text.len(), |i| end + i);
    (line_start, line_end)
}

fn scan_pem<'a>(text: &'a [u8], hits: &mut Vec<Hit<'a>>) {
    let mut offset = 0;
    let mut lines = text.split(|c| *c == b'\n').peekable();
    while let Some(line) = lines.next() {
        if line.trim_ascii_start().starts_with(b"-----BEGIN ")
            && line.trim_ascii_end().ends_with(b"PRIVATE KEY-----")
            && let Some(next) = lines.peek().copied().filter(|next| next.len() >= 40 && is_random(next))
            && !says_fake(line)
        {
            hits.push(Hit { offset, is_word: false, whose: "a server or a person", text: next });
        }
        offset += line.len() + 1;
    }
}

fn says_fake(text: &[u8]) -> bool {
    text.windows(4).any(|w| w.eq_ignore_ascii_case(b"fake")) || text.windows(7).any(|w| w == b"EXAMPLE")
}

/// Not "xxxxxxxx", and not "abcdefgh1234".
pub(crate) fn is_random(key: &[u8]) -> bool {
    let mut seen = [false; 256];
    key.iter().for_each(|c| seen[*c as usize] = true);
    seen.iter().filter(|seen| **seen).count() >= 9 && !key.windows(5).any(|w| w.windows(2).all(|p| p[0].wrapping_add(1) == p[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drawn here, so that nobody takes this file for a leak.
    fn key(begin: &str, more: usize) -> String {
        let mut state = 7u64;
        let mut draw = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"[(state >> 59) as usize] as char
        };
        begin.to_string() + &(0..more).map(|_| draw()).collect::<String>()
    }

    fn found(path: &str, text: &str) -> Vec<(usize, &'static str)> {
        find(path, text.as_bytes()).iter().map(|k| (k.line, k.whose)).collect()
    }

    #[test]
    fn a_key_is_found_wherever_it_stands() {
        for (whose, begin, least) in KEYS.iter().filter(|k| k.2 < usize::MAX) {
            let key = key(begin, *least);
            for text in [format!("a\nconst k = \"{key}\";\n"), format!("\nK={key}"), format!("\nhttps://me:{key}@host/x"), format!("\r\nBearer {key}, and so on\r\n")] {
                assert_eq!(found("a.js", &text), [(2, *whose)], "{text}");
            }
        }
        let pem = format!("-----BEGIN {}PRIVATE KEY-----\n{}\n", "RSA ", key("MIIE", 60));
        assert_eq!(found("a.pem", &pem), [(1, "a server or a person")]);
        assert_eq!(found("fake.pem", &pem), []);
    }

    #[test]
    fn only_a_new_key_counts() {
        let (old, new) = (key("ghp_", 36), key("AKIA", 16));
        let before = format!("a = {old}\n");
        assert!(added("a", before.as_bytes(), format!("\n\nb = {old}\n").as_bytes()).is_none());
        let text = format!("{before}b = {new}\n");
        assert_eq!(added("a", before.as_bytes(), text.as_bytes()).map(|k| (k.line, k.whose)), Some((2, "AWS")));
        // It was said to be fake, and now it isn't any more.
        assert!(added("a", format!("{old} fake").as_bytes(), old.as_bytes()).is_some());
    }

    #[test]
    fn what_opens_nothing_is_no_key() {
        let real = key("sk_live_", 24);
        for text in [
            format!("{real} // fake"),
            format!("FAKE_KEY={real}"),
            key("sk_test_", 90),
            format!("AKIAIOSFODNN7{}", "EXAMPLE"),
            "sk_live_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".into(),
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789".into(),
            "const sk_live_key_of_the_shop = read();".into(),
            "-----BEGIN PRIVATE KEY-----\n...\n-----BEGIN PRIVATE KEY-----".into(),
        ] {
            assert_eq!(found("a.js", &text), [], "{text}");
        }
    }

    /// Original line-and-word implementation, kept in tests to prove exact equivalence.
    fn reference_find<'a>(path: &str, text: &'a [u8]) -> Vec<Key<'a>> {
        let mut found = vec![];
        if !is_text(text) || says_fake(path.as_bytes()) {
            return found;
        }
        let mut lines = text.split(|c| *c == b'\n').enumerate().peekable();
        while let Some((at, line)) = lines.next() {
            let before = found.len();
            if line.trim_ascii_start().starts_with(b"-----BEGIN ") && line.trim_ascii_end().ends_with(b"PRIVATE KEY-----") {
                found.extend(lines.peek().filter(|(_, next)| next.len() >= 40 && is_random(next)).map(|(_, next)| Key { line: at + 1, whose: "a server or a person", text: next }));
            }
            for word in line.split(|c| !c.is_ascii_alphanumeric() && !b"_-".contains(c)) {
                if let Some((whose, begin, least)) = KEYS.iter().find(|(_, begin, _)| word.starts_with(begin.as_bytes()))
                    && word.len() - begin.len() >= *least
                    && is_random(&word[begin.len()..])
                {
                    found.push(Key { line: at + 1, whose, text: word });
                }
            }
            if found.len() > before && says_fake(line) {
                found.truncate(before);
            }
        }
        found
    }

    fn key_with_seed(seed: u64, begin: &str, more: usize) -> String {
        let mut state = seed;
        let mut draw = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"[(state >> 59) as usize] as char
        };
        begin.to_string() + &(0..more).map(|_| draw()).collect::<String>()
    }

    fn snapshot<'a>(keys: &[Key<'a>]) -> Vec<(usize, &'static str, &'a [u8])> {
        keys.iter().map(|k| (k.line, k.whose, k.text)).collect()
    }

    fn assert_same(path: &str, text: &[u8], context: &str) {
        let got = find(path, text);
        let want = reference_find(path, text);
        assert_eq!(snapshot(&got), snapshot(&want), "{context}");
    }

    #[test]
    fn every_provider_boundary_and_shadowing_matches_reference() {
        for (idx, (_, begin, least)) in KEYS.iter().enumerate() {
            let tail_lens: &[usize] = if *least == usize::MAX { &[0, 16, 48, 90] } else { &[least - 1, *least, least + 1, least + 25] };
            for &tail in tail_lens {
                let candidate = key_with_seed(17 + idx as u64 + tail as u64, begin, tail);
                for pad in 0..=22 {
                    let prefix = " ".repeat(pad);
                    let doc = format!("{prefix}{candidate}");
                    assert_same("src/app.rs", doc.as_bytes(), &format!("{begin} tail={tail} pad={pad}"));
                    let doc = format!("{prefix}x{candidate}");
                    assert_same("src/app.rs", doc.as_bytes(), &format!("prefixed {begin} tail={tail} pad={pad}"));
                    let doc = format!("line1\n{prefix}{candidate}\r\nline3");
                    assert_same("src/app.rs", doc.as_bytes(), &format!("crlf {begin} tail={tail} pad={pad}"));
                }
            }
        }
        // `sk_test_` shadows `sk_` even when long enough for ElevenLabs, and `sk_live_` shadows `sk_` when short.
        for candidate in [key("sk_test_", 48), key("sk_test_", 120), key("sk_live_", 20), key("sk_live_", 23), key("sk_live_", 55), key("sk_", 47), key("sk_", 48)] {
            assert_same("config.toml", candidate.as_bytes(), &candidate);
        }
    }

    #[test]
    fn pem_and_edge_cases_match_reference() {
        let b_hdr = "-----BEGIN ";
        let e_hdr = "PRIVATE KEY-----";
        let rand39 = key_with_seed(101, "M", 38);
        let rand40 = key_with_seed(102, "M", 39);
        let rand64 = key_with_seed(103, "MIIE", 60);
        let fake_rand64 = format!("FAKE_{}", key_with_seed(104, "MIIE", 55));
        let non_rand64 = "A".repeat(64);
        let seq64 = format!("{}ABCDE{}", key_with_seed(105, "M", 25), key_with_seed(106, "Z", 35));
        let k1 = key_with_seed(201, "AKIA", 16);
        let k2 = key_with_seed(202, "ghp_", 36);
        let k3 = key_with_seed(203, "xai-", 70);

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("a.pem", b"".to_vec()),
            ("a.pem", format!("{b_hdr}{e_hdr}").into_bytes()),
            ("a.pem", format!("{b_hdr}{e_hdr}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}{e_hdr}\n{rand39}").into_bytes()),
            ("a.pem", format!("{b_hdr}{e_hdr}\n{rand39}\r\n").into_bytes()),
            ("a.pem", format!("{b_hdr}{e_hdr}\n{rand40}").into_bytes()),
            ("a.pem", format!("  \t {b_hdr}RSA {e_hdr}  \t\r\n{rand64}\r\n").into_bytes()),
            ("a.pem", format!("\x0c{b_hdr}EC {e_hdr}\x0c\n{rand64}\n").into_bytes()),
            ("a.pem", format!("\x0b{b_hdr}EC {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}RSA {e_hdr}\n{non_rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}RSA {e_hdr}\n{seq64}\n").into_bytes()),
            // `fake` on header suppresses PEM; `fake` only on the body line does not.
            ("a.pem", format!("{b_hdr}FAKE {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}EXAMPLE {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}example {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}RSA {e_hdr}\n{fake_rand64}\n").into_bytes()),
            // Double `PRIVATE KEY-----` on one line must emit at most one PEM key.
            ("a.pem", format!("{b_hdr}RSA {e_hdr} middle {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("comment {e_hdr} {b_hdr}RSA {e_hdr}\n{rand64}\n").into_bytes()),
            // PEM header line that also contains API keys (PEM comes first, then keys left-to-right).
            ("a.pem", format!("{b_hdr}{k1} {k2} {e_hdr}\n{rand64}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}{k1} fake {k2} {e_hdr}\n{rand64}\n").into_bytes()),
            // Next line is itself a valid API key or another valid PEM header.
            ("a.pem", format!("{b_hdr}RSA {e_hdr}\n{k2}\n").into_bytes()),
            ("a.pem", format!("{b_hdr}RSA {e_hdr}\n{b_hdr}{rand40} {e_hdr}\n{rand64}\n").into_bytes()),
            // Multiple keys on one line, with and without fake/EXAMPLE, and adjacent lines.
            ("a.rs", format!("{k1},{k2},{k3}\n{k3} {k1}\n{k2} FaKe {k1}\n{k1} EXAMPLE {k2}\n{k1} example {k2}").into_bytes()),
            // Fake path names.
            ("my_FaKe_file.rs", format!("{k1}\n{b_hdr}{e_hdr}\n{rand64}\n").into_bytes()),
            ("MY_EXAMPLE.rs", format!("{k1}\n{b_hdr}{e_hdr}\n{rand64}\n").into_bytes()),
            ("my_example.rs", format!("{k1}\n{b_hdr}{e_hdr}\n{rand64}\n").into_bytes()),
            // Non-UTF-8 bytes around keys and PEM headers.
            ("bin.txt", [b"\xff\xfe".as_slice(), k1.as_bytes(), b"\x80\x90\n", b_hdr.as_bytes(), e_hdr.as_bytes(), b"\n", rand64.as_bytes(), b"\xff"].concat()),
            // NUL byte inside first 8000 bytes (rejected by `is_text`) vs after byte 8000 (accepted).
            ("nul_early.txt", [b"abc\0".as_slice(), k1.as_bytes()].concat()),
            ("nul_late.txt", [vec![b' '; 8100], vec![0u8, b'\n'], k1.as_bytes().to_vec(), b"\n".to_vec(), b_hdr.as_bytes().to_vec(), e_hdr.as_bytes().to_vec(), b"\n".to_vec(), rand64.as_bytes().to_vec()].concat()),
            // Boundary around `MAX_TEXT`.
            ("too_big.txt", [vec![b'a'; crate::diff::MAX_TEXT], k1.as_bytes().to_vec()].concat()),
        ];

        for (i, (path, data)) in cases.iter().enumerate() {
            assert_same(path, data, &format!("edge case #{i} ({path})"));
        }
    }

    #[test]
    fn hostile_single_line_inputs_match_reference() {
        let k1 = key_with_seed(301, "AKIA", 16);
        let e_hdr = "PRIVATE KEY-----";
        let b_hdr = "-----BEGIN ";
        // Many keys on one line, both real and suppressed by trailing `fake`.
        let many_keys = std::iter::repeat_n(k1.as_str(), 400).collect::<Vec<_>>().join(" ");
        assert_same("a.txt", many_keys.as_bytes(), "many keys on one line");
        let many_keys_fake = format!("{many_keys} fake");
        assert_same("a.txt", many_keys_fake.as_bytes(), "many keys on one fake line");
        // Many `PRIVATE KEY-----` tokens on one line and a wall of dashes.
        let many_pem = format!("{b_hdr}{}", std::iter::repeat_n(e_hdr, 400).collect::<Vec<_>>().join(" "));
        let many_pem_doc = format!("{many_pem}\n{}\n", key_with_seed(302, "MIIE", 50));
        assert_same("a.pem", many_pem_doc.as_bytes(), "many PRIVATE KEY----- on one line");
        let dashes = "-".repeat(65_536);
        assert_same("a.md", dashes.as_bytes(), "wall of dashes");
        let long_word = format!("AKIA{}", "X".repeat(65_536));
        assert_same("a.txt", long_word.as_bytes(), "single huge word");
    }

    #[test]
    fn two_thousand_random_inputs_match_reference() {
        const SEED: u64 = 0x5EED_CAFE_BABE_1234;
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                self.0
            }
            fn pick(&mut self, n: usize) -> usize {
                ((self.next() >> 33) as usize) % n
            }
        }
        let mut rng = Rng(SEED);

        let b_hdr = "-----BEGIN ";
        let e_hdr = "PRIVATE KEY-----";
        let delims: &[&[u8]] = &[b" ", b"\n", b"\r\n", b"\t", b":", b"\"", b"/", b",", b"=", b"\x0c", b"\x0b", b"\xff", b"\x80", b"---", b""];
        let noise: &[&[u8]] = &[
            b"const", b"fn", b"let", b"sk_live_short", b"sk_test_word", b"AKIA1234", b"fake", b"FaKe", b"EXAMPLE", b"example",
            b"something_reasonably_long_identifier_here", b"-----BEGIN ", b"PRIVATE KEY-----", b"-----BEGIN RSA PRIVATE KEY-----",
        ];

        for case in 0..2000 {
            let mut buf = Vec::with_capacity(512);
            let parts = rng.pick(28);
            for _ in 0..parts {
                match rng.pick(10) {
                    0..=2 => {
                        let (_, begin, least) = KEYS[rng.pick(KEYS.len())];
                        let tail = if least == usize::MAX {
                            rng.pick(100)
                        } else {
                            let base = least.saturating_sub(2);
                            base + rng.pick(10)
                        };
                        let k = if rng.pick(5) == 0 {
                            format!("{begin}{}", "Q".repeat(tail))
                        } else {
                            key_with_seed(rng.next(), begin, tail)
                        };
                        buf.extend_from_slice(k.as_bytes());
                    }
                    3 => {
                        if rng.pick(2) == 0 {
                            buf.extend_from_slice(b"  \t");
                        }
                        buf.extend_from_slice(b_hdr.as_bytes());
                        if rng.pick(3) == 0 {
                            buf.extend_from_slice(b"RSA ");
                        }
                        if rng.pick(5) == 0 {
                            let (_, begin, least) = KEYS[rng.pick(KEYS.len())];
                            let tail = if least == usize::MAX { 50 } else { least };
                            buf.extend_from_slice(key_with_seed(rng.next(), begin, tail).as_bytes());
                            buf.push(b' ');
                        }
                        buf.extend_from_slice(e_hdr.as_bytes());
                        if rng.pick(3) == 0 {
                            buf.extend_from_slice(b" \r");
                        }
                        if rng.pick(4) != 0 {
                            buf.push(b'\n');
                            let next_len = 36 + rng.pick(16);
                            if rng.pick(3) == 0 {
                                buf.extend(std::iter::repeat_n(b'A', next_len));
                            } else {
                                buf.extend_from_slice(key_with_seed(rng.next(), "M", next_len).as_bytes());
                            }
                        }
                    }
                    4..=7 => buf.extend_from_slice(noise[rng.pick(noise.len())]),
                    _ => {
                        let n = rng.pick(24);
                        for _ in 0..n {
                            let byte = (rng.next() >> 56) as u8;
                            if byte != 0 {
                                buf.push(byte);
                            }
                        }
                    }
                }
                buf.extend_from_slice(delims[rng.pick(delims.len())]);
            }
            let path = match rng.pick(12) {
                0 => "src/fake_keys.rs",
                1 => "docs/EXAMPLE.md",
                2 => "docs/example.md",
                _ => "src/lib.rs",
            };
            assert_same(path, &buf, &format!("random case {case} failed (seed={SEED:#x})"));
        }
    }

    fn realistic_source_chunk(size: usize, seed: u64) -> Vec<u8> {
        let snippets: &[&[u8]] = &[
            b"pub fn process_request(state: &AppState, input: &[u8]) -> Result<Response, Error> {\n",
            b"    let mut headers = HashMap::with_capacity(16);\n",
            b"    if input.len() > MAX_PAYLOAD_BYTES || input.is_empty() {\n",
            b"        return Err(Error::invalid(\"payload size out of allowed range\"));\n",
            b"    }\n",
            b"    for (index, segment) in input.split(|b| *b == b'/').enumerate() {\n",
            b"        let normalized_identifier = segment.trim_ascii();\n",
            b"        headers.insert(format!(\"x-segment-{index}\"), normalized_identifier.len());\n",
            b"    }\n",
            b"    // JSON payload fixture: {\"status\":\"ok\",\"count\":42,\"items\":[\"alpha\",\"beta\",\"gamma\"]}\n",
            b"    export async function fetchWorkspaceSummary(projectId, branchName = \"main\") {\n",
            b"        const response = await fetch(`/api/v1/projects/${projectId}/summary?ref=${branchName}`);\n",
            b"        if (!response.ok) throw new Error(`HTTP ${response.status}: ${response.statusText}`);\n",
            b"        return await response.json();\n",
            b"    }\n",
            b"}\n",
        ];
        let mut out = Vec::with_capacity(size + 128);
        let mut rng = seed;
        while out.len() < size {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            out.extend_from_slice(snippets[((rng >> 33) as usize) % snippets.len()]);
        }
        out.truncate(size);
        out
    }

    #[test]
    #[ignore]
    fn bench_find() {
        use std::hint::black_box;
        use std::time::Instant;

        const RUNS: usize = 5;
        let run_bench = |label: &str, files: &[Vec<u8>], expected_hits: usize| {
            let total_bytes: usize = files.iter().map(Vec::len).sum();
            for f in files {
                assert!(is_text(f), "{label}: every benchmark chunk must pass is_text");
            }
            // Warmup
            let warm_hits: usize = files.iter().map(|f| find("src/bench.rs", black_box(f.as_slice())).len()).sum();
            assert_eq!(warm_hits, expected_hits, "{label}: unexpected hit count");

            let mut times_ms = Vec::with_capacity(RUNS);
            for _ in 0..RUNS {
                let t0 = Instant::now();
                let mut total_hits = 0usize;
                for f in files {
                    total_hits += black_box(find("src/bench.rs", black_box(f.as_slice()))).len();
                }
                let elapsed = t0.elapsed();
                assert_eq!(total_hits, expected_hits);
                times_ms.push(elapsed.as_secs_f64() * 1000.0);
            }
            times_ms.sort_by(f64::total_cmp);
            let median_ms = times_ms[RUNS / 2];
            let mb = total_bytes as f64 / (1024.0 * 1024.0);
            let mb_per_s = mb / (median_ms / 1000.0);
            eprintln!("{label}: median {median_ms:.3} ms ({mb_per_s:.1} MB/s) over {mb:.1} MB, hits={expected_hits} (runs={times_ms:.3?})");
        };

        // 1. 32 MB realistic Rust/JS/JSON source text with 0 keys (32 x 1 MiB files <= MAX_TEXT).
        let clean_32mb: Vec<Vec<u8>> = (0..32).map(|i| realistic_source_chunk(1 << 20, 1000 + i as u64)).collect();
        run_bench("32MB_clean_0_keys", &clean_32mb, 0);

        // 2. 32 MB realistic source text with 50 real keys + 10 PEM private keys + 20 fake/example keys.
        let mut mixed_32mb = clean_32mb.clone();
        let active_keys: Vec<_> = KEYS.iter().filter(|k| k.2 < usize::MAX).collect();
        let b_hdr = "-----BEGIN ";
        let e_hdr = "PRIVATE KEY-----";
        for i in 0..50 {
            let (_, begin, least) = active_keys[i % active_keys.len()];
            let line = format!("\nconst SECRET_{i} = \"{}\";\n", key_with_seed(5000 + i as u64, begin, *least + 4));
            let file = &mut mixed_32mb[i % 32];
            let at = (file.len() / 3) + i * 17;
            file.splice(at..at, line.bytes());
            file.truncate(1 << 20);
        }
        for i in 0..10 {
            let pem = format!("\n{b_hdr}RSA {e_hdr}\n{}\n", key_with_seed(6000 + i as u64, "MIIE", 60));
            let file = &mut mixed_32mb[(i * 3) % 32];
            let at = file.len() / 2;
            file.splice(at..at, pem.bytes());
            file.truncate(1 << 20);
        }
        for i in 0..20 {
            let (_, begin, least) = active_keys[i % active_keys.len()];
            let tag = if i % 2 == 0 { "fake" } else { "EXAMPLE" };
            let line = format!("\n// {tag}: {}\n", key_with_seed(7000 + i as u64, begin, *least + 4));
            let file = &mut mixed_32mb[(i * 5) % 32];
            let at = (file.len() * 2) / 3;
            file.splice(at..at, line.bytes());
            file.truncate(1 << 20);
        }
        // Verify exact match with reference_find on the mixed workload too.
        let expected_mixed: usize = mixed_32mb.iter().map(|f| reference_find("src/bench.rs", f).len()).sum();
        assert_eq!(expected_mixed, 60, "expected 50 real + 10 PEM keys");
        run_bench("32MB_mixed_50keys_10pem_20fake", &mixed_32mb, 60);

        // 3. 4 MB single file (max `land` file size) with 0 keys.
        let single_4mb = vec![realistic_source_chunk(crate::diff::MAX_TEXT, 9999)];
        run_bench("4MB_single_file_0_keys", &single_4mb, 0);
    }
}
