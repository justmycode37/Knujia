//! Words as the index has them. A name such as `changed_for_you` or `nextJob` is there as a whole
//! and in parts, and a part without its ending, so that "conflicts" finds `settle_conflict`.

use std::collections::{BTreeSet, HashSet};

/// Marks a word as a name that a file defines. No text has these letters: they mean nothing.
const DEFINES: char = '\u{e000}';
/// Marks a part of such a name.
const IN_NAME: char = '\u{e001}';
/// Marks where a file is.
const PATH: char = '\u{e002}';

/// Byte classification for scanning identifiers:
/// 0 = ASCII delimiter, 1 = ASCII lowercase/digit, 2 = ASCII uppercase, 3 = '_', 4 = non-ASCII.
const CHAR_CLASS: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = if i >= 0x80 {
            4
        } else if (i >= b'a' as usize && i <= b'z' as usize) || (i >= b'0' as usize && i <= b'9' as usize) {
            1
        } else if i >= b'A' as usize && i <= b'Z' as usize {
            2
        } else if i == b'_' as usize {
            3
        } else {
            0
        };
        i += 1;
    }
    table
};

pub fn defines(name: &str) -> String {
    format!("{DEFINES}{}", name.to_lowercase())
}

pub fn in_name(word: &str) -> String {
    format!("{IN_NAME}{word}")
}

/// A path from the beginning.
pub fn path(path: &str) -> String {
    path_part(&format!("/{path}"))
}

/// The name of a file, with its ending or without, or of a directory around it.
pub fn path_part(name: &str) -> String {
    let mut out = String::with_capacity(PATH.len_utf8() + name.len());
    out.push(PATH);
    push_path_sanitized(&mut out, name);
    out
}

fn push_path_sanitized(buf: &mut String, name: &str) {
    if name.is_ascii() {
        for &b in name.as_bytes() {
            buf.push(if b.is_ascii_alphanumeric() { b.to_ascii_lowercase() as char } else { '_' });
        }
    } else {
        for c in name.to_lowercase().chars() {
            buf.push(if c.is_alphanumeric() { c } else { '_' });
        }
    }
}

/// What a name is called without the types around it. A whole `impl A for B` has none.
pub fn last_name(name: &str) -> Option<&str> {
    let last = name.rsplit("::").next().unwrap_or(name);
    (!last.is_empty() && is_name(last) && last.chars().all(is_letter)).then_some(last)
}

/// Tests often have a whole sentence as their name. Whatever goes on for longer without a `_` is a
/// key, or a picture written as text.
fn is_name(word: &str) -> bool {
    word.len() <= 200 && word.split('_').all(|part| part.len() <= 60)
}

pub fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The names and words in a text, as they are written.
pub fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_letter(c)).filter(|w| is_name(w) && w.chars().any(char::is_alphanumeric))
}

/// Scans identifiers in `text`, yielding `(name, is_ascii, has_underscore, has_upper)` identically
/// to [`names`] in a single pass.
fn for_each_name<'a>(text: &'a str, mut f: impl FnMut(&'a str, bool, bool, bool)) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && CHAR_CLASS[bytes[i] as usize] == 0 {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] >= 0x80 {
            let Some(c) = text[i..].chars().next() else { break };
            if !c.is_alphanumeric() {
                i += c.len_utf8();
                continue;
            }
        }
        let start = i;
        let mut has_alnum = false;
        let mut has_underscore = false;
        let mut has_upper = false;
        let mut is_ascii = true;
        let mut part_len = 0usize;
        let mut too_long_part = false;
        while i < len {
            match CHAR_CLASS[bytes[i] as usize] {
                0 => break,
                1 => {
                    has_alnum = true;
                    part_len += 1;
                    too_long_part |= part_len > 60;
                    i += 1;
                }
                2 => {
                    has_alnum = true;
                    has_upper = true;
                    part_len += 1;
                    too_long_part |= part_len > 60;
                    i += 1;
                }
                3 => {
                    has_underscore = true;
                    part_len = 0;
                    i += 1;
                }
                _ => {
                    let Some(c) = text[i..].chars().next() else { break };
                    if c.is_alphanumeric() {
                        has_alnum = true;
                        is_ascii = false;
                        let clen = c.len_utf8();
                        part_len += clen;
                        too_long_part |= part_len > 60;
                        i += clen;
                    } else {
                        break;
                    }
                }
            }
        }
        if has_alnum && !too_long_part && i - start <= 200 {
            f(&text[start..i], is_ascii, has_underscore, has_upper);
        }
    }
}

