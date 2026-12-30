//! Code, and what one has to know about it: why it is that way, who uses it, who is changing it.

use super::edits::call;
use super::story::{lines_of, story};
use super::{File, Look, node, one_line, outline, quoted, readable, users, words};
use crate::rows::*;
use crate::{near, talk};
use knujia_code::{Kind, Symbol};
use knujia_core::diff::is_text;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Node, Source, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::ago;
use knujia_core::{Result, err, reply};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

// --- What is meant ---

/// A path, or a place in a file: `src/a.rs`, `src/a.rs:40-60`, `src/a.rs:land`.
pub fn place(look: &Look, what: &str) -> Result<Option<Reply>> {
    match look.node(what)? {
        Some(Node::File(_)) => return file(look, what).map(Some),
        Some(Node::Dir(_)) => return directory(look, what).map(Some),
        None => {}
    }
    let Some((path, rest)) = what.split_once(':') else { return Ok(None) };
    let path = match look.node(path)? {
        Some(Node::File(_)) => path.to_string(),
        _ => match file_named(look, path)?.into_iter().next() {
            Some(path) => path,
            None => return Ok(None),
        },
    };
    let Some(f) = look.file(&path)? else { return Ok(None) };
    let rest = rest.trim_matches(':');
    let mut numbers = rest.split(['-', ':']).map(|n| n.trim_start_matches('L').parse::<usize>());
    if let Some(Ok(from)) = numbers.next() {
        let to = numbers.next().and_then(|n| n.ok()).filter(|to| rest.contains('-') && *to >= from).unwrap_or(from);
        return lines(look, &f, from.max(1), to.max(1)).map(Some);
    }
    let symbols = look.outline(&f);
    let mut fitting: Vec<&Symbol> = symbols.iter().filter(|s| fits(&path, &s.name, &segments(rest))).collect();
    fitting.sort_by_key(|s| s.name.len());
    match fitting.first() {
        Some(s) => symbol(look, &f, s, vec![]).map(Some),
        None => Err(err!("not_found", "There is no \"{}\" in {path}.", short(rest, 80)).status(404).next(format!("It has {}.", some(symbols.iter().map(call), 12)))),
    }
}

/// The parts of a name, however it is written: `Queue.next()`, `crate::queue::next`.
fn segments(name: &str) -> Vec<String> {
    let name = name.split('(').next().unwrap_or_default();
    let parts = name.split([':', '.', '#']).filter(|p| !p.is_empty() && !matches!(*p, "crate" | "self" | "super" | "this"));
    parts.map(str::to_lowercase).collect()
}

/// Whether something in a file can be called this: `next`, `Queue::next`, or `queue::next` after
/// its file.
fn fits(path: &str, name: &str, wanted: &[String]) -> bool {
    let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem).to_lowercase();
    let name = name.to_lowercase();
    let whole: Vec<&str> = stem.split('/').filter(|p| !matches!(*p, "src" | "lib" | "mod" | "index" | "main")).chain(name.split("::")).collect();
    let own = name.split("::").count();
    // The last part has to be the name itself, not the file.
    !wanted.is_empty() && own > 0 && whole.len() >= wanted.len() && whole[whole.len() - wanted.len()..].iter().zip(wanted).all(|(a, b)| *a == b)
}

struct Found {
    f: File,
    s: Symbol,
}

impl Found {
    fn name(&self) -> String {
        format!("{}:{}", self.f.path, self.s.name)
    }
}

