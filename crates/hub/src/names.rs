//! Names in what agents write: files and ids. And what must not be in a text for people.

use crate::project::View;
use crate::rows::Task;
use knujia_core::ids::{Ref, parse_ref};
use knujia_core::reply::short;
use knujia_core::{Error, Result, err};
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

fn is_file(path: &str) -> bool {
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

// --- Words for people ---

/// Our words. An ending may follow, as in "merged" or "commits".
const JARGON: &[&str] = &[
    "backend", "boolean", "codebase", "commit", "crate", "diff", "endpoint", "frontend", "merge", "middleware", "mutex", "pull request", "rebase", "refactor", "regex", "repo",
    "repository", "stderr", "stdout", "submission", "trunk", "worktree",
];

/// Parts of names that only code has. "GitHub" and "YouTube" have none of them.
const CODE_PARTS: &[&str] = &["Args", "Builder", "Client", "Config", "Context", "Error", "Factory", "Handler", "Id", "Manager", "Provider", "Request", "Response", "Result", "Server", "Service", "State", "Tree", "Type", "Utils"];

/// Where code lies. In front of a slash it makes a path, unlike in "and/or".
const CODE_PLACES: &[&str] = &["app", "bin", "build", "crates", "dist", "docs", "lib", "node_modules", "packages", "public", "scripts", "src", "target", "test", "tests"];

const MOST: usize = 1000;

/// A text as people get to read it: without the ticks around names, and a task goes by its title
/// instead of its id. Refuses what still has something of ours in it: paths, code, or words that only
/// those know who build software. It rather lets something through than being a nuisance, and what
/// people here have said themselves they understand.
pub fn for_people(view: &View, text: &str) -> Result<String> {
    if plain(text, &HashSet::new()).is_ok() {
        return Ok(text.into());
    }
    let said: Vec<String> = view.column(
        "SELECT * FROM (SELECT text FROM messages WHERE sender IN (SELECT name FROM agents WHERE person) ORDER BY id DESC LIMIT 100)
         UNION ALL SELECT * FROM (SELECT wish FROM tasks WHERE wish <> '' ORDER BY id DESC LIMIT 100)",
        (),
    )?;
    let known: HashSet<String> = said.iter().flat_map(|text| text.split_whitespace()).map(|word| bare(word).to_lowercase()).collect();
    // Agents put ticks around code. One word may be the name of something, more are what one types.
    let ticks: Vec<&str> = text.split('`').collect();
    for typed in ticks[..ticks.len() - 1].iter().skip(1).step_by(2).filter(|typed| typed.trim().contains(char::is_whitespace)) {
        if !typed.split_whitespace().all(|word| known.contains(&bare(word).to_lowercase())) {
            return Err(not_plain(typed.trim()));
        }
    }
    let mut clean = String::new();
    for word in text.replace('`', "").split_inclusive(char::is_whitespace) {
        let id = bare(word);
        let task: Option<Task> = match parse_ref(id) {
            Some(Ref::Task(task)) if id.starts_with('T') && !known.contains(&id.to_lowercase()) => view.first("WHERE id = ?1", (task,))?,
            _ => None,
        };
        clean += &task.map_or_else(|| word.into(), |task| word.replace(id, &format!("\"{}\"", task.title)));
    }
    plain(&clean, &known)?;
    Ok(clean)
}

fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '/')
}

fn not_plain(what: &str) -> Error {
    err!("not_plain", "A person doesn't know what \"{}\" is.", short(what, 60)).next("Say what they notice, in their words, such as \"Parcels can go express\", and not what one types for it. They read this, not the code.")
}

