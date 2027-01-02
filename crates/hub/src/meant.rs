//! Whether a name in one file means what another file defines. Many things are called `new`, `find`
//! or `body`, and whoever hears twice about something else skips the third one too. Of 158 such
//! notices of ours 94 were about something else. So this is a yes only if the file tells: by the path
//! in front of the name, by an import, or by the type of what stands before the dot. It reads Rust,
//! JavaScript and Python. In the others an import doesn't name what it brings.

use crate::show::users::family;
use crate::show::words::is_letter;
use knujia_code::{Kind, Symbol};
use knujia_core::Result;
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::ops::{Range, RangeInclusive};

/// What may be meant: `Queue::next` of `hub/src/queue.rs`.
pub struct Thing<'a> {
    pub path: &'a str,
    pub kind: Kind,
    pub name: &'a str,
    /// What the functions next to it give, by `gifts`.
    pub gifts: &'a Gifts,
}

/// By the whole name of a function: whether the one of its type that it gives is in an `Option` or a `Result`,
/// and `None` if it gives something else. Without what gives nobody knows what.
pub type Gifts = HashMap<String, Option<bool>>;

impl<'a> Thing<'a> {
    /// The type that it belongs to. Modules are written small.
    fn owner(&self) -> Option<&'a str> {
        let is_small = family(self.path) == "rs";
        self.name.rsplit("::").nth(1).filter(|owner| !is_small || owner.starts_with(char::is_uppercase))
    }

    fn last(&self) -> &'a str {
        self.name.rsplit("::").next().unwrap_or(self.name)
    }

    /// What one has to know by name to use it.
    fn first(&self) -> &'a str {
        self.owner().unwrap_or(self.last())
    }

    fn is_call(&self) -> bool {
        self.kind == Kind::Function
    }
}

/// One name that a file brings in.
struct Import {
    lines: RangeInclusive<usize>,
    /// What it is called here. `*` for everything.
    name: String,
    /// Rust: the whole path as it is written. Otherwise the module, and last its name there: `*` for the
    /// module itself, and `default`.
    path: Vec<String>,
    /// JavaScript and Python only.
    from: From,
}

/// Where the path of a module begins.
#[derive(Clone, Copy, PartialEq)]
enum From {
    /// At the top of the project: it was relative to the file.
    Top,
    /// In some directory above the file, or in the `src` of one: `app.models`, `@/utils`.
    Above,
    /// In a package: `lodash`.
    Package,
}

/// Longer ones aren't written by hand.
const MOST_LINES: usize = 200;
const MOST_DEEP: usize = 16;
/// How far something is looked for that began before.
const NEAR: usize = 4000;

/// So much of a line tells what stands there.
const SHORT: usize = 300;
/// So many new lines of a file are looked at for one thing, and so many places on them: all of a
/// minified file is one line.
const MOST_USES: usize = 20;
const MOST_PLACES: usize = 50;

/// Says of some module, by the directory of its crate and its name, whether it makes the thing known as its own.
/// In JavaScript and Python the directory alone is one.
type HandsOn<'a> = &'a dyn Fn(&str, &[&str]) -> Result<bool>;

/// A file that may use a thing. What is the same for every place is found out only once.
pub struct Reader<'a> {
    path: &'a str,
    text: &'a str,
    lines: &'a [Range<usize>],
    outline: &'a [Symbol],
    imports: &'a Imports,
    thing: &'a Thing<'a>,
    hands_on: HandsOn<'a>,
    knows: OnceCell<bool>,
    brings: OnceCell<bool>,
    /// The function that was looked at last, and where it first has something of its own with this name.
    local: Cell<Option<((usize, usize), Option<usize>)>>,
}

#[derive(Default)]
pub struct Imports {
    /// As they stand in the file.
    all: Vec<Import>,
    /// Which of them say a word. Generated files import thousands of things.
    by_word: HashMap<String, Vec<usize>>,
    by_name: HashMap<String, Vec<usize>>,
    /// Where in the file `:` or `=` comes after a word, which may say of what type it is.
    typed: OnceCell<HashMap<Box<str>, Vec<usize>>>,
    /// The names of what the file defines, and by the line the innermost one there, and the innermost function.
    own: OnceCell<HashSet<String>>,
    symbols: OnceCell<Vec<Option<usize>>>,
    functions: OnceCell<Vec<Option<usize>>>,
}

/// So many are looked at that say one word.
const MOST_ALIKE: usize = 20;

/// Whether this can tell for such a file.
pub fn can_tell(path: &str) -> bool {
    matches!(family(path), "rs" | "js" | "py")
}

impl Imports {
    pub fn of(path: &str, text: &str) -> Imports {
        let (mut all, family) = (vec![], family(path));
        let mut lines = text.lines().enumerate();
        while let Some((first, line)) = lines.next() {
            let is_end = |line: &str, so_far: &str| match family {
                "rs" => line.contains(';'),
                "js" => line.contains(['"', '\'', ';']) || so_far.starts_with("export") && line.contains('}'),
                _ if so_far.contains('(') => line.contains(')'),
                _ => !line.ends_with('\\'),
            };
            let Some(begun) = begins(line, family) else { continue };
            let bare = |line: &'_ str| line.split(if family == "py" { "#" } else { "//" }).next().unwrap_or_default().trim_end().len();
            let begun = if family == "py" { &begun[..bare(begun)] } else { begun };
            let (mut whole, mut end) = (begun.to_string(), first);
            let mut is_over = is_end(begun, begun);
            while !is_over && end - first < MOST_LINES {
                let Some((at, line)) = lines.next() else { break };
                whole.push('\n');
                let line = &line[..bare(line)];
                whole.push_str(line);
                end = at;
                is_over = is_end(line, &whole);
            }
            let here = first + 1..=end + 1;
            if family == "rs" {
                expand(whole.split(';').next().unwrap_or_default(), &here, &mut all);
            } else {
                let dir: Vec<&str> = path.split('/').collect();
                brought(&dir[..dir.len() - 1], &whole, family, &here, &mut all);
            }
        }
        let (mut by_word, mut by_name): (HashMap<String, Vec<usize>>, HashMap<String, Vec<usize>>) = Default::default();
        for (i, import) in all.iter().enumerate() {
            by_name.entry(import.name.clone()).or_default().push(i);
            for word in import.path.iter().chain([&import.name]) {
                let those = by_word.entry(word.clone()).or_default();
                if those.last() != Some(&i) {
                    those.push(i);
                }
            }
        }
        Imports { all, by_word, by_name, ..Default::default() }
    }

    /// Those that say this word.
    fn with(&self, word: &str) -> impl Iterator<Item = &Import> {
        self.by_word.get(word).into_iter().flatten().map(|i| &self.all[*i])
    }

    /// Those that bring something by this name.
    fn named(&self, name: &str) -> impl Iterator<Item = &Import> {
        self.by_name.get(name).into_iter().flatten().take(MOST_ALIKE).map(|i| &self.all[*i])
    }

    /// The first one that a line belongs to.
    fn at(&self, line: usize) -> Option<&Import> {
        self.all.get(self.all.partition_point(|i| *i.lines.end() < line)).filter(|i| i.lines.contains(&line))
    }

    /// Whether the file at `path` with these imports has this from elsewhere.
    pub fn hand_on(&self, path: &str, thing: &Thing, hands_on: HandsOn) -> Result<bool> {
        let file = Reader::new(path, "", &[], &[], self, thing, hands_on);
        if family(path) != "rs" {
            return file.has(thing.first());
        }
        let is_it = |i: &Import| {
            let way: Vec<&str> = i.path.iter().map(String::as_str).collect();
            let way = if i.name == "*" { [&way[..way.len() - 1], &[thing.last()]].concat() } else { way };
            way.last() == Some(&thing.last()) && file.leads_to(&way).unwrap_or(false)
        };
        Ok(self.with(thing.last()).chain(self.with("*")).take(MOST_ALIKE).any(is_it))
    }
}