/// Everything with this name, the most likely first.
fn defined(look: &Look, name: &str) -> Result<Vec<Found>> {
    let wanted = segments(name);
    let Some(last) = wanted.last().filter(|_| !name.trim().contains(char::is_whitespace)).filter(|w| words::last_name(w).is_some()) else { return Ok(vec![]) };
    let (files, _) = look.files(look.files_with(&[words::defines(last)], 60)?)?;
    let has = |f: &File| is_text(&f.text) && readable(&f.text).to_lowercase().contains(last.as_str());
    let versions = look.versions;
    let mut found: Vec<Found> = files
        .into_par_iter()
        .filter(|f| has(f))
        .flat_map_iter(|f| {
            let symbols: Vec<Symbol> = outline(versions, &f).iter().filter(|s| fits(&f.path, &s.name, &wanted)).cloned().collect();
            symbols.into_iter().map(move |s| Found { f: File { path: f.path.clone(), file: f.file, text: f.text.clone() }, s })
        })
        .collect();
    let mine: BTreeSet<String> = look.view.column::<String>("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path JOIN agents a ON a.workspace = e.workspace WHERE a.name = ?1", (&look.who.name,))?.into_iter().collect();
    // Of two with one name, the one that somebody has worked on lately is meant more often.
    let mut last_change = BTreeMap::new();
    for d in &found {
        let id: Option<i64> = look.view.value("SELECT max(c.change) FROM change_paths c JOIN paths p ON p.id = c.path WHERE p.path = ?1", (&d.f.path,))?;
        last_change.insert(d.f.path.clone(), -id.unwrap_or_default());
    }
    let exact = name.split('(').next().unwrap_or_default().rsplit([':', '.', '#']).next().unwrap_or_default().to_string();
    // Somebody who writes `Tree` doesn't mean `tree()`, unless there is nothing else.
    if found.iter().any(|d| words::last_name(&d.s.name) == Some(&exact)) {
        found.retain(|d| words::last_name(&d.s.name) == Some(&exact));
    }
    found.sort_by_cached_key(|d| {
        let kind = match d.s.kind { Kind::Function | Kind::Type => 0, Kind::Value => 1, Kind::Section => 2 };
        (is_test(&d.f.path, &d.s.name), !mine.contains(&d.f.path), kind, d.s.name.matches("::").count(), last_change.get(&d.f.path).copied(), d.f.path.clone(), *d.s.lines.start())
    });
    Ok(found)
}

/// Where something has this name.
pub fn places(look: &Look, name: &str) -> Result<Vec<String>> {
    Ok(look.fit(defined(look, name)?.iter().map(Found::name).collect(), 3, ""))
}

pub fn symbol_named(look: &Look, name: &str) -> Result<Option<Reply>> {
    let found = defined(look, name)?;
    let Some(best) = found.first() else { return Ok(None) };
    symbol(look, &best.f, &best.s, found[1..].iter().map(Found::name).collect()).map(Some)
}

/// Files with this name, or this end of a path.
pub fn file_named(look: &Look, name: &str) -> Result<Vec<String>> {
    if name.is_empty() || name.contains(char::is_whitespace) || !name.contains(['.', '/', '_']) && !name.starts_with(char::is_uppercase) {
        return Ok(vec![]);
    }
    let end = format!("/{}", name.to_lowercase());
    let mut paths = look.files_with(&[words::file_name(name)], 200)?;
    paths.retain(|p| format!("/{}", p.to_lowercase()).ends_with(&end));
    let mut there = vec![];
    for path in paths {
        if look.node(&path)?.is_some() {
            there.push(path);
        }
    }
    there.sort_by_key(|p| (is_test(p, ""), p.len()));
    Ok(there)
}

pub fn is_test(path: &str, name: &str) -> bool {
    let is = |part: &str| matches!(part, "test" | "tests" | "spec" | "specs" | "__tests__" | "bench" | "benches" | "fixtures" | "mocks");
    let file = path.rsplit('/').next().unwrap_or(path);
    path.split('/').any(is) || file.starts_with("test_") || file.contains("_test.") || file.contains(".test.") || file.contains(".spec.") || file == "tests.rs" || file.starts_with("mock") || name.split("::").next().is_some_and(is)
}

// --- Answers ---