fn plain(text: &str, known: &HashSet<String>) -> Result<()> {
    let refuse = |what: &str| Err(not_plain(what));
    let length = text.chars().count();
    if length > MOST {
        return Err(err!("too_long", "Nobody reads {length} characters.").next(format!("Say what matters to them in a few sentences, at most {MOST} characters.")));
    }
    if let Some(code) = ["`", "::", "=>", "->", "==", "&&", "()", "</", "/>", "{\"", "};", "\": true", "\": false"].iter().find(|code| text.contains(**code)) {
        return refuse(code);
    }
    let mut before = "";
    for raw in text.split_whitespace() {
        let word = bare(raw);
        let small = word.to_lowercase();
        if known.contains(&small) {
            continue;
        }
        // "-q" and "--yes" are options of a command.
        if raw.starts_with('-') && raw.trim_start_matches('-').starts_with(|c: char| c.is_ascii_lowercase()) {
            return refuse(raw);
        }
        let is_link = raw.contains("://");
        if !is_link && let Some(path) = path_in(word) {
            return refuse(path);
        }
        if !is_link && word.split(['/', '-']).any(|w| w.trim_matches('_').contains('_') || is_camel(w)) {
            return refuse(word);
        }
        // "M3" may be a chip in a Mac.
        let is_id = |w: &str| w.starts_with(|c: char| "CKMSTW".contains(c)) && parse_ref(w).is_some();
        let chip = word.starts_with('M') && word.len() == 2;
        if is_id(word) && !chip {
            return refuse(word);
        }
        for jargon in JARGON {
            let hit = match jargon.split_once(' ') {
                Some((first, second)) => before == first && is_form_of(&small, second),
                None => small.split('-').any(|part| is_form_of(part, jargon)),
            };
            if hit && !known.iter().any(|word| is_form_of(word, jargon)) {
                return refuse(word);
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
    if !word.chars().zip(word.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase()) {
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
    fn ids_are_found_in_sentences() {
        assert_eq!(refs("After T4 (not t5) comes C12, T4, X9 and K3."), [Ref::Task(TaskId(4)), Ref::Change(ChangeId(12)), Ref::Checkpoint(CheckpointId(3))]);
    }

    #[test]
    fn long_texts_take_no_time() {
        let text: String = (0..20_000).map(|i| format!("src/f{i}.rs T{i} ")).collect();
        let started = std::time::Instant::now();
        assert_eq!((paths(&text).len(), refs(&text).len()), (20_000, 20));
        assert!(started.elapsed().as_secs() < 60);
        for text in ["", "(", "::", "/", "//", ".", "()", "ä()", "\u{0}", "a/", "T", "Ⅻ::ß"] {
            _ = (paths(text), refs(text), plain(text, &HashSet::new()));
        }
    }

    #[test]
    fn people_read_plain_words() {
        for text in [
            "Search finds everything at once.", "It works on your iPhone, iPad and Mac with an M3 chip, 24/7.", "Your GitHub stays up to date by itself.",
            "You can sign in with YouTube, PayPal or eBay and/or by mail.", "On macOS it starts 3x faster: 1.4 s, before 5 s.", "See https://example.com/src/a_b for more.",
            "Only here: nothing leaves your Mac", "Es gibt jetzt einen dunklen Modus. Größer/kleiner geht auch!", "Done on 30/12/2026.", "At -5 °C it stops - and tells you", "It runs on Node.js", "Emergency exits and committees",
            "Rapid replies, reported at once", "Meet at the T-junction in B4", "",
            "Quotes now read: \"4.30 € (net 3.61 €, VAT 0.69 €), there in 1 day\".", "If you lose a computer, one word signs it out: knujia logout",
        ] {
            assert!(plain(text, &HashSet::new()).is_ok(), "{text}: {:?}", plain(text, &HashSet::new()));
        }
    }

    #[test]
    fn people_never_read_our_words() {
        for (text, word) in [
            ("The hub merges faster", "merges"), ("Nach dem Commit ist alles da", "Commit"), ("T4 is done", "T4"), ("See M77.", "M77"), ("Fixed src/hub.rs", "src/hub.rs"),
            ("Changed app/start", "app/start"), ("I changed index.html", "index.html"), ("The field wait_s is gone", "wait_s"), ("wordCount is right", "wordCount"),
            ("No more HubError", "HubError"), ("Calls land() twice", "()"), ("Set `x`", "`"), ("Give a parcel \"express\": true", "\": true"), ("Opened a pull request", "request"),
            ("Merging is safe", "Merging"), ("Two new sub-repos", "sub-repos"), ("python3 -m unittest: 26 tests passed", "-m"), ("It is on trunk", "trunk"),
        ] {
            let error = plain(text, &HashSet::new()).unwrap_err();
            assert!(error.is("not_plain") && error.message.contains(&format!("\"{word}\"")) && !error.next.is_empty(), "{text}: {error:?}");
        }
        assert!(plain(&"word ".repeat(300), &HashSet::new()).unwrap_err().is("too_long"));
    }
}
