//! Who uses something. Only a compiler knows that for sure, but a name, what stands before it and
//! what else a file mentions tell nearly as much, in every language.

use knujia_core::paths::leading;
use super::*;
use crate::near::refers;
use std::cell::LazyCell;

/// The most files that are searched for a name, and the most of them that are then read closely.
/// That takes a hundred times longer.
const MOST_SEARCHED: usize = 120;
const MOST_READ: usize = 25;

/// What somebody uses.
pub struct Used<'a> {
    pub path: &'a str,
    pub kind: Kind,
    /// `Queue::next`
    pub whole: &'a str,
    /// `next`
    pub name: &'a str,
    /// Nothing else is called like that.
    pub is_only: bool,
}

/// Says who calls or names it, by the names of the functions they do it in. Tests apart.
pub(super) fn users(look: &Look, f: &File, s: &Symbol, reply: &mut Reply) -> Result<()> {
    let Some(name) = words::last_name(&s.name).filter(|_| s.kind != Kind::Section) else { return Ok(()) };
    let is_only = look.index.find(Rows::File, &[words::defines(name)], 2)?.len() < 2 && f.read(look.versions).outline.iter().filter(|o| words::last_name(&o.name) == Some(name)).count() < 2;
    let used = Used { path: &f.path, kind: s.kind, whole: &s.name, name, is_only };
    let (files, left_out) = look.files(look.files_with(&[words::wanted(name)], MOST_SEARCHED)?)?;
    let is_cut = left_out || files.len() >= MOST_SEARCHED;
    let mut files: Vec<File> = files.into_par_iter().filter(|other| used.may_be_in(other)).collect();
    // Most users of something are not far from it.
    files.sort_by_cached_key(|other| Reverse(other.path.bytes().zip(f.path.bytes()).take_while(|(a, b)| a == b).count()));
    let unread = files.len().saturating_sub(MOST_READ);
    files.truncate(MOST_READ);
    let versions = look.versions;
    let places: Vec<Vec<(String, usize)>> = files.par_iter().map(|other| used.places(other, &other.read(versions), s)).collect();
    // Those who use it most come first.
    let list = |tests: bool, most: usize| {
        let mut list = vec![];
        for (other, places) in files.iter().zip(&places) {
            let those: Vec<String> = places.iter().filter(|(place, _)| is_test(&other.path, place) == tests).map(|(place, line)| format!("{place} {line}")).collect();
            if !those.is_empty() {
                list.push((Reverse(those.len()), format!("{}: {}", leading(&other.path), some(those, most))));
            }
        }
        list.sort();
        list.into_iter().map(|(_, line)| line).collect::<Vec<_>>()
    };
    let (code, tests) = (list(false, 8), list(true, 3));
    // Nothing is searched for by address.
    let how = if look.visit.is_some() { String::new() } else { format!("show \"{name}\"") };
    if !code.is_empty() {
        reply.put("used_by", look.fit(code, 8, &how));
    } else if s.kind == Kind::Function && unread == 0 && !is_cut && !is_test(&f.path, &s.name) {
        reply.put("used_by", if tests.is_empty() { "nobody, as far as names tell" } else { "only tests" });
    }
    if is_cut || unread > 0 {
        reply.put("and", format!("{} more files have this word: {how}", if is_cut { "many".into() } else { unread.to_string() }).trim_end_matches(": "));
    }
    reply.put("tests", look.fit(tests, 3, &how));
    Ok(())
}

impl Used<'_> {
    /// Many things are called "new". Those who mean this one say the name of its type or of its
    /// file, too.
    fn may_be_in(&self, other: &File) -> bool {
        is_text(&other.text)
            && family(&other.path) == family(self.path)
            && whole(&other.str(), self.name).next().is_some()
            && (self.is_only || other.path == self.path || refers(&other.path, &other.text, self.path, self.whole))
    }

    /// The functions of a file that use it, each with the first line where it does.
    fn places(&self, other: &File, parsed: &knujia_code::File, itself: &Symbol) -> Vec<(String, usize)> {
        let Some(used_lines) = parsed.uses.get(self.name) else { return vec![] };
        let text = other.str();
        let all: Vec<&str> = text.lines().collect();
        let mut places = BTreeMap::new();
        let is_variable = LazyCell::new(|| self.is_variable_in(&text));
        for &at in used_lines {
            let line = all.get(at - 1).copied().unwrap_or_default();
            let is_itself = other.path == self.path && itself.lines.contains(&at);
            if is_itself || is_import(line) || !self.is_on(line, &other.path, || *is_variable) {
                continue;
            }
            match knujia_code::at(&parsed.outline, at) {
                Some(s) => _ = places.entry(call(s)).or_insert(at),
                // `impl Queue {` belongs to it.
                None if line.starts_with("impl") => {}
                None => _ = places.entry("line".into()).or_insert(at),
            }
        }
        places.into_iter().collect()
    }

    /// Whether a line of some file means this by its name. Whether that is a variable there is found out
    /// only once, as it takes the whole file.
    pub fn is_on(&self, line: &str, path: &str, is_variable: impl Fn() -> bool) -> bool {
        whole(line, self.name).any(|at| self.is_meant(&line[..at], &line[at + self.name.len()..], family(path), &is_variable))
    }

    /// A variable can have the name of a function, also one of `let (edits, files) = …`.
    pub fn is_variable_in(&self, text: &str) -> bool {
        whole(text, self.name).any(|at| {
            let (before, after) = (&text[..at], text[at + self.name.len()..].trim_start_matches(' '));
            // Such a pattern isn't long, but a line can be.
            let near = before[before.floor_char_boundary(before.len().saturating_sub(200))..].rsplit(['=', '\n', ';']).next().unwrap_or_default();
            let pattern = ["let ", "const ", "var "].iter().find_map(|new| near.rsplit_once(new)).map(|(_, pattern)| pattern);
            pattern.is_some_and(|p| matches!(p, "" | "mut ") || p.contains(['(', '[', '{'])) || after.starts_with('=') && !after.starts_with("==") && before.trim_end_matches(' ').ends_with(['\n', ';'])
        })
    }

    /// Whether this is meant by its name, with that before and after it.
    fn is_meant(&self, before: &str, after: &str, family: &str, is_variable: impl Fn() -> bool) -> bool {
        // `Other::new()` is another one. Of `queue.next()` nobody knows what the queue is, unless
        // it is a type.
        let of = before.trim_end_matches("::").trim_end_matches('.');
        if !self.is_only && of.len() < before.len() {
            let of = of.rsplit(|c| !words::is_letter(c)).next().unwrap_or_default();
            let file = self.path.rsplit('/').next().and_then(|n| n.split('.').next()).unwrap_or_default();
            let is_owner = of == self.whole.rsplit("::").nth(1).unwrap_or(file) || matches!(of, "" | "Self" | "self" | "crate" | "super");
            if !is_owner && (before.ends_with("::") || of.starts_with(char::is_uppercase)) {
                return false;
            }
        }
        let is_called = after.starts_with(['(', '!', '<', '`']) || after.starts_with("::") || before.ends_with("::");
        self.kind != Kind::Function || is_called || after.starts_with([')', ',']) && !is_variable() || matches!(family, "rb" | "sh" | "bash" | "css")
    }
}

pub fn is_import(line: &str) -> bool {
    ["use ", "pub use ", "import ", "from ", "export {", "export *", "#include"].iter().any(|start| line.trim_start().starts_with(start))
}

/// The languages that can call each other.
pub fn family(path: &str) -> &str {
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