/// A function or a type, and all that one has to know before changing it.
fn symbol(look: &Look, f: &File, s: &Symbol, also: Vec<String>) -> Result<Reply> {
    let (from, to) = (*s.lines.start(), *s.lines.end());
    let text = lines_of(&f.text, from, to);
    let mut reply = reply! { "at": format!("{}:{from}-{to} {}", f.path, call(s)) };
    // Whoever asks for a name that many things have, has to see that before anything else.
    reply.put("also", look.fit(also, 5, ""));
    why(look, f, Some(s), &text, &mut reply)?;
    reply.put("changing_now", changing(look, &f.path, &s.name)?);
    reply.put("notes", look.fit(talk::about(look.view, std::slice::from_ref(&f.path))?, 3, ""));
    if s.kind != Kind::Section {
        users::users(look, f, s, &mut reply)?;
    }
    if s.kind == Kind::Type {
        let symbols = look.outline(f);
        let inner = symbols.iter().filter(|m| m.kind == Kind::Function && m.name.starts_with(&format!("{}::", s.name)) && !s.lines.contains(m.lines.start()));
        reply.put("has", look.fit(inner.map(|m| one_line(&m.signature, 160)).collect(), 20, &format!("show {}", f.path)));
    }
    code(look, f, from, to, &mut reply);
    Ok(reply)
}

fn lines(look: &Look, f: &File, from: usize, to: usize) -> Result<Reply> {
    if !is_text(&f.text) {
        return file(look, &f.path);
    }
    let count = f.text.split_inclusive(|c| *c == b'\n').count();
    if from > count {
        return Err(err!("not_found", "{} has only {count} lines.", f.path).status(404));
    }
    let to = to.min(count);
    let symbols = look.outline(f);
    let around = knujia_code::at(&symbols, from).filter(|s| s.lines.contains(&to)).filter(|s| s.kind != Kind::Section);
    let mut reply = reply! { "at": format!("{}:{from}-{to}{}", f.path, around.map_or(String::new(), |s| format!(" in {}", call(s)))) };
    match around {
        // Of a type it is these lines that one wants to know about, of a function all of it.
        Some(s) if s.kind == Kind::Function => why(look, f, Some(s), &lines_of(&f.text, *s.lines.start(), *s.lines.end()), &mut reply)?,
        _ => why(look, f, None, &lines_of(&f.text, from, to), &mut reply)?,
    }
    reply.put("changing_now", around.map(|s| changing(look, &f.path, &s.name)).transpose()?);
    code(look, f, from, to, &mut reply);
    Ok(reply)
}

/// The code itself gets all the room that is left.
fn code(look: &Look, f: &File, from: usize, to: usize, reply: &mut Reply) {
    let room = ROOM_FOR_CODE.max(look.room.get());
    let (mut size, mut last) = (0, from - 1);
    let mut text = String::new();
    for line in lines_of(&f.text, from, to).split_inclusive('\n') {
        size += line.len();
        if size > room && last >= from {
            break;
        }
        last += 1;
        text += &line[..line.floor_char_boundary(room)];
    }
    if last < to {
        reply.put("cut", format!("{} more lines: show {}:{}-{to}", to - last, f.path, last + 1));
    }
    look.saw(f, Some((from, last)));
    look.room.set(look.room.get().saturating_sub(size));
    reply.put("code", quoted(&text));
}

/// The least that is shown of any code.
const ROOM_FOR_CODE: usize = 1800;

/// The reasons, instead of blame.
fn why(look: &Look, f: &File, s: Option<&Symbol>, text: &str, reply: &mut Reply) -> Result<()> {
    let story = story(look, f, s, text)?;
    let mut list = vec![];
    for (i, step) in story.steps.iter().take(3).enumerate() {
        let c = &step.change;
        let long = if i == 0 { 500 } else { 200 };
        let mut line = format!("{} by {}, {} ago: {}. {}", c.id, c.agent, ago(c.at), one_line(&c.summary, 160).trim_end_matches('.'), one_line(&c.why, long)).trim_end().to_string();
        if !c.ruled_out.is_empty() {
            line += &format!(" Ruled out: {}", one_line(&c.ruled_out, long));
        }
        if let Some(was) = &step.was {
            line += &format!(" (It was {was} before.)");
        }
        list.push(line);
    }
    let rest: Vec<ChangeId> = story.steps.iter().skip(3).map(|s| s.change.id).collect();
    if !rest.is_empty() || story.cut {
        list.push(format!("earlier: {}", if story.cut { format!("{} and before", some(rest, 8)) } else { some(rest, 8) }));
    }
    reply.put("why", look.fit(list, 4, ""));
    // The words of the person are what all of it is for.
    let mut wishes = BTreeSet::new();
    for task in story.steps.iter().take(3).filter_map(|s| s.change.task) {
        let task = look.view.task(task)?;
        if let Some(goal) = task.goal() {
            wishes.insert(format!("{goal} {}", one_line(&look.view.task(goal)?.wish, 200)));
        }
    }
    reply.put("wished_for", look.fit(wishes.into_iter().collect(), 2, ""));
    Ok(())
}

