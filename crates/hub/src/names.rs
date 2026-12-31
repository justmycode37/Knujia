//! Names in what agents write: files, functions, ids. And what must not be in a text for people.

use crate::project::View;
use knujia_core::ids::{Ref, parse_ref};
use knujia_core::reply::short;
use knujia_core::{Result, err};
use std::collections::HashSet;

/// The words of a text, without the marks around them.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "[]{}<>\"'`,;“”„«»".contains(c)).map(|word| word.trim_start_matches('(').trim_end_matches(['.', ':', '!', '?'])).filter(|word| !word.is_empty())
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

fn is_file(path: &str) -> bool {
    let ending = |end: &str| (1..=8).contains(&end.len()) && end.bytes().all(|c| c.is_ascii_alphanumeric()) && end.bytes().any(|c| c.is_ascii_alphabetic());
    path.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && ending(end))
}

/// Everything that looks like the name of a function or a type: `land()`, `Queue::next`, `wait_s`,
/// `WorkState`. Each as it is written, without what is called with it.
pub fn functions(text: &str) -> Vec<String> {
    once(words(text).filter_map(|word| {
        let name = word.split('(').next().unwrap_or_default().trim_end_matches(')');
        let is_name = !name.is_empty() && name.split("::").all(|part| part.starts_with(|c: char| c.is_alphabetic() || c == '_') && part.chars().all(|c| c.is_alphanumeric() || c == '_'));
        (is_name && (word.contains('(') || name.contains("::") || name.trim_matches('_').contains('_') || humps(name) > 1)).then(|| name.to_string())
    }))
}

/// Everything that looks like an id: T4, C12.
pub fn refs(text: &str) -> Vec<Ref> {
    let ids = text.split(|c: char| !c.is_alphanumeric()).filter(|word| word.starts_with(|c: char| c.is_ascii_uppercase()));
    ids.filter_map(parse_ref).fold(vec![], |mut found, id| {
        if found.len() < 20 && !found.contains(&id) {
            found.push(id);
        }
        found
    })
}

/// Of how many words a name consists that shows them with capitals: 2 for `WorkState` and `wordCount`.
fn humps(name: &str) -> usize {
    let starts = name.chars().zip(name.chars().skip(1)).filter(|(a, b)| a.is_lowercase() && b.is_uppercase());
    starts.count() + usize::from(!name.is_empty())
}

// --- Words for people ---

/// Our words, and what to write instead. An ending may follow, as in "merged" or "commits".
const JARGON: &[(&str, &str)] = &[
    ("api", "say what can be connected now"),
    ("backend", "say what works now"),
    ("boolean", "say yes or no"),
    ("codebase", "say \"the project\""),
    ("commit", "say that it is saved, or done"),
    ("crate", "say which part of the product it is"),
    ("diff", "say what is different now"),
    ("endpoint", "say what can be reached or done now"),
    ("frontend", "say what they see"),
    ("json", "say what is in it"),
    ("merge", "say that it is in, or that two things are one now"),
    ("middleware", "leave it out"),
    ("mutex", "leave it out"),
    ("pull request", "say \"a suggestion\""),
    ("rebase", "leave it out"),
    ("refactor", "leave it out: they don't notice it"),
    ("regex", "say what it finds"),
    ("repo", "say \"the project\""),
    ("repository", "say \"the project\""),
    ("schema", "say what is stored now"),
    ("stderr", "say what went wrong"),
    ("stdout", "say what it shows"),
    ("submission", "say \"the work\""),
    ("trunk", "say \"the project\""),
    ("worktree", "leave it out"),
];

/// Parts of names that only code has. "GitHub" and "YouTube" have none of them.
const CODE_PARTS: &[&str] = &["Args", "Builder", "Client", "Config", "Context", "Error", "Factory", "Handler", "Id", "Manager", "Provider", "Request", "Response", "Result", "Server", "Service", "State", "Tree", "Type", "Utils"];

/// Where code lies. In front of a slash it makes a path, unlike in "and/or".
const CODE_PLACES: &[&str] = &["app", "bin", "build", "crates", "dist", "docs", "lib", "node_modules", "packages", "public", "scripts", "src", "target", "test", "tests"];

const MOST: usize = 1000;

