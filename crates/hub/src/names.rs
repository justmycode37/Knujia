//! Names in what agents write: files, functions, ids, other agents.

/// Everything that looks like the path of a file or directory.
pub fn paths(text: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for word in text.split(|c: char| c.is_whitespace() || "()[]{}<>\"'`,;".contains(c)) {
        let word = word.trim_end_matches(['.', ':', '!', '?']).trim_start_matches("./");
        // "src/a.rs:40-60" is a place in it.
        let path = word.split(':').next().unwrap_or_default();
        let is_file = path.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && (1..=8).contains(&end.len()) && end.bytes().all(|c| c.is_ascii_alphanumeric()) && end.bytes().any(|c| c.is_ascii_alphabetic()));
        if (is_file || path.contains('/')) && !word.contains("//") && !found.iter().any(|p| p == path) {
            found.push(path.trim_end_matches('/').into());
        }
    }
    found
}

/// Everything that looks like the name of a function or a type: `land()`, `Queue::next`, `merge_file`,
/// `mergeFile`. A plain word could be anything.
pub fn functions(text: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    let in_word = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
    let mut rest = text;
    while let Some(start) = rest.find(in_word) {
        let word = &rest[start..];
        let end = word.find(|c| !in_word(c)).unwrap_or(word.len());
        rest = &word[end..];
        let word = word[..end].trim_matches(':');
        let is_path = rest.starts_with(['/', '.']) && rest[1..].starts_with(char::is_alphanumeric);
        let humps = word.chars().zip(word.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase());
        let is_name = rest.starts_with('(') || word.contains("::") || word.trim_matches('_').contains('_') || humps;
        if is_name && !is_path && word.starts_with(|c: char| c.is_alphabetic() || c == '_') && !found.iter().any(|f| f == word) {
            found.push(word.into());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths_are_found_in_sentences() {
        let text = "Look at src/queue.rs:40-60 and `./docs/idea.md`, (crates/hub/), v1.2 or https://example.com/a. Also Cargo.toml.";
        assert_eq!(super::paths(text), ["src/queue.rs", "docs/idea.md", "crates/hub", "Cargo.toml"]);
    }

    #[test]
    fn functions_are_told_from_words() {
        let text = "I change land(ctx) and Queue::next in work_out.rs, then `mergeFile`: a new T5 of merge_trees, at 10:30. Save it (now).";
        assert_eq!(super::functions(text), ["land", "Queue::next", "mergeFile", "merge_trees"]);
    }
}