/// Streams every indexed word of `text` to `emit`, reusing `scratch` to avoid per-word allocations.
fn scan_words(text: &str, scratch: &mut String, mut emit: impl FnMut(&str)) {
    let mut first_seen: Option<&str> = None;
    let mut seen: Option<HashSet<&str>> = None;
    for_each_name(text, |name, is_ascii, has_underscore, has_upper| {
        if let Some(set) = &mut seen {
            if !set.insert(name) {
                return;
            }
        } else if let Some(first) = first_seen {
            if first == name {
                return;
            }
            let mut set = HashSet::with_capacity((text.len() / 128).clamp(16, 2048));
            set.insert(first);
            set.insert(name);
            seen = Some(set);
        } else {
            first_seen = Some(name);
        }

        if is_ascii {
            if !has_upper {
                if !has_underscore {
                    emit(stem_str(name));
                } else {
                    emit(name);
                    for part in name.split('_').filter(|part| !part.is_empty()) {
                        emit(stem_str(part));
                    }
                }
                return;
            }
            let mut iter = Parts::new(name, true);
            let first = iter.next();
            let second = iter.next();
            if second.is_some() || has_underscore {
                scratch.clear();
                scratch.push_str(name);
                scratch.make_ascii_lowercase();
                emit(scratch);
            }
            for part in [first, second].into_iter().flatten().chain(iter) {
                if part.bytes().any(|b| b.is_ascii_uppercase()) {
                    scratch.clear();
                    scratch.push_str(part);
                    scratch.make_ascii_lowercase();
                    emit(stem_str(scratch));
                } else {
                    emit(stem_str(part));
                }
            }
        } else {
            let mut iter = Parts::new(name, false);
            let first = iter.next();
            let second = iter.next();
            if second.is_some() || has_underscore {
                let lower = name.to_lowercase();
                emit(&lower);
            }
            for part in [first, second].into_iter().flatten().chain(iter) {
                if part.is_ascii() {
                    if part.bytes().any(|b| b.is_ascii_uppercase()) {
                        scratch.clear();
                        scratch.push_str(part);
                        scratch.make_ascii_lowercase();
                        emit(stem_str(scratch));
                    } else {
                        emit(stem_str(part));
                    }
                } else {
                    let lower = part.to_lowercase();
                    emit(stem_str(&lower));
                }
            }
        }
    });
}

/// Every word that a text can be found by, at least once.
pub fn of(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut scratch = String::new();
    scan_words(text, &mut scratch, |word| out.push(word.to_owned()));
    out
}

/// Collects every distinct indexed word of `text` into `out`, reusing a single scratch buffer.
pub fn collect_into(text: &str, out: &mut BTreeSet<String>) {
    let mut scratch = String::new();
    scan_words(text, &mut scratch, |word| {
        if !out.contains(word) {
            out.insert(word.to_owned());
        }
    });
}

/// Reusable arena for collecting, deduplicating, and joining indexed words without per-token
/// heap allocations.
#[derive(Default)]
pub struct Words {
    buf: String,
    spans: Vec<(usize, usize)>,
    scratch: String,
}

impl Words {
    pub fn push_text(&mut self, text: &str) {
        let buf = &mut self.buf;
        let spans = &mut self.spans;
        scan_words(text, &mut self.scratch, |word| {
            let start = buf.len();
            buf.push_str(word);
            spans.push((start, buf.len()));
        });
    }

    pub fn push_in_name(&mut self, text: &str) {
        let buf = &mut self.buf;
        let spans = &mut self.spans;
        scan_words(text, &mut self.scratch, |word| {
            let start = buf.len();
            buf.push(IN_NAME);
            buf.push_str(word);
            spans.push((start, buf.len()));
        });
    }