/// Refuses a text for people that has something of ours in it: ids, paths, code, or words that only
/// those know who build software. It rather lets something through than being a nuisance, and what
/// people here have said themselves they understand.
pub fn for_people(view: &View, text: &str) -> Result<()> {
    if plain(text, &HashSet::new()).is_ok() {
        return Ok(());
    }
    let said: Vec<String> = view.column(
        "SELECT * FROM (SELECT text FROM messages WHERE sender IN (SELECT name FROM agents WHERE person) ORDER BY id DESC LIMIT 100)
         UNION ALL SELECT * FROM (SELECT wish FROM tasks WHERE wish <> '' ORDER BY id DESC LIMIT 100)",
        (),
    )?;
    plain(text, &said.iter().flat_map(|text| text.split_whitespace()).map(|word| bare(word).to_lowercase()).collect())
}

fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '/')
}

fn plain(text: &str, known: &HashSet<String>) -> Result<()> {
    let refuse = |what: &str, instead: &str| {
        let what = short(what, 60);
        Err(err!("not_plain", "A person doesn't know what \"{what}\" is.").next(format!("Write it in their words: {instead}. They read this, not the code.")))
    };
    let length = text.chars().count();
    if length > MOST {
        return Err(err!("too_long", "Nobody reads {length} characters.").next(format!("Say what matters to them in a few sentences, at most {MOST} characters.")));
    }
    if let Some(code) = ["`", "::", "=>", "->", "==", "&&", "()", "</", "/>", "{\"", "};"].iter().find(|code| text.contains(**code)) {
        return refuse(code, "without code");
    }
    let mut before = "";
    for raw in text.split_whitespace() {
        let word = bare(raw);
        let small = word.to_lowercase();
        if known.contains(&small) {
            continue;
        }
        let is_link = raw.contains("://");
        if !is_link && let Some(path) = path_in(word) {
            return refuse(path, "say which part of the product it is");
        }
        if !is_link && word.split(['/', '-']).any(|w| w.trim_matches('_').contains('_') || is_camel(w)) {
            return refuse(word, "say what it does, not what it is called");
        }
        // "M3" may be a chip in a Mac.
        let is_id = |w: &str| w.starts_with(|c: char| "CKMSTW".contains(c)) && parse_ref(w).is_some();
        let chip = word.starts_with('M') && word.len() == 2;
        if is_id(word) && !chip {
            return refuse(word, "say what it is about instead of its id");
        }
        for (jargon, instead) in JARGON {
            let hit = match jargon.split_once(' ') {
                Some((first, second)) => before == first && is_form_of(&small, second),
                None => small.split('-').any(|part| is_form_of(part, jargon)),
            };
            if hit && !known.iter().any(|word| is_form_of(word, jargon)) {
                return refuse(word, instead);
            }
        }
        before = if small == "pull" { "pull" } else { "" };
    }
    Ok(())
}

fn is_form_of(word: &str, jargon: &str) -> bool {
    word.strip_prefix(jargon).is_some_and(|end| ["", "s", "d", "ed", "ted", "r", "ing", "ting"].contains(&end))
        // "merging", "rebasing"
        || jargon.strip_suffix('e').is_some_and(|stem| word.strip_prefix(stem) == Some("ing"))
}

fn is_camel(word: &str) -> bool {
    let first = word.chars().take_while(|c| c.is_lowercase()).count();
    if humps(word) < 2 {
        return false;
    }
    // "iPhone" and "eBay" begin with one small letter, "macOS" ends with two capitals.
    if first > 0 {
        return first > 1 && !word.ends_with("OS");
    }
    CODE_PARTS.iter().any(|part| word.ends_with(part) || word.starts_with(part) && word[part.len()..].starts_with(|c: char| c.is_uppercase()))
}

