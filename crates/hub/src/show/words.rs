//! Words as the index has them. A name such as `changed_for_you` or `nextJob` is there as a whole
//! and in parts, and a part without its ending, so that "conflicts" finds `settle_conflict`.

use std::collections::HashSet;

/// Marks a word as a name that a file defines. No text has these letters: they mean nothing.
const DEFINES: char = '\u{e000}';
/// Marks a part of such a name.
const IN_NAME: char = '\u{e001}';
/// Marks where a file is.
const PATH: char = '\u{e002}';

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
    format!("{PATH}{}", name.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "_"))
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

/// Every word that a text can be found by, at least once.
pub fn of(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    for name in names(text).filter(|name| seen.insert(*name)) {
        let parts = parts(name);
        if parts.len() > 1 || name.contains('_') {
            out.push(name.to_lowercase());
        }
        out.extend(parts.into_iter().map(|part| stem(&part.to_lowercase())));
    }
    out
}

/// What to look for if somebody writes this word.
pub fn wanted(word: &str) -> String {
    if parts(word).len() > 1 || word.contains('_') { word.to_lowercase() } else { stem(&word.to_lowercase()) }
}

/// `changed`, `For` and `You` of `changedForYou`.
pub fn parts(name: &str) -> Vec<&str> {
    let mut parts = vec![];
    let mut start = 0;
    let mut before = '_';
    let mut chars = name.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map_or('_', |(_, c)| *c);
        // "HTTPServer" is HTTP and Server.
        if c == '_' || c.is_uppercase() && (before.is_lowercase() || before.is_numeric() || before.is_uppercase() && next.is_lowercase()) {
            parts.push(&name[start..at]);
            start = at + usize::from(c == '_');
        }
        before = c;
    }
    parts.push(&name[start..]);
    parts.retain(|part| !part.is_empty());
    parts
}

/// A word without its ending: always its beginning, so that it can be found in a text. Rough, but
/// the same for everyone.
pub fn stem(word: &str) -> String {
    let is_whole = word.len() < 4 || !word.is_ascii() || ["ss", "us", "is"].iter().any(|end| word.ends_with(end));
    let without = |end: &&str| word.strip_suffix(end).filter(|rest| rest.len() >= 3 && !is_whole);
    let Some(stem) = ["ies", "ings", "ing", "ed", "es", "s", "e", "y"].iter().find_map(without) else { return word.into() };
    // "stopped" is "stop", but "called" is "call".
    match stem.as_bytes() {
        [.., _, a, b] if a == b && !b"lsz".contains(b) && word.ends_with(['g', 'd']) => stem[..stem.len() - 1].into(),
        _ => stem.into(),
    }
}

/// These are in every text and say nothing.
const EMPTY: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "has", "have", "how", "i", "if", "in", "is", "it", "its", "no", "not", "of", "on", "or", "so", "that",
    "the", "there", "this", "to", "us", "was", "we", "what", "when", "where", "which", "who", "why", "will", "with", "you",
];

pub fn says_nothing(word: &str) -> bool {
    EMPTY.contains(&word.to_lowercase().as_str())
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
            assert_eq!(stem(input), expected, "stem({input:?})");
        }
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