/// An import of JavaScript, up to the file it is from, and that file. In a minified file everything else comes
/// on the same line.
fn statement(text: &str) -> Option<(&str, &str)> {
    let (before, rest) = text.split_at(text.find(['"', '\'', ';'])?);
    let mark = rest.chars().next().filter(|c| *c != ';')?;
    Some((before.trim_end(), rest[1..].split_once(mark)?.0))
}

/// What a statement of JavaScript or Python brings into a file in `dir`.
fn brought(dir: &[&str], text: &str, family: &str, lines: &RangeInclusive<usize>, all: &mut Vec<Import>) {
    let mut push = |(from, module): &(From, Vec<&str>), path: &str, name: &str| {
        let path = module.iter().copied().chain([path]).map(String::from).collect();
        all.push(Import { lines: lines.clone(), name: name.into(), path, from: *from });
    };
    /// `a`, `a as b`, and `a: b` of `require`
    fn names(list: &str) -> impl Iterator<Item = (&str, &str)> {
        list.split(',').filter_map(|one| {
            let one = one.trim_start();
            let one = one.strip_prefix("type ").unwrap_or(one);
            let mut words = one.split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | ')' | '\\')).filter(|word| !word.is_empty());
            let name = words.next()?;
            Some((name, words.find(|word| *word != "as").unwrap_or(name)))
        })
    }
    if family == "py" {
        if let Some((module, list)) = text.strip_prefix("from ").and_then(|rest| rest.split_once(" import")) {
            let Some(module) = module_of_python(dir, module.trim()) else { return };
            names(list).for_each(|(path, name)| push(&module, path, name));
        } else if let Some(list) = text.strip_prefix("import ") {
            for (path, name) in names(list) {
                module_of_python(dir, path).iter().for_each(|module| push(module, "*", name));
            }
        }
        return;
    }
    let Some((before, file)) = statement(text) else { return };
    let Some(module) = module_of_javascript(dir, file) else { return };
    let (list, whole) = if let Some(list) = before.strip_suffix("from") {
        (list.strip_prefix("import").or(list.strip_prefix("export")).unwrap_or(list), "default")
    } else if let Some((list, _)) = before.strip_suffix("require(").and_then(|list| list.split_once('=')) {
        (list.split_once(' ').map_or(list, |(_, list)| list), "default")
    } else {
        return;
    };
    let (outer, inner) = list.split_once('{').unwrap_or((list, ""));
    for (path, name) in names(outer) {
        push(&module, if path == "*" { path } else { whole }, name);
    }
    names(inner.split('}').next().unwrap_or_default()).for_each(|(path, name)| push(&module, path, name));
}

/// `..models.user` in a file in `dir`. Nobody writes long ones by hand, and each name keeps its module.
fn module_of_python<'a>(dir: &[&'a str], module: &'a str) -> Option<(From, Vec<&'a str>)> {
    let inside = module.trim_start_matches('.');
    if module.len() > SHORT {
        return None;
    }
    let parts = inside.split('.').filter(|part| !part.is_empty()).take(MOST_DEEP);
    match module.len() - inside.len() {
        0 => Some((From::Above, parts.collect())),
        ups => Some((From::Top, dir.get(..(dir.len() + 1).checked_sub(ups)?)?.iter().copied().chain(parts).collect())),
    }
}

/// `'../utils/date.js'` in a file in `dir`.
fn module_of_javascript<'a>(dir: &[&'a str], file: &'a str) -> Option<(From, Vec<&'a str>)> {
    let is_relative = file.starts_with('.');
    // `@/utils`, `~/utils`, `#utils` and `$lib/utils` are set up by the project, and mostly mean its `src`.
    let inside = file.trim_start_matches(['@', '~', '#', '$']);
    if file.len() > SHORT {
        return None;
    }
    let mut way: Vec<&str> = if is_relative { dir.to_vec() } else { vec![] };
    for part in inside.split('/').filter(|part| !matches!(*part, "" | ".")).take(MOST_DEEP) {
        if part == ".." { _ = way.pop()? } else { way.push(part) }
    }
    let from = match is_relative {
        true => From::Top,
        false if inside.len() == file.len() && way.len() < 2 => From::Package,
        false => From::Above,
    };
    let last = way.pop().and_then(own_name);
    way.extend(last);
    Some((from, way))
}

/// What a file adds to the module of its directory: `queue` for `queue.ts` and `queue.d.ts`, all of
/// `queue.service`, and nothing for `index.ts`.
fn own_name(file: &str) -> Option<&str> {
    let (bare, end) = file.rsplit_once('.').filter(|(_, end)| matches!(family(end), "js" | "py")).unwrap_or((file, "js"));
    let bare = bare.strip_suffix(".d").unwrap_or(bare);
    (bare != if end == "py" { "__init__" } else { "index" }).then_some(bare)
}

/// The module of a file as JavaScript and Python name it.
fn module(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path.split('/').collect();
    let last = parts.pop().and_then(own_name);
    parts.extend(last);
    parts
}

/// What comes behind `use`, or the whole line elsewhere.
fn begins<'a>(line: &'a str, family: &str) -> Option<&'a str> {
    let line = line.trim_start();
    if family != "rs" {
        let is_import = ["import ", "import{", "from ", "export {", "export *", "export type {"].iter().any(|start| line.starts_with(start));
        let is_required = family == "js" && ["const ", "let ", "var "].iter().any(|start| line.starts_with(start)) && statement(line).is_some_and(|(before, _)| before.ends_with("require("));
        return (is_import || is_required).then_some(line);
    }
    let line = line.strip_prefix("pub").map_or(line, |rest| rest.strip_prefix('(').and_then(|rest| rest.split_once(')')).map_or(rest, |(_, rest)| rest)).trim_start();
    line.strip_prefix("use ")
}

/// `a::{b, c::{self, d as e}}`
fn expand(tree: &str, lines: &RangeInclusive<usize>, all: &mut Vec<Import>) {
    let (mut path, mut marks, mut alias, mut is_alias): (Vec<&str>, Vec<usize>, Option<&str>, bool) = (vec![], vec![0], None, false);
    let mut rest = tree;
    loop {
        rest = rest.trim_start_matches(|c: char| !is_letter(c) && !matches!(c, '{' | '}' | ',' | '*'));
        let end = rest.find(|c| !is_letter(c)).unwrap_or(rest.len()).max(rest.chars().next().filter(|c| !is_letter(*c)).map_or(0, char::len_utf8));
        let (word, after) = rest.split_at(end);
        rest = after;
        match word {
            "{" if marks.len() < MOST_DEEP => marks.push(path.len()),
            "{" => return,
            "as" => is_alias = true,
            "" | "}" | "," => {
                let mark = *marks.last().unwrap_or(&0);
                if path.len() > mark {
                    if path.last() == Some(&"self") && path.len() > 1 {
                        path.pop();
                    }
                    let name = alias.or(path.last().copied()).unwrap_or_default().to_string();
                    all.push(Import { lines: lines.clone(), name, path: path.iter().map(|part| part.to_string()).collect(), from: From::Top });
                }
                path.truncate(mark);
                (alias, is_alias) = (None, false);
                if word == "}" && marks.len() > 1 {
                    marks.pop();
                    path.truncate(marks.last().copied().unwrap_or(0));
                }
                if word.is_empty() {
                    return;
                }
            }
            word if is_alias => alias = Some(word),
            word if path.len() < MOST_DEEP * 2 => path.push(word),
            _ => return,
        }
    }
}

