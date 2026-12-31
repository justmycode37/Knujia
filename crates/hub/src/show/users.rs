//! Who uses something. Only a compiler knows that for sure, but a name, what stands before it and
//! what else a file mentions tell nearly as much, in every language.

use super::*;
use crate::near::refers;

/// The most files that are searched for a name, and the most of them that are then read closely.
/// That takes a hundred times longer.
const MOST_SEARCHED: usize = 120;
const MOST_READ: usize = 25;

/// What somebody uses.
struct Used<'a> {
    f: &'a File,
    s: &'a Symbol,
    name: &'a str,
    /// Nothing else is called like that.
    is_only: bool,
}

/// Says who calls or names it, by the names of the functions they do it in. Tests apart.
pub fn users(look: &Look, f: &File, s: &Symbol, reply: &mut Reply) -> Result<()> {
    let Some(name) = words::last_name(&s.name).filter(|_| s.kind != Kind::Section) else { return Ok(()) };
    let is_only = look.index.find(Rows::File, &[words::defines(name)], 2)?.len() < 2 && f.outline(look.versions).iter().filter(|o| words::last_name(&o.name) == Some(name)).count() < 2;
    let used = Used { f, s, name, is_only };
    let (files, left_out) = look.files(look.files_with(&[words::wanted(name)], MOST_SEARCHED)?)?;
    let is_cut = left_out || files.len() >= MOST_SEARCHED;
    let mut files: Vec<File> = files.into_par_iter().filter(|other| used.may_be_in(other)).collect();
    // Most users of something are not far from it.
    files.sort_by_cached_key(|other| Reverse(other.path.bytes().zip(f.path.bytes()).take_while(|(a, b)| a == b).count()));
    let unread = files.len().saturating_sub(MOST_READ);
    files.truncate(MOST_READ);
    let versions = look.versions;
    let places: Vec<Vec<(String, usize)>> = files.par_iter().map(|other| used.places(other, &other.outline(versions))).collect();
    // Those who use it most come first.
    let list = |tests: bool, most: usize| {
        let mut list = vec![];
        for (other, places) in files.iter().zip(&places) {
            let those: Vec<String> = places.iter().filter(|(place, _)| is_test(&other.path, place) == tests).map(|(place, line)| format!("{place} {line}")).collect();
            if !those.is_empty() {
                list.push((Reverse(those.len()), format!("{}: {}", other.path, some(those, most))));
            }
        }
        list.sort();
        list.into_iter().map(|(_, line)| line).collect::<Vec<_>>()
    };
    let (code, tests) = (list(false, 8), list(true, 3));
    let how = format!("show \"{name}\"");
    if !code.is_empty() {
        reply.put("used_by", look.fit(code, 8, &how));
    } else if s.kind == Kind::Function && unread == 0 && !is_cut && !is_test(&f.path, &s.name) {
        reply.put("used_by", if tests.is_empty() { "nobody, as far as names tell" } else { "only tests" });
    }
    if is_cut || unread > 0 {
        reply.put("and", format!("{} more files have this word: {how}", if is_cut { "many".into() } else { unread.to_string() }));
    }
    reply.put("tests", look.fit(tests, 3, &how));
    Ok(())
}

impl Used<'_> {
    /// Many things are called "new". Those who mean this one say the name of its type or of its
    /// file, too.
    fn may_be_in(&self, other: &File) -> bool {
        is_text(&other.text)
            && family(&other.path) == family(&self.f.path)
            && whole(&other.str(), self.name).next().is_some()
            && (self.is_only || other.path == self.f.path || refers(&other.text, &self.f.path, &self.s.name))
    }

    /// The functions of a file that use it, each with the first line where it does.
    fn places(&self, other: &File, symbols: &[Symbol]) -> Vec<(String, usize)> {
        let text = other.str();
        let all: Vec<&str> = text.lines().collect();
        // A variable can have the name of a function.
        let is_variable = ["let ", "let mut ", "const ", "var "].iter().any(|new| text.contains(&format!("{new}{}", self.name)));
        let mut places = BTreeMap::new();
        for u in knujia_code::uses(&other.path, &other.text).iter().filter(|u| u.name == self.name) {
            let line = all.get(u.line - 1).copied().unwrap_or_default();
            let is_itself = other.path == self.f.path && self.s.lines.contains(&u.line);
            if is_itself || is_import(line) || !whole(line, self.name).any(|at| self.is_meant(&line[..at], &line[at + self.name.len()..], family(&other.path), is_variable)) {
                continue;
            }
            match knujia_code::at(symbols, u.line) {
                Some(s) => _ = places.entry(call(s)).or_insert(u.line),
                // `impl Queue {` belongs to it.
                None if line.starts_with("impl") => {}
                None => _ = places.entry("line".into()).or_insert(u.line),
            }
        }
        places.into_iter().collect()
    }

    /// Whether this is meant by its name, with that before and after it.
    fn is_meant(&self, before: &str, after: &str, family: &str, is_variable: bool) -> bool {
        // `Other::new()` is another one. Of `queue.next()` nobody knows what the queue is, unless
        // it is a type.
        let of = before.trim_end_matches("::").trim_end_matches('.');
        if !self.is_only && of.len() < before.len() {
            let of = of.rsplit(|c| !words::is_letter(c)).next().unwrap_or_default();
            let file = self.f.path.rsplit('/').next().and_then(|n| n.split('.').next()).unwrap_or_default();
            let is_owner = of == self.s.name.rsplit("::").nth(1).unwrap_or(file) || matches!(of, "" | "Self" | "self" | "crate" | "super");
            if !is_owner && (before.ends_with("::") || of.starts_with(char::is_uppercase)) {
                return false;
            }
        }
        let is_called = after.starts_with(['(', '!', '<', '`']) || after.starts_with("::") || before.ends_with("::");
        self.s.kind != Kind::Function || is_called || !is_variable && after.starts_with([')', ',']) || matches!(family, "rb" | "sh" | "bash" | "css")
    }
}

pub fn is_import(line: &str) -> bool {
    ["use ", "pub use ", "import ", "from ", "#include"].iter().any(|start| line.trim_start().starts_with(start))
}

/// The languages that can call each other.
fn family(path: &str) -> &str {
    match path.rsplit(['.', '/']).next().unwrap_or_default() {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => "js",
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" => "c",
        "java" | "kt" | "kts" | "scala" => "java",
        other => other,
    }
}

/// Where a name stands as a whole word.
fn whole<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    memchr::memmem::find_iter(text.as_bytes(), name).filter(move |at| !text[..*at].ends_with(words::is_letter) && !text[at + name.len()..].starts_with(words::is_letter))
}