fn path_in(word: &str) -> Option<&str> {
    const ENDINGS: &[&str] = &["c", "cpp", "css", "go", "h", "html", "java", "js", "json", "jsx", "kt", "lock", "md", "php", "py", "rb", "rs", "scss", "sh", "sql", "swift", "toml", "ts", "tsx", "yaml", "yml"];
    // The same ending in capitals belongs to a product: "Node.js" is one too.
    let has_ending = word.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && ENDINGS.contains(&end) && !(end == "js" && name.starts_with(char::is_uppercase)));
    let parts: Vec<&str> = word.split('/').collect();
    let numbers = parts.iter().all(|part| part.bytes().all(|c| c.is_ascii_digit()));
    let place = parts.len() > 1 && (word.starts_with('/') || CODE_PLACES.contains(&parts[0]) || parts.len() > 3);
    (has_ending || place && !numbers).then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::ids::*;

    #[test]
    fn paths_are_found_in_sentences() {
        let text = "Look at src/queue.rs:40-60 and `./docs/idea.md`, (crates/hub/), v1.2 or https://example.com/a. Also Cargo.toml.";
        assert_eq!(paths(text), ["src/queue.rs", "docs/idea.md", "crates/hub", "Cargo.toml"]);
        assert_eq!(paths("(see src/a.rs). src/a.rs"), ["src/a.rs"]);
    }

    #[test]
    fn functions_are_found_in_sentences() {
        let text = "I make `Queue::next(wait: u64)` async, land() stays. See WorkState, wait_s, tell(tx, x) and Paris (nice), v1.2, _, a::";
        assert_eq!(functions(text), ["Queue::next", "land", "WorkState", "wait_s", "tell"]);
    }

    #[test]
    fn ids_are_found_in_sentences() {
        assert_eq!(refs("After T4 (not t5) comes C12, T4, X9 and K3."), [Ref::Task(TaskId(4)), Ref::Change(ChangeId(12)), Ref::Checkpoint(CheckpointId(3))]);
    }

    #[test]
    fn long_texts_take_no_time() {
        let text: String = (0..20_000).map(|i| format!("src/f{i}.rs f{i}() T{i} ")).collect();
        let started = std::time::Instant::now();
        assert_eq!((paths(&text).len(), functions(&text).len(), refs(&text).len()), (20_000, 20_000, 20));
        assert!(started.elapsed().as_secs() < 60);
        for text in ["", "(", "::", "/", "//", ".", "()", "ä()", "\u{0}", "a/", "T", "Ⅻ::ß"] {
            _ = (paths(text), functions(text), refs(text), plain(text, &HashSet::new()));
        }
    }

    #[test]
    fn people_read_plain_words() {
        for text in [
            "Search finds everything at once.", "It works on your iPhone, iPad and Mac with an M3 chip, 24/7.", "Your GitHub stays up to date by itself.",
            "You can sign in with YouTube, PayPal or eBay and/or by mail.", "On macOS it starts 3x faster: 1.4 s, before 5 s.", "See https://example.com/src/a_b for more.",
            "Only here: nothing leaves your Mac", "Es gibt jetzt einen dunklen Modus. Größer/kleiner geht auch!", "Done on 30/12/2026.", "It runs on Node.js", "Emergency exits and committees",
            "Rapid replies, reported at once", "Meet at the T-junction in B4", "",
        ] {
            assert!(plain(text, &HashSet::new()).is_ok(), "{text}: {:?}", plain(text, &HashSet::new()));
        }
    }

    #[test]
    fn people_never_read_our_words() {
        for (text, word) in [
            ("The hub merges faster", "merges"), ("Nach dem Commit ist alles da", "Commit"), ("T4 is done", "T4"), ("See M77.", "M77"), ("Fixed src/hub.rs", "src/hub.rs"),
            ("Changed app/start", "app/start"), ("I changed index.html", "index.html"), ("The field wait_s is gone", "wait_s"), ("wordCount is right", "wordCount"),
            ("No more HubError", "HubError"), ("Calls land() twice", "()"), ("Set `x`", "`"), ("Opened a pull request", "request"), ("The API is stable", "API"),
            ("Merging is safe", "Merging"), ("Two new REST-APIs", "REST-APIs"), ("It is on trunk", "trunk"),
        ] {
            let error = plain(text, &HashSet::new()).unwrap_err();
            assert!(error.is("not_plain") && error.message.contains(&format!("\"{word}\"")) && !error.next.is_empty(), "{text}: {error:?}");
        }
        assert!(plain(&"word ".repeat(300), &HashSet::new()).unwrap_err().is("too_long"));
    }

    #[test]
    fn functions_are_told_from_words() {
        let text = "I change land(ctx) and Queue::next in work_out.rs, then `mergeFile`: a new T5 of merge_trees, at 10:30. Save it (now).";
        assert_eq!(functions(text), ["land", "Queue::next", "mergeFile", "merge_trees"]);
    }
}
