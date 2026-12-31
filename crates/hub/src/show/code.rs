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
        _ => match named(look, path)?.into_iter().next() {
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

/// Whether something in a file can be called this: `next`, `Queue::next`, or `hub::queue::next`
/// after where it is.
fn fits(path: &str, name: &str, wanted: &[String]) -> bool {
    let whole = format!("{}/{}", path.rsplit_once('.').map_or(path, |(stem, _)| stem), name.replace("::", "/")).to_lowercase();
    let mut parts = whole.rsplit('/');
    // The last part has to be the name itself. Between the others there may be more.
    let Some((last, around)) = wanted.split_last() else { return false };
    parts.next() == Some(last) && around.iter().rev().all(|w| parts.any(|part| part == w))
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
            // `mod queue;` only says that there is a file.
            let is_mod = |s: &Symbol| s.signature.split_whitespace().rev().nth(1) == Some("mod");
            let symbols: Vec<Symbol> = outline(versions, &f).iter().filter(|s| fits(&f.path, &s.name, &wanted) && !is_mod(s)).cloned().collect();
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

/// Whatever is called like this: a function or a type before a file, and a file before a mere field.
pub fn called(look: &Look, name: &str) -> Result<Option<Reply>> {
    let (symbols, mut files) = (defined(look, name)?, named(look, name)?);
    let mut also: Vec<String> = symbols.iter().map(Found::name).collect();
    match symbols.first() {
        Some(best) if files.is_empty() || matches!(best.s.kind, Kind::Function | Kind::Type) => {
            also.splice(..1, files.into_iter().take(1));
            symbol(look, &best.f, &best.s, also).map(Some)
        }
        _ if files.is_empty() => Ok(None),
        _ => {
            let mut found = place(look, &files.remove(0))?.unwrap_or_default();
            found.put("also", look.fit(files.into_iter().chain(also).collect(), 5, ""));
            Ok(Some(found))
        }
    }
}

/// Files and directories with this name, or this end of a path. The ending can be left out.
pub fn named(look: &Look, name: &str) -> Result<Vec<String>> {
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Ok(vec![]);
    }
    let end = format!("/{}", name.to_lowercase());
    let fits = |path: &String| {
        let path = format!("/{}", path.to_lowercase());
        path.ends_with(&end) || path.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with(&end))
    };
    let key = words::file_name(name);
    let mut paths: Vec<String> = look.files_with(std::slice::from_ref(&key), 200)?.into_iter().chain(look.files_with(&[format!("{key}_*")], 200)?).filter(fits).collect();
    for path in look.files_with(&[words::dir_name(name)], 100)? {
        let at = format!("/{}", path.to_lowercase()).find(&format!("{end}/"));
        paths.extend(at.and_then(|at| path.get(..at + end.len() - 1)).map(String::from));
    }
    // The nearest to the root is meant more often.
    paths.sort_by_key(|p| (is_test(p, ""), p.matches('/').count(), p.len(), p.clone()));
    paths.dedup();
    let mut there = vec![];
    for path in paths {
        if look.is_there(&path)? {
            there.push(path);
        }
    }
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
        let more = if story.cut { ", and more before that" } else { "" };
        list.push(format!("earlier: {}{more}", if rest.is_empty() { "not looked at".into() } else { some(rest, 8) }));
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
    let main = || symbols.iter().filter(|s| s.kind != Kind::Value && !is_test(path, &s.name));
    let forms: [Vec<String>; 3] = [symbols.iter().map(line).collect(), main().map(line).collect(), main().map(|s| format!("{} {}", s.lines.start(), call(s))).collect()];
    let size = |list: &[String]| list.iter().map(|line| line.len() + 4).sum::<usize>();
    let fitting = forms.iter().position(|list| size(list) <= look.room.get()).unwrap_or(2);
    if fitting > 0 {
        reply.put("left_out", format!("fields and tests. For anything in it: show {path}:<name>"));
    }
    let list = look.fit(forms.into_iter().nth(fitting).unwrap_or_default(), usize::MAX, "");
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
    let last: Vec<Change> = look.view.all(
        "WHERE id IN (SELECT c.change FROM paths p CROSS JOIN change_paths c ON c.path = p.id WHERE p.path > ?1 AND p.path < ?2) AND id <= ?3 ORDER BY id DESC LIMIT 3",
        (format!("{path}/"), format!("{path}0"), look.upto),
    )?;
    Ok(reply! {
        "at": format!("{path}/"),
        "changes": look.fit(last.iter().map(super::things::change_line).collect(), 3, ""),
        "near": near::around(look.view, &look.who.name, &[path.to_string()])?,
        "notes": look.fit(talk::about(look.view, &[path.to_string()])?, 4, ""),
        "has": look.fit(list, 80, "show one of the directories"),
    })
}