/// The crate that a Rust file is in, by its directory, and its module. All files in `tests/it` are one crate.
fn home(path: &str) -> (&str, Vec<&str>) {
    let parts: Vec<&str> = path.split('/').collect();
    let dirs = &parts[..parts.len() - 1];
    let root = dirs.iter().rposition(|dir| matches!(*dir, "src" | "tests" | "benches" | "examples"));
    let (own, rest) = match root {
        Some(at) if dirs[at] == "src" => (at, at + 1),
        // Each file right in there is a crate of its own.
        Some(at) if at + 1 == dirs.len() => (parts.len(), parts.len()),
        Some(at) => (at + 2, at + 2),
        None => (dirs.len(), dirs.len()),
    };
    let dir = parts[..own].iter().map(|part| part.len() + 1).sum::<usize>().saturating_sub(1);
    let mut module: Vec<&str> = parts[rest.min(parts.len())..].iter().map(|part| part.strip_suffix(".rs").unwrap_or(part)).collect();
    if matches!(module.as_slice(), [.., "mod"] | ["lib" | "main"]) {
        module.pop();
    }
    (&path[..dir.min(path.len())], module)
}

/// Whether the crate in this directory can be called `name`: `knujia_hub` in `crates/hub`.
fn is_crate(dir: &str, name: &str) -> bool {
    let dir = dir.rsplit('/').next().unwrap_or(dir).replace('-', "_");
    if dir.is_empty() { !matches!(name, "std" | "core" | "alloc") } else { name.strip_suffix(dir.as_str()).is_some_and(|front| front.is_empty() || front.ends_with('_')) }
}

/// Every place where a name stands as a whole word.
fn places<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let all = memchr::memmem::find_iter(text.as_bytes(), name).map(|at| (&text[..at], &text[at + name.len()..]));
    all.filter(|(before, after)| !before.ends_with(is_letter) && !after.starts_with(is_letter))
}

/// Where `:` or `=` comes after each word.
fn typed(text: &str) -> HashMap<Box<str>, Vec<usize>> {
    let (mut all, mut word): (HashMap<Box<str>, Vec<usize>>, _) = (HashMap::new(), None);
    for (at, c) in text.char_indices() {
        if is_letter(c) {
            word.get_or_insert(at);
        } else if let Some(start) = word.take() {
            let after = text[at..].trim_start();
            if after.starts_with([':', '=']) && !after.starts_with("::") && !after.starts_with("==") {
                all.entry(text[start..at].into()).or_default().push(at);
            }
        }
    }
    all
}

/// The end of a text, and its beginning, as far as anybody looks.
fn tail(text: &str, most: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(most))..]
}