    pub fn push_defines(&mut self, name: &str) {
        let start = self.buf.len();
        self.buf.push(DEFINES);
        if name.is_ascii() {
            self.scratch.clear();
            self.scratch.push_str(name);
            self.scratch.make_ascii_lowercase();
            self.buf.push_str(&self.scratch);
        } else {
            self.buf.push_str(&name.to_lowercase());
        }
        self.spans.push((start, self.buf.len()));
    }

    pub fn push_path_part(&mut self, name: &str) {
        let start = self.buf.len();
        self.buf.push(PATH);
        push_path_sanitized(&mut self.buf, name);
        self.spans.push((start, self.buf.len()));
    }

    pub fn push_path(&mut self, path: &str) {
        let start = self.buf.len();
        self.buf.push(PATH);
        self.buf.push('_');
        push_path_sanitized(&mut self.buf, path);
        self.spans.push((start, self.buf.len()));
    }

    /// Sorts and deduplicates collected words, keeps at most `max` in lexicographical order, and
    /// joins them with spaces into one pre-sized string. Clears the arena for reuse.
    pub fn finish(&mut self, max: usize) -> String {
        if max == 0 || self.spans.is_empty() {
            self.buf.clear();
            self.spans.clear();
            return String::new();
        }
        let buf = &self.buf;
        self.spans.sort_unstable_by(|&(a0, a1), &(b0, b1)| buf[a0..a1].cmp(&buf[b0..b1]));
        self.spans.dedup_by(|&mut (a0, a1), &mut (b0, b1)| buf[a0..a1] == buf[b0..b1]);
        self.spans.truncate(max);
        let total_len: usize = self.spans.iter().map(|&(s, e)| e - s).sum::<usize>() + self.spans.len() - 1;
        let mut out = String::with_capacity(total_len);
        for (i, &(s, e)) in self.spans.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(&buf[s..e]);
        }
        self.buf.clear();
        self.spans.clear();
        out
    }
}

/// Distinct indexed words of `text`, up to `max` in lexicographical order, joined with spaces.
pub fn distinct_joined(text: &str, max: usize) -> String {
    let mut words = Words::default();
    words.push_text(text);
    words.finish(max)
}

/// What to look for if somebody writes this word.
pub fn wanted(word: &str) -> String {
    let mut iter = Parts::new(word, word.is_ascii());
    let multi = iter.next().is_some() && iter.next().is_some();
    if multi || word.contains('_') {
        word.to_lowercase()
    } else {
        let lower = word.to_lowercase();
        let len = stem_str(&lower).len();
        let mut lower = lower;
        lower.truncate(len);
        lower
    }
}

/// Zero-allocation iterator yielding the parts of a camelCase or snake_case name.
struct Parts<'a> {
    name: &'a str,
    pos: usize,
    ascii: bool,
}

impl<'a> Parts<'a> {
    fn new(name: &'a str, ascii: bool) -> Self {
        Self { name, pos: 0, ascii }
    }
}

impl<'a> Iterator for Parts<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.ascii {
            let b = self.name.as_bytes();
            while self.pos < b.len() && b[self.pos] == b'_' {
                self.pos += 1;
            }
            if self.pos >= b.len() {
                return None;
            }
            let start = self.pos;
            let mut before = b[self.pos];
            self.pos += 1;
            while self.pos < b.len() {
                let c = b[self.pos];
                let next = b.get(self.pos + 1).copied().unwrap_or(b'_');
                // "HTTPServer" is HTTP and Server.
                if c == b'_' || c.is_ascii_uppercase() && (before.is_ascii_lowercase() || before.is_ascii_digit() || before.is_ascii_uppercase() && next.is_ascii_lowercase()) {
                    let part = &self.name[start..self.pos];
                    if c == b'_' {
                        self.pos += 1;
                    }
                    return Some(part);
                }
                before = c;
                self.pos += 1;
            }
            return Some(&self.name[start..]);
        }
        loop {
            if self.pos >= self.name.len() {
                return None;
            }
            let rest = &self.name[self.pos..];
            let mut chars = rest.char_indices().peekable();
            let (_, first) = chars.next()?;
            if first == '_' {
                self.pos += 1;
                continue;
            }
            let start = self.pos;
            let mut before = first;
            while let Some((off, c)) = chars.next() {
                let next = chars.peek().map_or('_', |&(_, nc)| nc);
                if c == '_' || c.is_uppercase() && (before.is_lowercase() || before.is_numeric() || before.is_uppercase() && next.is_lowercase()) {
                    let end = start + off;
                    let part = &self.name[start..end];
                    self.pos = end + usize::from(c == '_');
                    return Some(part);
                }
                before = c;
            }
            self.pos = self.name.len();
            return Some(&self.name[start..]);
        }
    }
}