/// What others are doing to a function or a type right now.
fn changing(look: &Look, path: &str, name: &str) -> Result<Vec<String>> {
    let theirs: Vec<Workspace> = look.view.all(
        "JOIN edits e ON e.workspace = workspaces.id JOIN paths p ON p.id = e.path WHERE p.path = ?1 AND workspaces.agent <> ?2 ORDER BY workspaces.updated DESC LIMIT 20",
        (path, &look.who.name),
    )?;
    let mut out = vec![];
    for w in theirs {
        let version = |tree| Ok::<_, knujia_core::Error>(find(look.view, tree, path)?.map(|f| f.hash));
        let own = look.view.changes_between(path, version(w.base_tree)?, version(w.tree)?)?.into_iter().filter(|c| c.name == name || c.name.strip_prefix(name).is_some_and(|rest| rest.starts_with("::")));
        let what: Vec<String> = own.map(|c| one_line(&c.to_string(), 200)).collect();
        if !what.is_empty() {
            let task = w.task.map_or(String::new(), |t| format!(" for {t}"));
            out.push(format!("{}{task}, {} ago: {}", w.agent, ago(w.updated), some(what, 6)));
        }
    }
    Ok(look.fit(out, 5, ""))
}

/// What is in a file, one line for each thing, and what is known about it.
fn file(look: &Look, path: &str) -> Result<Reply> {
    let Some(f) = look.file(path)? else { return Err(super::unknown(path)) };
    if !is_text(&f.text) {
        return Ok(reply! { "at": path, "size": format!("{} bytes, no text", f.text.len()), "changes": changes(look, path)? });
    }
    let count = f.text.split_inclusive(|c| *c == b'\n').count();
    let mut reply = reply! { "at": format!("{path}, {count} lines"), "about": headline(&f) };
    reply.put("changes", look.fit(changes(look, path)?, 3, ""));
    reply.put("near", near::around(look.view, &look.who.name, &[path.to_string()])?);
    reply.put("notes", look.fit(talk::about(look.view, &[path.to_string()])?, 4, ""));
    let symbols = look.outline(&f);
    // A short file is shorter than anything that could be said about it.
    if symbols.is_empty() || f.text.len() < 1500 {
        code(look, &f, 1, count.max(1), &mut reply);
        return Ok(reply);
    }
    let line = |s: &Symbol| {
        let inner = s.name.matches("::").count();
        let about = if s.about.is_empty() || s.kind == Kind::Section { String::new() } else { format!("  // {}", one_line(&s.about, 100)) };
        format!("{}{} {}{about}", "  ".repeat(inner.min(4)), s.lines.start(), one_line(&s.signature, 160))
    };
    // If not everything fits, the details go first.
    let whole: Vec<String> = symbols.iter().map(line).collect();
    let fits = |list: &[String]| list.iter().map(|l| l.len() + 1).sum::<usize>() <= look.room.get();
    let main = || symbols.iter().filter(|s| s.kind != Kind::Value && !is_test(path, &s.name));
    let list = [whole, main().map(line).collect(), main().map(|s| format!("{} {}", s.lines.start(), call(s))).collect()].into_iter().find(|list| fits(list));
    let mut list = list.unwrap_or_else(|| main().map(|s| format!("{} {}", s.lines.start(), call(s))).collect());
    let mut left = look.room.get();
    let shown = list.iter().take_while(|l| { let fits = l.len() < left; left = left.saturating_sub(l.len() + 1); fits }).count();
    list.truncate(shown);
    if shown < symbols.len() {
        reply.put("left_out", format!("{} smaller things. For one of them: show {path}:<name>", symbols.len() - shown));
    }
    reply.put("outline", quoted(&list.join("\n")));
    Ok(reply)
}

