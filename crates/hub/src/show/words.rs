//! Words as the index has them. A name such as `changed_for_you` or `nextJob` is there as a whole
//! and in parts, and a part without its ending, so that "conflicts" finds `settle_conflict`.

use std::collections::HashSet;

/// Marks a word as a name that a file defines. No text has these letters: they mean nothing.
const DEFINES: char = '\u{e000}';
/// Marks a part of such a name.
const IN_NAME: char = '\u{e001}';
/// Marks the name of a file.
const FILE: char = '\u{e002}';
/// Marks the name of a directory that the file is in.
const DIR: char = '\u{e003}';

pub fn defines(name: &str) -> String {
    format!("{DEFINES}{}", name.to_lowercase())
}

pub fn in_name(word: &str) -> String {
    format!("{IN_NAME}{word}")
}

fn as_word(mark: char, name: &str) -> String {
    format!("{mark}{}", name.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "_"))
}

pub fn file_name(path: &str) -> String {
    as_word(FILE, path.rsplit('/').next().unwrap_or(path))
}

pub fn dir_name(path: &str) -> String {
    as_word(DIR, path.rsplit('/').next().unwrap_or(path))
}

/// What a name is called without the types around it. A whole `impl A for B` has none.
pub fn last_name(name: &str) -> Option<&str> {
    let last = name.rsplit("::").next().unwrap_or(name);
    (!last.is_empty() && last.len() <= LONGEST && last.chars().all(is_letter)).then_some(last)
}

const LONGEST: usize = 60;

pub fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The names and words in a text, as they are written.
pub fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_letter(c)).filter(|w| w.len() <= LONGEST && w.chars().any(char::is_alphanumeric))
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
    let mut word = word;
    if word.len() < 4 || !word.is_ascii() {
        return word.into();
    }
    let cut = |word: &str, end: &str, least: usize| word.strip_suffix(end).filter(|rest| rest.len() >= least).map(str::len);
    if let Some(len) = cut(word, "ies", 3) {
        return word[..len].into();
    }
    if !word.ends_with("ss") && !word.ends_with("us") && !word.ends_with("is") {
        word = &word[..cut(word, "s", 3).unwrap_or(word.len())];
    }
    if let Some(len) = cut(word, "ing", 3).or_else(|| cut(word, "ed", 3)) {
        word = &word[..len];
        let end = word.as_bytes();
        if end.len() > 3 && end[end.len() - 1] == end[end.len() - 2] && !b"lsz".contains(&end[end.len() - 1]) {
            word = &word[..word.len() - 1];
        }
    }
    word = &word[..cut(word, "e", 3).or_else(|| cut(word, "y", 3)).unwrap_or(word.len())];
    word.into()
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
}