/// `changed`, `For` and `You` of `changedForYou`.
pub fn parts(name: &str) -> Vec<&str> {
    Parts::new(name, name.is_ascii()).collect()
}

/// A word without its ending: always a prefix slice of `word`, with zero allocations. Rough, but
/// the same for everyone.
pub fn stem_str(word: &str) -> &str {
    if word.len() < 4 || !word.is_ascii() {
        return word;
    }
    let b = word.as_bytes();
    let n = b.len();
    if b[n - 1] == b's' && matches!(b[n - 2], b's' | b'u' | b'i') {
        return word;
    }
    let stem = match b[n - 1] {
        b's' => {
            if n >= 6 && &b[n - 3..] == b"ies" {
                &word[..n - 3]
            } else if n >= 7 && &b[n - 4..] == b"ings" {
                &word[..n - 4]
            } else if n >= 5 && b[n - 2] == b'e' {
                &word[..n - 2]
            } else {
                &word[..n - 1]
            }
        }
        b'g' if n >= 6 && &b[n - 3..] == b"ing" => &word[..n - 3],
        b'd' if n >= 5 && b[n - 2] == b'e' => &word[..n - 2],
        b'e' | b'y' => &word[..n - 1],
        _ => return word,
    };
    // "stopped" is "stop", but "called" is "call".
    match stem.as_bytes() {
        [.., _, a, last] if a == last && !b"lsz".contains(last) && matches!(b[n - 1], b'g' | b'd') => &stem[..stem.len() - 1],
        _ => stem,
    }
}

/// A word without its ending: always its beginning, so that it can be found in a text. Rough, but
/// the same for everyone.
pub fn stem(word: &str) -> String {
    stem_str(word).to_owned()
}

/// These are in every text and say nothing.
const EMPTY: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "has", "have", "how", "i", "if", "in", "is", "it", "its", "no", "not", "of", "on", "or", "so", "that",
    "the", "there", "this", "to", "us", "was", "we", "what", "when", "where", "which", "who", "why", "will", "with", "you",
];