/// The first sentence of what a file says about itself. A comment with something right below it is
/// about that.
fn headline(f: &File) -> String {
    let start = String::from_utf8_lossy(&f.text[..f.text.len().min(2000)]).into_owned();
    let is_comment = |line: &str| ["//", "/*", "*", "#", "--", ";", "\"\"\"", "<!--"].iter().any(|m| line.starts_with(m)) && !["#[", "#include", "#define", "#if"].iter().any(|m| line.starts_with(m));
    let mut lines = start.lines().map(str::trim).skip_while(|l| l.is_empty() || l.starts_with("#!")).peekable();
    let is_about_all = lines.peek().is_some_and(|l| l.starts_with("//!") || l.starts_with("\"\"\""));
    let mut first = vec![];
    while let Some(line) = lines.next_if(|l| is_comment(l)) {
        first.push(line.trim_matches(['/', '!', '*', '#', '-', ';', '"', '<', '>', ' ', '\t']));
    }
    if !is_about_all && lines.next().is_some_and(|l| !l.is_empty()) {
        return String::new();
    }
    let first = first.into_iter().skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let end = first.find(". ").map_or(first.len(), |at| at + 1);
    one_line(&first[..end], 160)
}

/// Where a directory says what it is for.
const FRONT: &[&str] = &["src/lib.rs", "lib.rs", "src/main.rs", "mod.rs", "src/index.ts", "index.ts", "index.js", "__init__.py", "README.md"];

/// The last changes to a file, in one line each.
fn changes(look: &Look, path: &str) -> Result<Vec<String>> {
    let last = look.view.changes_of(path, ChangeId(0), 20)?;
    Ok(last.iter().filter(|c| c.id <= look.upto).map(super::things::change_line).collect())
}

/// What is in a directory, and what each part is for.
fn directory(look: &Look, path: &str) -> Result<Reply> {
    let Some(Node::Dir(dir)) = node(look.view, look.tree, path)? else { return Err(super::unknown(path)) };
    let entries = look.view.tree(dir)?;
    let inner = |name: &str| format!("{path}/{name}");
    let mut list = vec![];
    for e in entries.entries() {
        list.push(match e.node {
            Node::Dir(below) => {
                let mut about = String::new();
                for front in FRONT.iter().filter(|_| entries.entries().len() <= 60) {
                    if about.is_empty() && let Some(f) = look.file(&format!("{}/{front}", inner(&e.name)))? {
                        about = headline(&f);
                    }
                }
                let inside = || Ok::<_, knujia_core::Error>(some(look.view.tree(below)?.entries().iter().map(|e| one_line(&e.name, 40)), 6));
                format!("{}/ {}", one_line(&e.name, 100), if about.is_empty() { inside()? } else { about })
            }
            Node::File(_) if entries.entries().len() > 60 => one_line(&e.name, 100),
            Node::File(_) => {
                let about = look.file(&inner(&e.name))?.map(|f| headline(&f)).unwrap_or_default();
                if about.is_empty() { one_line(&e.name, 100) } else { format!("{}: {about}", one_line(&e.name, 100)) }
            }
        });
    }
    let below = format!("{path}/%");
    let last: Vec<Change> = look.view.all(
        "WHERE id IN (SELECT c.change FROM paths p CROSS JOIN change_paths c ON c.path = p.id WHERE p.path > ?1 AND p.path < ?2) AND id <= ?3 ORDER BY id DESC LIMIT 3",
        (below.trim_end_matches('%'), format!("{path}0"), look.upto),
    )?;
    Ok(reply! {
        "at": format!("{path}/"),
        "changes": look.fit(last.iter().map(super::things::change_line).collect(), 3, ""),
        "near": near::around(look.view, &look.who.name, &[path.to_string()])?,
        "notes": look.fit(talk::about(look.view, &[path.to_string()])?, 4, ""),
        "has": look.fit(list, 80, "show one of the directories"),
    })
}
