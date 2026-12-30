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

#[cfg(test)]
mod tests {
    #[test]
    fn paths_are_found_in_sentences() {
        let text = "Look at src/queue.rs:40-60 and `./docs/idea.md`, (crates/hub/), v1.2 or https://example.com/a. Also Cargo.toml.";
        assert_eq!(super::paths(text), ["src/queue.rs", "docs/idea.md", "crates/hub", "Cargo.toml"]);
    }
}