pub fn says_nothing(word: &str) -> bool {
    if word.len() > 5 || !word.is_ascii() {
        return false;
    }
    let mut lower = [0u8; 5];
    for (dst, &src) in lower.iter_mut().zip(word.as_bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    let Ok(s) = std::str::from_utf8(&lower[..word.len()]) else { return false };
    EMPTY.binary_search(&s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_by_its_parts() {
        assert_eq!(of("changed_for_you nextJob HTTPServer2 x"), ["changed_for_you", "chang", "for", "you", "nextjob", "next", "job", "httpserver2", "http", "server2", "x"]);
        assert_eq!(of("_ -- 5.6"), ["5", "6"]);
        let (sentence, key) = ("somebody_who_comes_back_after_a_week_hears_only_of_what_is_still_open", "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
        assert_eq!(of(&format!("{sentence} {key}"))[..3], [sentence, "somebod", "who"]);
        assert_eq!(of(key), Vec::<String>::new());
    }

    #[test]
    fn a_word_is_found_in_its_other_forms() {
        for same in [&["land", "lands", "landing", "landed"][..], &["merge", "merges", "merged", "merging"], &["policy", "policies"], &["stop", "stopped", "stopping"], &["settle", "settled"], &["call", "calls", "called"], &["pass", "passed", "passing"]] {
            let stems: Vec<String> = same.iter().map(|word| stem(word)).collect();
            assert!(stems.iter().all(|s| *s == stems[0]), "{stems:?}");
            assert!(same.iter().all(|word| word.starts_with(&stems[0])));
        }
        assert_eq!(["status", "this", "class", "is", "über"].map(stem), ["status", "this", "class", "is", "über"]);
    }

    #[test]
    fn stem_handles_suffix_priority_double_consonants_and_boundaries() {
        let cases = [
            ("", ""),
            ("a", "a"),
            ("ab", "ab"),
            ("abc", "abc"),
            ("abcd", "abcd"),
            ("aies", "aie"),
            ("abies", "abi"),
            ("abcies", "abc"),
            ("dings", "ding"),
            ("abings", "abing"),
            ("abcings", "abc"),
            ("aied", "aied"),
            ("abced", "abc"),
            ("abing", "abing"),
            ("abbing", "ab"),
            ("stopped", "stop"),
            ("stopping", "stop"),
            ("running", "run"),
            ("pinned", "pin"),
            ("planned", "plan"),
            ("called", "call"),
            ("calling", "call"),
            ("passed", "pass"),
            ("passing", "pass"),
            ("buzzing", "buzz"),
            ("buzzed", "buzz"),
            ("classes", "class"),
            ("boxes", "box"),
            ("make", "mak"),
            ("city", "cit"),
            ("status", "status"),
            ("this", "this"),
            ("class", "class"),
            ("is", "is"),
            ("über", "über"),
            ("straße", "straße"),
        ];
        for (input, expected) in cases {
            assert_eq!(stem_str(input), expected, "stem_str({input:?})");
            assert_eq!(stem(input), expected, "stem({input:?})");
        }
    }

    #[test]
    fn collect_into_and_distinct_joined_and_says_nothing_match_reference() {
        let sample = "changed_for_you nextJob HTTPServer2 stopping called ΟΣ İ _foo foo_ 5.6";
        let expected: String = of(sample).into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(" ");
        assert_eq!(distinct_joined(sample, 100), expected);
        assert_eq!(distinct_joined(sample, 3), expected.split(' ').take(3).collect::<Vec<_>>().join(" "));
        assert_eq!(distinct_joined(sample, 0), "");
        let mut set = BTreeSet::new();
        collect_into(sample, &mut set);
        assert_eq!(set.into_iter().collect::<Vec<_>>().join(" "), expected);

        for word in EMPTY {
            assert!(says_nothing(word));
            assert!(says_nothing(&word.to_uppercase()));
        }
        assert!(!says_nothing("index"));
        assert!(!says_nothing(""));
        assert!(!says_nothing("über"));
        assert_eq!(wanted("HTTPServer2"), "httpserver2");
        assert_eq!(wanted("stopping"), "stop");
        assert_eq!(wanted("_foo"), "_foo");
    }

    #[test]
    fn parts_and_of_handle_acronyms_digits_underscores_and_unicode() {
        assert_eq!(parts(""), Vec::<&str>::new());
        assert_eq!(parts("___"), Vec::<&str>::new());
        assert_eq!(parts("_a_"), ["a"]);
        assert_eq!(parts("a__b"), ["a", "b"]);
        assert_eq!(parts("aBCd"), ["a", "B", "Cd"]);
        assert_eq!(parts("ABCd"), ["AB", "Cd"]);
        assert_eq!(parts("1A2B"), ["1", "A2", "B"]);
        assert_eq!(parts("XMLHttpRequest"), ["XML", "Http", "Request"]);
        assert_eq!(parts("getURLForID"), ["get", "URL", "For", "ID"]);
        assert_eq!(parts("überStraße"), ["über", "Straße"]);
        assert_eq!(parts("ÄÖÜä"), ["ÄÖ", "Üä"]);
        assert_eq!(parts("²Foo"), ["²", "Foo"]);

        // Greek final sigma and Turkish dotted capital I.
        assert_eq!(of("ΟΣ"), ["ος"]);
        assert_eq!(of("İ"), ["i\u{307}"]);
        assert_eq!(of("_foo foo_"), ["_foo", "foo", "foo_", "foo"]);
        assert_eq!(of("___"), Vec::<String>::new());
        assert_eq!(path_part("İ"), format!("{PATH}i_"));
        assert_eq!(path("src/a-b.rs"), format!("{PATH}_src_a_b_rs"));
    }
}