fn head(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

/// The last word of a text, and what is before it.
fn last_word(text: &str) -> (&str, &str) {
    text.split_at(text.trim_end_matches(is_letter).len())
}

impl<'a> Reader<'a> {
    pub fn new(path: &'a str, text: &'a str, lines: &'a [Range<usize>], outline: &'a [Symbol], imports: &'a Imports, thing: &'a Thing<'a>, hands_on: HandsOn<'a>) -> Reader<'a> {
        let (knows, brings, local) = Default::default();
        Reader { path, text, lines, outline, imports, thing, hands_on, knows, brings, local }
    }

    /// The first of these lines on which it is meant.
    pub fn first(&self, lines: impl Iterator<Item = usize>) -> Result<Option<usize>> {
        let mut left = MOST_PLACES;
        for line in lines.take(MOST_USES) {
            if self.means(line, &mut left)? {
                return Ok(Some(line));
            }
        }
        Ok(None)
    }

    fn means(&self, line: usize, left: &mut usize) -> Result<bool> {
        let thing = self.thing;
        let Some(here) = self.lines.get(line.wrapping_sub(1)).cloned() else { return Ok(false) };
        if self.imports.at(line).is_some() {
            for import in self.imports.with(thing.last()).filter(|i| i.lines.contains(&line)).take(MOST_ALIKE) {
                if family(self.path) != "rs" {
                    if thing.owner().is_none() && self.names(import, thing.last())? {
                        return Ok(true);
                    }
                    continue;
                }
                // `use crew::Host` uses the module, too.
                let Some(at) = import.path.iter().position(|part| part == thing.last()) else { continue };
                if at + 1 < import.path.len() && thing.kind != Kind::Type {
                    continue;
                }
                if self.leads_to(&import.path[..=at].iter().map(String::as_str).collect::<Vec<_>>())? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        for (before, after) in places(&self.text[here.clone()], thing.last()).take(*left) {
            *left -= 1;
            let at = here.start + before.len();
            if self.means_at(here.start, at, tail(&self.text[..at], NEAR), head(after, SHORT).trim_end_matches(['\n', '\r']), line)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether it is meant at one place of a line, which begins at `start`.
    fn means_at(&self, start: usize, at: usize, before: &str, after: &str, line: usize) -> Result<bool> {
        let thing = self.thing;
        let is_called = after.starts_with(['(', '!']) || after.starts_with("::<");
        // `about::picture` is the module of that name.
        if thing.is_call() && after.starts_with("::") && !is_called {
            return Ok(false);
        }
        if let Some(path) = before.strip_suffix("::") {
            // No path leads to a field.
            if thing.kind == Kind::Value && thing.owner().is_some() && thing.last().starts_with(char::is_lowercase) {
                return Ok(false);
            }
            let start = path.trim_end_matches(|c| is_letter(c) || c == ':').len();
            let chain: Vec<&str> = path[start..].split("::").chain([thing.last()]).collect();
            return if chain[0].is_empty() { Ok(false) } else { self.chain(&chain, line) };
        }
        if let Some(of) = before.strip_suffix('.').filter(|of| !of.ends_with('.')) {
            // A long chain has each call on a line of its own.
            let of = of.trim_end();
            let (of, is_opened) = of.strip_suffix('?').map_or((of, false), |of| (of.trim_end(), true));
            let is_part = if of.ends_with(')') { self.is_part_of_new(of, is_opened)? } else { self.is_part(of, line)? };
            return Ok(is_called == thing.is_call() && is_part);
        }
        if let Some(owner) = thing.owner() {
            return Ok(thing.kind == Kind::Value && family(self.path) == "rs" && self.is_field_of(at, owner, line) && self.knows()?);
        }
        // `let place = place()` calls the function all the same.
        if thing.kind != Kind::Type && self.local(self.around(line)).is_some_and(|at| !is_called || at < start) {
            return Ok(false);
        }
        if self.path == thing.path {
            return Ok(true);
        }
        // Its own things come before those of others.
        if self.imports.own.get_or_init(|| self.outline.iter().map(|s| s.name.clone()).collect()).contains(thing.last()) {
            return Ok(false);
        }
        self.chain(&[thing.last()], line)
    }

    /// Whether `a::b::name`, or only `name`, is this thing.
    fn chain(&self, chain: &[&str], line: usize) -> Result<bool> {
        let thing = self.thing;
        if family(self.path) != "rs" {
            if self.brings.get().is_none() {
                _ = self.brings.set(self.has(thing.last())?);
            }
            return Ok(self.brings.get() == Some(&true));
        }
        if chain[0] == "Self" {
            return Ok(chain.len() == 2 && self.owner_at(line).is_some() && self.owner_at(line) == thing.owner() && self.knows()?);
        }
        if self.path == thing.path {
            let item: Vec<&str> = thing.name.split("::").collect();
            let there = chain.iter().position(|part| !matches!(*part, "self" | "super" | "crate")).unwrap_or(0);
            if item.ends_with(&chain[there..]) && (thing.owner().is_none() || chain.len() - there > 1) {
                return Ok(true);
            }
        }
        let join = |path: &[String], rest: &[&str]| -> Vec<String> { path.iter().cloned().chain(rest.iter().map(|part| part.to_string())).collect() };
        let mut ways: Vec<Vec<String>> = self.imports.named(chain[0]).map(|i| join(&i.path, &chain[1..])).collect();
        if ways.is_empty() {
            ways.extend(self.imports.named("*").map(|i| join(&i.path[..i.path.len() - 1], chain)));
            // Without an import one name alone is something of the file itself, or of a macro. Types are often
            // used without being named, so a file of the same crate may say so.
            if chain.len() > 1 {
                ways.push(join(&[], chain));
            }
        }
        for way in ways {
            if self.leads_to(&way.iter().map(String::as_str).collect::<Vec<_>>())? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a path, as it is written in this file, ends at this thing.
    fn leads_to(&self, path: &[&str]) -> Result<bool> {
        let thing = self.thing;
        let (dir, module) = home(thing.path);
        let item: Vec<&str> = thing.name.split("::").collect();
        for (is_same, path) in self.whole(path, dir) {
            if !is_same {
                continue;
            }
            if let Some(owner) = thing.owner() {
                // What belongs to a type can stand in any file of its crate.
                if path.ends_with(&[owner, thing.last()]) {
                    return Ok(true);
                }
                continue;
            }
            if path.len() == module.len() + item.len() && path.starts_with(&module) && path.ends_with(&item) {
                return Ok(true);
            }
            // `pub use near::find` in the module above, unless the name is that of the module itself.
            if let Some((last, above)) = path.split_last()
                && *last == thing.last()
                && above.len() < module.len()
                && module.starts_with(above)
                && module[above.len()] != *last
                && (self.hands_on)(dir, above)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// What a path can mean from the top of a crate, and whether that is the crate in `dir`.
    fn whole<'p>(&'p self, path: &[&'p str], dir: &str) -> Vec<(bool, Vec<&'p str>)> {
        let (own, module) = home(self.path);
        let ups = path.iter().take_while(|part| **part == "super").count();
        match path.first() {
            Some(&"crate") => vec![(own == dir, path[1..].to_vec())],
            Some(&"self") => vec![(own == dir, [&module, &path[1..]].concat())],
            Some(&"super") => vec![(own == dir && ups <= module.len(), [&module[..module.len().saturating_sub(ups)], &path[ups..]].concat())],
            // A module below this one, or another crate.
            Some(first) => vec![(own == dir, [&module, path].concat()), (own != dir && is_crate(dir, first), path[1..].to_vec())],
            None => vec![],
        }
    }

    /// Whether a type with the name of the one that the thing belongs to is that one.
    fn knows(&self) -> Result<bool> {
        if self.knows.get().is_none() {
            _ = self.knows.set(self.looks_up(self.thing.first())?);
        }
        Ok(self.knows.get() == Some(&true))
    }

    fn looks_up(&self, owner: &str) -> Result<bool> {
        let thing = self.thing;
        if self.path == thing.path {
            return Ok(true);
        }
        if family(self.path) != "rs" {
            return self.has(owner);
        }
        let dir = home(thing.path).0;
        let mut imports = self.imports.named(owner).peekable();
        if imports.peek().is_none() {
            return Ok(home(self.path).0 == dir || !dir.is_empty() && self.imports.all.iter().take(1000).any(|i| i.path.first().is_some_and(|first| is_crate(dir, first))));
        }
        Ok(imports.any(|i| self.whole(&i.path.iter().map(String::as_str).collect::<Vec<_>>(), dir).iter().any(|(is_same, _)| *is_same)))
    }

    /// Whether a file of JavaScript or Python has `name` from the file of this thing.
    fn has(&self, name: &str) -> Result<bool> {
        let mut named = self.imports.named(name).peekable();
        // `from queue import *`
        let all = self.imports.named("*").filter(|_| named.peek().is_none()).collect::<Vec<_>>();
        for import in named.chain(all) {
            if self.names(import, name)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether this import of JavaScript or Python brings what the file of this thing calls `name`.
    fn names(&self, import: &Import, name: &str) -> Result<bool> {
        let Some((original, way)) = import.path.split_last() else { return Ok(false) };
        match original.as_str() {
            "default" => Ok(import.name == name && self.is_from(import, way, &module(self.thing.path))),
            "*" if import.name != "*" => Ok(false),
            original if original != "*" && original != name => Ok(false),
            _ => self.is_of_thing(import, way),
        }
    }

    /// Whether this import of JavaScript or Python brings the module of this thing: `import * as jobs from './queue'`,
    /// `from tools import queue`.
    fn is_module(&self, import: &Import) -> Result<bool> {
        match import.path.split_last() {
            Some((original, way)) if matches!(original.as_str(), "*" | "default") => self.is_of_thing(import, way),
            _ => Ok(family(self.path) == "py" && self.is_of_thing(import, &import.path)?),
        }
    }

    /// Whether a module is that of this thing, or a directory above it that hands it on.
    fn is_of_thing(&self, import: &Import, way: &[String]) -> Result<bool> {
        let whole = module(self.thing.path);
        if self.is_from(import, way, &whole) {
            return Ok(true);
        }
        // What a directory hands on it has from below, so this comes to an end.
        let own = module(self.path);
        let least = if whole.starts_with(&own) && self.path.split('/').count() > own.len() { own.len() + 1 } else { 0 };
        for end in (least..whole.len()).rev().take(MOST_DEEP) {
            if self.is_from(import, way, &whole[..end]) && (self.hands_on)(&whole[..end].join("/"), &[])? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether what an import says is this module. Many a directory is called `utils`, so its whole path has to
    /// fit, and nobody means the `utils` of another program without saying so.
    fn is_from(&self, import: &Import, way: &[String], module: &[&str]) -> bool {
        let Some(front) = module.len().checked_sub(way.len()) else { return false };
        let (front, end) = module.split_at(front);
        let front = front.strip_suffix(&["src"]).unwrap_or(front);
        let is_above = || self.path.split('/').count() > front.len() && self.path.split('/').zip(front).all(|(a, b)| a == *b);
        // `import redis` in `app/cache.py` is the package, whatever else is in `app`.
        let is_package = || way.len() == 1 && !front.is_empty() && family(self.path) == "py";
        end.iter().eq(way) && match import.from {
            From::Top => end.len() == module.len(),
            From::Above => is_above() && !is_package(),
            From::Package => false,
        }
    }

    /// Whether `of.name` is this. Only a type tells, and many a variable has the name of its type.
    fn is_part(&self, of: &str, line: usize) -> Result<bool> {
        let thing = self.thing;
        let Some(owner) = thing.owner() else {
            // `near.find()` of a module.
            let of = &of[of.trim_end_matches(|c| is_letter(c) || c == '.').len()..];
            let first = if family(self.path) == "rs" { None } else { self.imports.named(of).next() };
            return first.map_or(Ok(false), |import| self.is_module(import));
        };
        let of = last_word(of).1;
        if matches!(of, "self" | "this" | "cls") {
            return Ok(self.owner_at(line) == Some(owner) && self.knows()?);
        }
        if of == owner {
            return self.knows();
        }
        let around = self.around(line);
        let is_owner = self.is_of_type(of, owner, around).or_else(|| self.is_of_type(of, owner, (0, self.text.len())));
        Ok(!of.is_empty() && is_owner.unwrap_or_else(|| is_called_like(of, owner)) && self.knows()?)
    }

    /// Whether `Queue::new(8).name`, `new Queue(8).name` or `Queue(8).name` is this. `is_opened` if a `?` comes
    /// before the dot.
    fn is_part_of_new(&self, of: &str, is_opened: bool) -> Result<bool> {
        let Some(owner) = self.thing.owner() else { return Ok(false) };
        let mut open = 0;
        let begin = of.char_indices().rev().find(|(_, c)| {
            open += match c { ')' => 1, '(' => -1, _ => 0 };
            open == 0
        });
        Ok(self.gives(owner, &of[..begin.map_or(0, |(at, _)| at)], is_opened) == Some(true) && self.knows()?)
    }

    /// Whether a call of this gives one: `Queue::new`, or `Queue` itself. `Queue::names` gives something else.
    /// `None` if nobody here knows.
    fn gives(&self, owner: &str, call: &str, is_opened: bool) -> Option<bool> {
        let (before, made) = last_word(call);
        if made == owner {
            return Some(!is_opened);
        }
        let is_rust = family(self.path) == "rs";
        let before = before.strip_suffix(if is_rust { "::" } else { "." }).unwrap_or_default();
        if last_word(before).1 != owner {
            return (is_rust && made.starts_with(char::is_uppercase) || last_word(before).1.starts_with(char::is_uppercase)).then_some(false);
        }
        // `Queue::Full(8)` is one, too.
        if is_rust && (matches!(made, "new" | "default") || made.starts_with(char::is_uppercase) && made.contains(char::is_lowercase)) {
            return Some(true);
        }
        self.thing.gifts.get(&format!("{owner}::{made}")).map(|is_inside| *is_inside == Some(is_opened))
    }

    /// Whether what stands here is a field in `Owner { … }`.
    fn is_field_of(&self, at: usize, owner: &str, line: usize) -> bool {
        let before = &self.text[self.text.floor_char_boundary(at.saturating_sub(NEAR))..at];
        let before = ["ref ", "mut "].iter().fold(before, |before, word| before.strip_suffix(word).unwrap_or(before)).trim_end();
        if !before.ends_with(['{', ',']) {
            return false;
        }
        let mut open = 0;
        for (at, c) in before.char_indices().rev() {
            match c {
                '}' | ')' | ']' => open += 1,
                '{' if open == 0 => {
                    let name = last_word(before[..at].trim_end()).1;
                    return name == owner || name == "Self" && self.owner_at(line) == Some(owner);
                }
                '(' | '[' if open == 0 => return false,
                '{' | '(' | '[' => open -= 1,
                _ => {}
            }
        }
        false
    }

    /// `people: &Faces` and `let people = Faces::read()` say what `people` is. `None` if nothing in this
    /// part of the file does.
    fn is_of_type(&self, name: &str, owner: &str, part: (usize, usize)) -> Option<bool> {
        let all = self.imports.typed.get_or_init(|| typed(self.text)).get(name)?;
        let mut other = None;
        for at in all[all.partition_point(|at| *at < part.0)..].iter().take_while(|at| **at < part.1).take(50) {
            let after = head(&self.text[*at..], SHORT).trim_start();
            if let Some(kind) = after.strip_prefix(':') {
                let says = kind.split([',', ';', '=', ')', '\n', '{', '|']).next().unwrap_or_default();
                if places(says, owner).next().is_some() {
                    return Some(true);
                }
                if says.contains(char::is_uppercase) {
                    other = Some(false);
                }
            } else {
                let value = after.trim_start_matches('=').trim_start().trim_start_matches("new ").trim_start_matches('&');
                let (made, call) = value.split_at(value.find(|c| !is_letter(c) && !matches!(c, ':' | '.')).unwrap_or(value.len()));
                match given(call).and_then(|is_opened| self.gives(owner, made, is_opened)) {
                    Some(true) => return Some(true),
                    Some(false) => other = Some(false),
                    None => {}
                }
            }
        }
        other
    }

    /// Where a function first has something of its own with this name.
    fn local(&self, around: (usize, usize)) -> Option<usize> {
        if let Some((_, at)) = self.local.get().filter(|(last, _)| *last == around) {
            return at;
        }
        let mut all = places(&self.text[around.0..around.1], self.thing.last()).take(200);
        let at = all.find(|(before, after)| is_own(tail(before, SHORT), head(after, SHORT))).map(|(before, _)| around.0 + before.len());
        self.local.set(Some((around, at)));
        at
    }

    /// The type whose function a line is in.
    fn owner_at(&self, line: usize) -> Option<&'a str> {
        let all = self.imports.functions.get_or_init(|| innermost(self.outline, self.lines.len(), |s| s.kind == Kind::Function));
        self.outline[(*all.get(line)?)?].name.rsplit("::").nth(1)
    }

    /// Where the function that a line is in begins and ends.
    fn around(&self, line: usize) -> (usize, usize) {
        let all = self.imports.symbols.get_or_init(|| innermost(self.outline, self.lines.len(), |_| true));
        let lines = all.get(line).copied().flatten().map_or(line..=line, |i| self.outline[i].lines.clone());
        let of = |line: usize| self.lines.get(line.wrapping_sub(1)).cloned().unwrap_or(0..0);
        (of(*lines.start()).start, of(*lines.end()).end.max(of(*lines.start()).start))
    }
}

/// What the functions of a file give that belong to a type.
pub fn gifts(path: &str, outline: &[Symbol]) -> Gifts {
    let is_inside = |mut kind: &str, owner: &str| {
        let mut is_inside = false;
        loop {
            kind = kind.trim_start_matches(['&', ' ', '"', '\'']);
            let (way, rest) = kind.split_at(kind.find(|c| !is_letter(c) && !matches!(c, ':' | '.')).unwrap_or(kind.len()));
            match last_word(way).1 {
                name if name == owner || name == "Self" => return Some(is_inside),
                "Box" | "Arc" | "Rc" => {}
                // `Option`, `Result`, or what a file calls its own `Result`. Only out of those a `?` takes it.
                _ if is_inside => return None,
                _ => is_inside = true,
            }
            kind = rest.strip_prefix('<')?;
        }
    };
    let all = outline.iter().filter(|s| s.kind == Kind::Function).filter_map(|s| {
        let owner = s.name.rsplit("::").nth(1)?;
        // Only Rust always says it.
        let kind = returned(&s.signature).or((family(path) == "rs").then_some(""))?;
        Some((s.name.clone(), is_inside(kind, owner)))
    });
    all.collect()
}

/// What a function gives back, and not what one gives back that it takes.
fn returned(signature: &str) -> Option<&str> {
    let (mut open, mut before) = (0, ' ');
    for (at, c) in signature.char_indices() {
        match c {
            ':' if before == ')' && open == 0 => return Some(&signature[at + 1..]),
            '>' if before == '-' && open == 0 => return Some(&signature[at + 1..]),
            '>' if before == '-' => {}
            '(' | '<' | '[' => open += 1,
            ')' | '>' | ']' => open -= 1,
            _ => {}
        }
        before = c;
    }
    None
}

/// What comes of a call, with its arguments at the beginning: whether it is taken out of an `Option` or a
/// `Result`, and `None` if something else is done with it.
fn given(call: &str) -> Option<bool> {
    let (mut rest, mut is_opened) = (past(call), false);
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('?') {
            (rest, is_opened) = (after, true);
        } else if let Some(after) = rest.strip_prefix(".await") {
            rest = after;
        } else if let Some(after) = [".unwrap(", ".expect("].iter().find(|open| rest.starts_with(**open)).map(|open| &rest[open.len() - 1..]) {
            (rest, is_opened) = (past(after), true);
        } else {
            return (!rest.starts_with('.')).then_some(is_opened);
        }
    }
}

/// What comes after the arguments that a text begins with. Of long ones nobody looks for the end.
fn past(text: &str) -> &str {
    let mut open = 0;
    let end = text.char_indices().find(|(_, c)| {
        open += match c { '(' => 1, ')' => -1, _ => 0 };
        open <= 0
    });
    if text.starts_with('(') { end.map_or("", |(at, _)| &text[at + 1..]) } else { text }
}

/// For each line the smallest symbol that it is in, the first one of those as small. Every line is written
/// once, however many there are around it.
fn innermost(outline: &[Symbol], lines: usize, of: impl Fn(&Symbol) -> bool) -> Vec<Option<usize>> {
    let mut all = vec![None; lines + 1];
    // For a line that is written, one further down that may not be.
    let mut next: Vec<usize> = (0..=lines + 1).collect();
    let mut free = |mut at: usize, is_written: bool| {
        next[at] += usize::from(is_written);
        while next[at] != at {
            next[at] = next[next[at]];
            at = next[at];
        }
        at
    };
    let mut smallest: Vec<usize> = (0..outline.len()).filter(|i| of(&outline[*i])).collect();
    smallest.sort_by_key(|i| outline[*i].lines.end().saturating_sub(*outline[*i].lines.start()));
    for i in smallest {
        let mut line = free((*outline[i].lines.start()).min(lines + 1), false);
        while line <= lines && line <= *outline[i].lines.end() {
            all[line] = Some(i);
            line = free(line, true);
        }
    }
    all
}

/// Whether all that changed is that more files may use it.
pub fn only_opens(before: &str, after: &str) -> bool {
    let split = |s: &'_ str| -> (usize, usize) {
        let rest = s.strip_prefix("pub").or_else(|| s.strip_prefix("export "));
        let inside = rest.filter(|rest| rest.starts_with('(')).and_then(|rest| rest.find(')').map(|end| &rest[end + 1..]));
        let bare = inside.or(rest).unwrap_or(s).trim_start();
        (s.len() - bare.len(), if inside.is_some() { 1 } else { 2 * usize::from(rest.is_some()) })
    };
    let (old, new) = (split(before), split(after));
    before[old.0..] == after[new.0..] && old.1 < new.1
}

/// `other_end` for `OtherEnd`.
fn is_called_like(name: &str, owner: &str) -> bool {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).eq(owner.chars().filter(|c| *c != '_').flat_map(char::to_lowercase))
}

/// Whether a function gets something of its own here: a parameter, a variable, or one of a closure, a loop
/// or a pattern.
fn is_own(before: &str, after: &str) -> bool {
    let after = after.trim_start_matches(' ');
    let line = before.rsplit('\n').next().unwrap_or_default();
    let (rest, front) = (after.split('\n').next().unwrap_or_default(), line.trim_end());
    if after.starts_with(':') && !after.starts_with("::") {
        return true;
    }
    let is_pattern = |text: &str| text.chars().all(|c| is_letter(c) || " ,()&<>:'[]{}.".contains(c));
    let of_closure = front.rsplit_once('|').is_some_and(|(_, inside)| is_pattern(inside)) && rest.split_once('|').is_some_and(|(inside, _)| is_pattern(inside)) && !front.ends_with(['.', ':']);
    let of_let = ["let ", "const ", "var ", "for "].iter().filter_map(|word| line.rsplit_once(word)).any(|(_, pattern)| is_pattern(pattern) && !pattern.contains(" in "));
    let is_set = after.starts_with('=') && !after.starts_with("==") && front.is_empty();
    of_closure || of_let || is_set
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines of a file, counted from 1, on which it means this.
    fn meant(path: &str, text: &str, thing: (&str, Kind, &str), others: &[(&str, &str)]) -> Vec<usize> {
        let gifts = Gifts::from([("Faces::of".into(), Some(true))]);
        meant_with(&knujia_code::outline(path, text.as_bytes()), &gifts, path, text, thing, others)
    }

    fn meant_with(outline: &[Symbol], gifts: &Gifts, path: &str, text: &str, thing: (&str, Kind, &str), others: &[(&str, &str)]) -> Vec<usize> {
        let thing = Thing { path: thing.0, kind: thing.1, name: thing.2, gifts };
        let mut at = 0;
        let lines: Vec<Range<usize>> = text.split_inclusive('\n').map(|line| (at, at += line.len()).0..at).collect();
        let imports = Imports::of(path, text);
        (1..=lines.len()).filter(|line| Reader::new(path, text, &lines, outline, &imports, &thing, &|dir, _| hands_on(&thing, others, dir)).first([*line].into_iter()).unwrap().is_some()).collect()
    }

    fn hands_on(thing: &Thing, others: &[(&str, &str)], dir: &str) -> Result<bool> {
        let mut those = others.iter().filter(|(path, _)| family(path) == "rs" || path.rsplit_once('/').is_some_and(|(of, _)| of == dir));
        Ok(those.any(|(path, text)| Imports::of(path, text).hand_on(path, thing, &|dir, _| Ok(family(path) != "rs" && hands_on(thing, others, dir)?)).unwrap()))
    }

    const KEYS: &str = "crates/core/src/keys.rs";
    const VIEW: &str = "crates/hub/src/view.rs";

    #[test]
    fn what_only_has_the_same_name_is_something_else() {
        // All of these were said, and nobody had used what had changed.
        for (path, text, thing) in [
            ("crates/hub/tests/it/back.rs", "use knujia_core::keys;\nfn a() {\n    let place = people.find(\"p\").unwrap();\n}\n", (KEYS, Kind::Function, "find")),
            ("crates/hub/src/team.rs", "use crate::taken;\nfn a() {\n    for (new, old) in all {\n        put(new, old);\n    }\n}\n", ("crates/hub/src/taken.rs", Kind::Function, "new")),
            ("crates/client/src/keys.rs", "use crate::local::{change, home};\nfn a() {\n    change(home());\n}\n", ("crates/site/src/change.rs", Kind::Function, "change")),
            ("crates/hub/src/hub.rs", "use crate::view;\nfn a(c: &Change) {\n    say(c.summary);\n}\n", ("crates/hub/src/landing.rs", Kind::Value, "Words::summary")),
            ("crates/client/src/desk.rs", "struct Answer {}\nfn a(answer: Answer) {\n    say(answer.body);\n}\n", ("crates/site/tests/it/doors.rs", Kind::Value, "Answer::body")),
            ("crates/site/src/pages.rs", "fn a(project: &Project) {\n    page(project, 1);\n}\n", ("crates/site/src/pages.rs", Kind::Function, "project")),
            ("crates/site/src/code.rs", "use knujia_hub::view::about::picture;\n", ("crates/site/src/about.rs", Kind::Function, "about")),
            ("crates/hub/src/view/made.rs", "use super::Faces;\nimpl Project {\n    fn a(&self) {\n        self.read(1);\n    }\n}\n", (VIEW, Kind::Function, "Faces::read")),
            ("crates/hub/src/near.rs", "use crate::hub::Hub;\nfn a() {\n    Hub::open(1);\n}\n", ("crates/hub/src/hub.rs", Kind::Value, "Hub::open")),
            ("crates/hub/tests/it/door.rs", "use super::server::Answer;\n", ("crates/site/tests/it/doors.rs", Kind::Type, "Answer")),
        ] {
            assert_eq!(meant(path, text, thing, &[]), [] as [usize; 0], "{text}");
        }
    }

    #[test]
    fn what_the_file_says_it_uses_is_meant() {
        for (path, text, thing, lines) in [
            ("crates/hub/src/a.rs", "use knujia_core::{ids::*, keys::{self, find as look}};\nfn a() {\n    look(1);\n    keys::find(2);\n    find(3);\n}\n", (KEYS, Kind::Function, "find"), vec![1, 4]),
            ("crates/core/src/a.rs", "use crate::keys::*;\nfn a() {\n    let find = find(1);\n    find.go();\n}\n", (KEYS, Kind::Function, "find"), vec![3]),
            ("crates/hub/src/a.rs", "use crate::view::Faces;\nfn a(all: &[Faces], people: &Faces) {\n    people.read();\n    all.read();\n    faces.read();\n    other.read();\n}\n", (VIEW, Kind::Function, "Faces::read"), vec![3, 4, 5]),
            ("crates/hub/src/landed.rs", "impl Faces {\n    fn a(&self) {\n        self.read();\n        Self::read(self);\n    }\n}\n", (VIEW, Kind::Function, "Faces::read"), vec![3, 4]),
            ("crates/hub/src/a.rs", "use crate::api::Asking;\nfn a() {\n    Asking { by, project, id: f(project) };\n    Other { project };\n}\n", ("crates/hub/src/api.rs", Kind::Value, "Asking::project"), vec![3]),
            ("crates/hub/src/a.rs", "use crate::crew::Host;\nuse crate::{\n    talk,\n    crew,\n};\n", ("crates/hub/src/lib.rs", Kind::Type, "crew"), vec![1, 4]),
            (KEYS, "fn find() {}\nfn a() {\n    find();\n    x.find();\n}\n", (KEYS, Kind::Function, "find"), vec![1, 3]),
            ("web/a.ts", "import { next, last } from './queue';\nnext(1);\nlast.next(2);\n", ("web/queue.ts", Kind::Function, "next"), vec![1, 2]),
            ("web/a.ts", "import { Queue } from './queue';\nconst jobs = new Queue();\njobs.next();\nlist.next();\n", ("web/queue.ts", Kind::Function, "Queue::next"), vec![3]),
            ("a.py", "from tools import queue\nqueue.next(1)\nnext(2)\n", ("tools/queue.py", Kind::Function, "next"), vec![2]),
            ("crates/hub/src/a.rs", "use crate::view::Faces;\nfn a(people: &Faces) {\n    people\n        .read();\n    Faces::of(b(1), 2)?.read();\n    Faces::new()\n        .read();\n}\n", (VIEW, Kind::Function, "Faces::read"), vec![4, 5, 7]),
            ("web/a.js", "const { next } = require('./queue');\nconst jobs = require('./queue');\nnext(1);\njobs.next(2);\n", ("web/queue.js", Kind::Function, "next"), vec![1, 3, 4]),
            ("web/a.ts", "import * as jobs from './queue';\njobs.next(1);\n", ("web/queue.ts", Kind::Function, "next"), vec![2]),
            ("web/a.ts", "import { Queue } from './jobs';\nnew Queue(1).next();\n", ("web/jobs/queue.ts", Kind::Function, "Queue::next"), vec![2]),
            ("web/a.ts", "import { next } from './jobs';\nnext(1);\n", ("web/jobs/queue.ts", Kind::Function, "next"), vec![1, 2]),
            ("a.py", "import tools.queue as q\nfrom tools import next\nq.next(1)\nnext(2)\n", ("tools/queue.py", Kind::Function, "next"), vec![2, 3, 4]),
            ("a.py", "from jobs.queue import Queue\nQueue(1).next()\n", ("jobs/queue.py", Kind::Function, "Queue::next"), vec![2]),
        ] {
            let heard: Vec<usize> = meant(path, text, thing, &[("web/jobs/index.ts", "export * from './queue';\n"), ("tools/__init__.py", "from .queue import next\n")]);
            // An import on more than one line counts as a whole, and a definition is no use.
            assert!(lines.iter().all(|line| heard.contains(line)) && heard.iter().all(|line| lines.contains(line) || text.lines().nth(line - 1).is_some_and(|l| !l.contains(['(', '.']))), "{heard:?}, not {lines:?}: {text}");
        }
    }

    #[test]
    fn what_a_module_hands_on_is_known_by_what_it_says() {
        let text = "use knujia_core::find;\nfn a() {\n    find(1);\n}\n";
        let find = (KEYS, Kind::Function, "find");
        assert_eq!(meant("crates/hub/src/a.rs", text, find, &[("crates/core/src/lib.rs", "pub use keys::{find, Key};\n")]), [1, 3]);
        assert_eq!(meant("crates/hub/src/a.rs", text, find, &[("crates/core/src/lib.rs", "pub use objects::find;\n")]), [] as [usize; 0]);
    }

    /// Without what `knujia_code` says of these texts.
    fn meant_by_imports(path: &str, text: &str, thing: (&str, Kind, &str), others: &[(&str, &str)]) -> Vec<usize> {
        meant_with(&[], &Gifts::new(), path, text, thing, others)
    }

    #[test]
    fn a_directory_with_the_same_name_is_another_one() {
        let (format, index) = (("apps/admin/src/utils/date.ts", Kind::Function, "format"), [("apps/admin/src/utils/index.ts", "export * from './date';\n")]);
        for (path, text, thing, others) in [
            ("apps/web/src/a.ts", "import { format } from '../utils';\nformat(1);\n", format, &index[..]),
            ("apps/web/src/a.ts", "import { format } from '@/utils';\nformat(1);\n", format, &index),
            ("apps/web/src/a.ts", "import { format } from './utils/date';\nformat(1);\n", format, &index),
            ("web/a.ts", "import { get } from 'lodash/utils';\nget(1);\n", ("web/utils/http.ts", Kind::Function, "get"), &[("web/utils/index.ts", "export * from './http';\n")]),
            ("a.js", "import { test } from 'node:test';\ntest(1);\n", ("test/helpers.js", Kind::Function, "test"), &[("test/index.js", "export * from './helpers';\n")]),
            ("blog/views.py", "from .models import Post\nPost(1).save()\n", ("shop/models/post.py", Kind::Function, "Post::save"), &[("shop/models/__init__.py", "from .post import Post\n")]),
            ("blog/views.py", "from .models import Post\nPost(1).save()\n", ("shop/models.py", Kind::Function, "Post::save"), &[]),
            ("app/cache.py", "from redis import Redis\nRedis(1).get(2)\n", ("app/redis.py", Kind::Function, "Redis::get"), &[]),
            // The same file, but something else of it.
            ("web/a.ts", "import { Job } from './next';\n", ("web/next.ts", Kind::Function, "next"), &[]),
            ("web/a.ts", "import { last as next } from './queue';\nnext(1);\n", ("web/queue.ts", Kind::Function, "next"), &[]),
            ("web/a.ts", "import * as queue from './queue';\nthis.queue.next(1);\n", ("web/queue.ts", Kind::Function, "next"), &[]),
            // The directory has it from another file.
            ("a.py", "from tools import next\nnext(1)\n", ("tools/queue.py", Kind::Function, "next"), &[("tools/__init__.py", "from .stack import next\n")]),
        ] {
            assert_eq!(meant_by_imports(path, text, thing, others), [] as [usize; 0], "{text}");
        }
    }

    #[test]
    fn an_import_is_followed_to_its_file() {
        let (format, next) = (("apps/web/src/utils/date.ts", Kind::Function, "format"), ("app/tools/queue.py", Kind::Function, "next"));
        let others = [
            ("apps/web/src/utils/index.ts", "export { format } from './date';\n"),
            ("apps/web/src/index.ts", "export * from './utils';\n"),
            ("app/tools/__init__.py", "from .queue import (  # all of them\n    last,\n    next,\n)\n"),
            ("app/__init__.py", "from app.tools import *\n"),
        ];
        for (path, text, thing, lines) in [
            ("apps/web/src/pages/a.ts", "import type { Day } from '../day';\nimport { format } from '../utils';\nformat(1);\n", format, vec![2, 3]),
            ("apps/web/src/pages/a.ts", "import { format } from '..';\nformat(1);\n", format, vec![1, 2]),
            ("apps/web/tests/a.ts", "import { format } from '@/utils/date';\nformat(1);\n", format, vec![1, 2]),
            ("apps/web/src/a.js", "const { format } = require('./utils/date.js');\nformat(1);\n", format, vec![1, 2]),
            ("apps/web/src/a.ts", "import * as dates from './utils';\ndates.format(1);\n", format, vec![2]),
            ("app/web/a.py", "from ..tools.queue import next\nnext(1)\n", next, vec![1, 2]),
            ("app/web/a.py", "from app.tools import last, \\\n    next\nnext(1)\n", next, vec![1, 2, 3]),
            ("tests/a.py", "from app import next as take, next\nnext(1)\n", next, vec![1, 2]),
            ("tests/a.py", "import app.tools.queue\napp.tools.queue.next(1)\n", next, vec![2]),
            ("tests/a.py", "from app.tools.queue import *\nnext(1)\n", next, vec![2]),
        ] {
            let heard = meant_by_imports(path, text, thing, &others);
            assert!(lines.iter().all(|line| heard.contains(line)), "{heard:?}, not {lines:?}: {text}");
        }
    }

    #[test]
    fn what_a_function_of_a_type_gives_is_not_always_that_type() {
        let function = |name: &str, signature: &str| Symbol { signature: signature.into(), ..symbol(format!("Faces::{name}"), Kind::Function, 1..=1) };
        let gifts = gifts(VIEW, &[
            function("names", "pub fn names(n: usize) -> Vec<String>"),
            function("len", "fn len(n: usize) -> usize"),
            function("put", "fn put(make: impl Fn(u8) -> Faces)"),
            function("of", "fn of<F: Fn() -> u8>(f: F) -> Result<Self>"),
            function("make", "fn make(n: usize) -> Io<Faces>"),
            function("empty", "fn empty() -> Arc<Faces>"),
        ]);
        let heard = |text: &str| {
            let text = format!("use crate::view::Faces;\n{text}\n");
            !meant_with(&[], &gifts, "crates/hub/src/a.rs", &text, (VIEW, Kind::Function, "Faces::read"), &[]).is_empty()
        };
        for text in ["Faces::new(1).read();", "Faces::default().read();", "Faces::of(1)?.read();", "Faces::make(1)?.read();", "Faces::empty().read();", "let all = Faces::of(1).unwrap(); all.read();", "let all = Faces::Some(1); all.read();"] {
            assert!(heard(text), "{text}");
        }
        for text in ["Faces::names(1).read();", "Faces::len(1).read();", "Faces::put(1).read();", "Faces::of(1).read();", "Faces::other(1).read();", "let faces = Faces::names(1); faces.read();", "let all = Faces::new(1).names(); all.read();"] {
            assert!(!heard(text), "{text}");
        }
    }

    #[test]
    fn a_wider_door_changes_nothing_for_those_inside() {
        assert!(only_opens("fn a()", "pub fn a()") && only_opens("fn a()", "pub(crate) fn a()") && only_opens("pub(crate) fn a()", "pub fn a()"));
        assert!(!only_opens("pub fn a()", "fn a()") && !only_opens("fn a()", "pub fn a(b: u8)") && !only_opens("pub fn a()", "pub fn a()"));
    }

    #[test]
    fn of_a_minified_file_only_the_beginning_is_looked_at() {
        let next = ("web/queue.ts", Kind::Function, "Queue::next");
        let line = |before: usize| format!("import {{ Queue }} from './queue';\n{}queue.next();\n", (0..before).map(|i| format!("a{i}.next();")).collect::<String>());
        assert_eq!(meant("web/a.js", &line(MOST_PLACES - 1), next, &[]), [2]);
        assert_eq!(meant("web/a.js", &line(1000), next, &[]), [] as [usize; 0]);
        // What comes after an import on its line is no part of it.
        let imports = Imports::of("web/a.js", "import{a}from'./a';b(c);import d from'./d'\nexport {e};f()");
        assert_eq!(imports.all.iter().map(|i| i.path.join(" ")).collect::<Vec<_>>(), ["web a a"]);
    }

    fn symbol(name: String, kind: Kind, lines: RangeInclusive<usize>) -> Symbol {
        Symbol { name, kind, lines, signature: String::new(), about: String::new(), public: true, usage: 0, inside: 0 }
    }

    #[test]
    fn the_innermost_symbol_of_each_line_is_the_one_that_at_finds() {
        for seed in 0..200u64 {
            let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut next = |below: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as usize % below };
            // Of a minified file several share a line, and one may end where the next one begins.
            let outline: Vec<Symbol> = (0..next(12)).map(|i| {
                let first = 1 + next(12);
                let kind = if next(2) == 0 { Kind::Function } else { Kind::Type };
                symbol(i.to_string(), kind, first..=first + next(8))
            }).collect();
            let lines = 1 + next(16);
            let all = innermost(&outline, lines, |_| true);
            let functions: Vec<Symbol> = outline.iter().filter(|s| s.kind == Kind::Function).cloned().collect();
            let inside = innermost(&outline, lines, |s| s.kind == Kind::Function);
            for line in 1..=lines {
                assert_eq!(all[line].map(|i| &outline[i]), knujia_code::at(&outline, line), "seed {seed}, line {line}");
                assert_eq!(inside[line].map(|i| &outline[i]), knujia_code::at(&functions, line), "seed {seed}, line {line}");
            }
        }
    }

    #[test]
    fn a_thousand_names_in_a_large_file_are_looked_up_soon() {
        let names: Vec<String> = (0..1000).map(|i| format!("name{i}")).collect();
        let many: Vec<String> = (0..20_000).map(|i| format!("more{i}")).collect();
        let uses: String = names.iter().map(|name| format!("function in_{name}() {{\n  {name}(1);\n  this.{name}(2);\n}}\n")).collect();
        let text = format!("import {{ {}, {} }} from './queue';\n{uses}", many.join(", "), names.join(", "));
        let mut at = 0;
        let lines: Vec<Range<usize>> = text.split_inclusive('\n').map(|line| (at, at += line.len()).0..at).collect();
        // Many more than it has lines, as if the last one was minified.
        let functions = names.iter().enumerate().map(|(i, name)| symbol(format!("in_{name}"), Kind::Function, 4 * i + 2..=4 * i + 5));
        let outline: Vec<Symbol> = functions.chain(many.iter().map(|name| symbol(format!("own_{name}"), Kind::Function, 4001..=4001))).collect();
        let imports = Imports::of("web/a.js", &text);
        // The time of this thread, as others may keep the computer busy.
        let now = || rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        let begun = now();
        for (i, name) in names.iter().enumerate() {
            for (owner, line) in [("", 1), ("", 4 * i + 3), ("Queue::", 4 * i + 4)] {
                let name = format!("{owner}{name}");
                let thing = Thing { path: "web/queue.ts", kind: Kind::Function, name: &name, gifts: &Gifts::new() };
                let found = Reader::new("web/a.js", &text, &lines, &outline, &imports, &thing, &|_, _| Ok(false)).first([line].into_iter()).unwrap();
                assert_eq!(found.is_some(), owner.is_empty(), "{name} on line {line}");
            }
        }
        let took = now() - begun;
        assert!(took.tv_sec < 1, "{took:?}");
    }

    #[test]
    fn no_text_is_too_strange_or_too_long() {
        let parts = ["use ", "a", "::", "{", "}", ",", "self", "super", "*", " as ", "\n", "é", "(", ")", ".", "|", "let ", "=", ";", "crate", "Faces", "read", ":", "pub(", "import ", "from ", "'", "./", "..", "require(", "# "];
        for seed in 0..20u64 {
            let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let text: String = (0..80).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; parts[x as usize % parts.len()] }).collect();
            for path in ["a.rs", "src/a.rs", "x/tests/it/a.rs", "a.py", "a.ts"] {
                for name in ["Faces::read", "read", "a"] {
                    meant_by_imports(path, &text, ("src/b.rs", Kind::Function, name), &[("src/lib.rs", &text)]);
                    meant_by_imports(path, &text, ("a/b.ts", Kind::Function, name), &[("a/index.ts", &text), ("index.ts", &text)]);
                    meant_by_imports(path, &text, ("a/b.py", Kind::Function, name), &[("a/__init__.py", &text)]);
                }
            }
        }
        for text in ["use a::{".repeat(10_000), format!("use {}", "a::".repeat(50_000)), "use a::{b,\n".repeat(20_000)] {
            Imports::of("src/a.rs", &text);
        }
        for (path, text) in [
            ("a.ts", format!("import {{ {} }} from '{}';", "a, ".repeat(20_000), "./a".repeat(20_000))),
            ("a.py", format!("from {} import {}", "a.".repeat(20_000), "a, ".repeat(20_000))),
            ("a.py", format!("import {}", "a.".repeat(50_000))),
            ("a.py", "from a import (b,\n".repeat(20_000)),
        ] {
            Imports::of(path, &text);
        }
        let text = format!("{}fn a() {{\n{}}}\n", "use crate::b::{self, read};\n".repeat(200), "    b::read(x, read);\n".repeat(200));
        assert_eq!(meant("src/a.rs", &text, ("src/b.rs", Kind::Function, "read"), &[]).len(), 400);
    }
}
