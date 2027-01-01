//! Names of files in what agents write.

use std::collections::HashSet;

/// The words of a text, without the marks around them.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "[]{}<>\"'`,;“”„«»".contains(c)).map(|word| word.trim_start_matches('(').trim_end_matches(['.', ':', '!', '?'])).filter(|word| !word.is_empty())
}

/// Whether a text says what an older one said, in the same or in better words: three of four of them are there.
/// Two texts about different things share up to two of three.
pub fn says(new: &str, old: &str) -> bool {
    let new: HashSet<&str> = words(new).collect();
    let (there, gone): (Vec<&str>, Vec<&str>) = words(old).partition(|word| new.contains(word));
    there.len() >= 3 * gone.len()
}

/// Each only once, in their order.
fn once<T: std::hash::Hash + Eq + Clone>(all: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    all.filter(|one| seen.insert(one.clone())).collect()
}

/// Everything that looks like the path of a file or directory.
pub fn paths(text: &str) -> Vec<String> {
    once(words(text).filter_map(|word| {
        let word = word.trim_end_matches(')').trim_end_matches(['.', ':']).trim_start_matches("./");
        // "src/a.rs:40-60" is a place in it.
        let path = word.split(':').next().unwrap_or_default();
        ((is_file(path) || path.contains('/')) && !word.contains("//")).then(|| path.trim_matches('/').to_string())
    }))
}

pub fn is_file(path: &str) -> bool {
    let ending = |end: &str| (1..=8).contains(&end.len()) && end.bytes().all(|c| c.is_ascii_alphanumeric()) && end.bytes().any(|c| c.is_ascii_alphabetic());
    path.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && ending(end))
}

/// The path that an agent means, as the project has it. Agents write whole paths too, and theirs
/// begin with their directory. Any other path is what it says.
pub fn in_project<'a>(who: &str, path: &'a str) -> &'a str {
    let path = path.trim();
    let own = path.starts_with('/').then(|| path.rsplit_once(&format!("/.knujia/agents/{who}/"))).flatten();
    match own.map_or(path, |(_, rest)| rest).trim_start_matches("./").trim_end_matches('/') {
        "." => "",
        path => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::time::worked;

    #[test]
    fn paths_are_found_in_sentences() {
        let text = "Look at src/queue.rs:40-60 and `./docs/idea.md`, (crates/hub/), v1.2 or https://example.com/a. Also Cargo.toml.";
        assert_eq!(paths(text), ["src/queue.rs", "docs/idea.md", "crates/hub", "Cargo.toml"]);
        assert_eq!(paths("(see src/a.rs). src/a.rs"), ["src/a.rs"]);
    }

    #[test]
    fn long_texts_take_no_time() {
        let text: String = (0..20_000).map(|i| format!("src/f{i}.rs ")).collect();
        let before = worked();
        assert_eq!(paths(&text).len(), 20_000);
        assert!((worked() - before).as_secs() < 20, "{:?}", worked() - before);
        for text in ["", "(", "::", "/", "//", ".", "()", "ä()", "\u{0}", "a/", "Ⅻ::ß"] {
            _ = paths(text);
        }
    }
}
