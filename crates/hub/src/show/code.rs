//! Code, and what one has to know about it: why it is that way, who uses it, who is changing it.

use knujia_core::paths::leading;
use super::story::{lines_of, story};
use super::*;

// --- What is meant ---

/// What a name means.
pub struct Spot {
    pub path: String,
    /// Something in this file, or nothing for all of it. It can also be a directory.
    pub part: Option<(File, Symbol)>,
    /// What else has this name.
    pub also: Vec<String>,
}

pub fn called(look: &Look, name: &str) -> Result<Option<Reply>> {
    Spot::called(look, name)?.map(|spot| spot.reply(look)).transpose()
}

impl Spot {
    pub fn reply(self, look: &Look) -> Result<Reply> {
        match self.part {
            Some((f, s)) => part(look, &f, &s.lines, Some(&s), self.also),
            None => place(look, &self.path, self.also),
        }
    }

    /// Whatever is called like this: a function or a type before a file, and a file before a mere field.
    pub fn called(look: &Look, name: &str) -> Result<Option<Spot>> {
        let is_main = |(f, s): &(File, Symbol)| matches!(s.kind, Kind::Function | Kind::Type) && !is_test(&f.path, &s.name);
        let (main, others): (Vec<_>, Vec<_>) = defined(look, name)?.into_iter().partition(is_main);
        let paths = named(look, name)?;
        let place_of = |(f, s): &(File, Symbol)| format!("{}:{}", leading(&f.path), s.name);
        let all = main.iter().map(place_of).chain(paths.iter().map(|path| leading(path))).chain(others.iter().map(place_of));
        // Whoever asks for a name that many things have, has to see that before anything else.
        let also = look.fit(all.skip(1), 5, "");
        let found = main.into_iter().next().or(others.into_iter().next().filter(|_| paths.is_empty()));
        Ok(match found {
            Some((f, s)) => Some(Spot { path: f.path.clone(), part: Some((f, s)), also }),
            None => paths.into_iter().next().map(|path| Spot { path, part: None, also }),
        })
    }
}

/// Everything with this name, the most likely first.
pub fn defined(look: &Look, name: &str) -> Result<Vec<(File, Symbol)>> {
    // However it is written: `Queue.next()`, `crate::queue::next`.
    let parts = name.split('(').next().unwrap_or_default().split([':', '.', '#']);
    let wanted: Vec<&str> = parts.filter(|part| !matches!(*part, "" | "crate" | "self" | "super" | "this")).collect();
    let Some(last) = wanted.last().filter(|last| words::last_name(last).is_some()) else { return Ok(vec![]) };
    let small: Vec<String> = wanted.iter().map(|part| part.to_lowercase()).collect();
    let (files, _) = look.files(look.files_with(&[words::defines(last)], 60)?)?;
    let versions = look.versions;
    let in_file = |f: File| {
        // `mod queue;` only says that there is a file.
        let is_mod = |s: &Symbol| s.signature.split_whitespace().rev().nth(1) == Some("mod");
        let symbols: Vec<Symbol> = f.read(versions).outline.iter().filter(|s| fits(&f.path, &s.name, &small) && !is_mod(s)).cloned().collect();
        symbols.into_iter().map(move |s| (f.clone(), s))
    };
    let has = |f: &File| is_text(&f.text) && f.str().to_lowercase().contains(&small[small.len() - 1]);
    let mut found: Vec<(File, Symbol)> = files.into_par_iter().filter(has).flat_map_iter(in_file).collect();
    // Somebody who writes `Tree` doesn't mean `tree()`, unless there is nothing else.
    if found.iter().any(|(_, s)| words::last_name(&s.name) == Some(last)) {
        found.retain(|(_, s)| words::last_name(&s.name) == Some(last));
    }
    // Of two that are the same in all of this, the newer one is meant more often. It is first already.
    found.sort_by_key(|(f, s)| (is_test(&f.path, &s.name), matches!(s.kind, Kind::Value | Kind::Section), s.name.matches("::").count()));
    Ok(found)
}

/// Whether something in a file can be called this: `next`, `Queue::next`, or `hub::queue::next`
/// after where it is. Between the parts there may be more.
pub fn fits(path: &str, name: &str, wanted: &[String]) -> bool {
    let whole = format!("{}/{}", path.rsplit_once('.').map_or(path, |(stem, _)| stem), name.replace("::", "/")).to_lowercase();
    let mut parts = whole.rsplit('/');
    parts.next() == wanted.last().map(String::as_str) && wanted.iter().rev().skip(1).all(|w| parts.any(|part| part == w))
}

/// Files and directories that a path can mean, the most likely first. The beginning can be left out,
/// or be that of a directory on some computer, and the ending can be left out, too.
pub fn named(look: &Look, name: &str) -> Result<Vec<String>> {
    let name = name.trim_matches('/');
    if name.is_empty() || look.node(name)?.is_some() {
        return Ok(if name.is_empty() { vec![] } else { vec![name.into()] });
    }
    let end = format!("/{}", name.to_lowercase());
    let fits = |path: &str| {
        let path = format!("/{}", path.to_lowercase());
        path.ends_with(&end) || end.ends_with(&path) || path.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with(&end))
    };
    let mut found = vec![];
    for path in look.files_with(&[words::path_part(name.rsplit('/').next().unwrap_or(name))], 200)? {
        let around = path.match_indices('/').map(|(at, _)| &path[..at]);
        for path in around.chain([&*path]).filter(|path| fits(path)) {
            if look.node(path)?.is_some() {
                found.push(path.to_string());
            }
        }
    }
    // The nearest to the root is meant more often.
    found.sort_by_cached_key(|path| (Reverse(path.len().min(name.len())), is_test(path, ""), path.matches('/').count(), path.clone()));
    found.dedup();
    Ok(found)
}

pub fn is_test(path: &str, name: &str) -> bool {
    let is = |part: &str| matches!(part, "test" | "tests" | "spec" | "specs" | "__tests__" | "bench" | "benches" | "fixtures" | "mocks" | "tests.rs");
    let file = path.rsplit('/').next().unwrap_or(path);
    path.split('/').any(is) || ["test_", "mock"].iter().any(|start| file.starts_with(start)) || ["_test.", ".test.", ".spec."].iter().any(|part| file.contains(part)) || name.split("::").next().is_some_and(is)
}

// --- Answers ---

/// `40-60`, `40-` for all from there on, or `40:7` from a compiler.
pub fn range(which: &str) -> Option<Lines> {
    let mut numbers = which.split(['-', ':']).map(|n| n.trim_start_matches('L').parse::<usize>().ok());
    let from = numbers.next()??.max(1);
    let to = if which.contains('-') { numbers.next()?.unwrap_or(usize::MAX) } else { from };
    Some(from..=to.max(from))
}

pub fn lines(look: &Look, path: &str, wanted: Lines) -> Result<Reply> {
    let Some(f) = look.file(path)?.filter(|f| is_text(&f.text)) else { return place(look, path, vec![]) };
    let count = f.text.split_inclusive(|c| *c == b'\n').count();
    if *wanted.start() > count {
        return Err(err!("not_found", "{path} has only {count} lines.").status(404));
    }
    part(look, &f, &(*wanted.start()..=count.min(*wanted.end())), None, vec![])
}

/// Some lines, which may be those of a function or a type that was asked for, and all that one has
/// to know before changing them.
fn part(look: &Look, f: &File, lines: &Lines, asked: Option<&Symbol>, also: Vec<String>) -> Result<Reply> {
    let file = f.read(look.versions);
    let symbols = &file.outline;
    let around = asked.or_else(|| knujia_code::at(symbols, *lines.start()).filter(|s| s.lines.contains(lines.end()) && s.kind != Kind::Section));
    let name = around.map_or(String::new(), |s| format!(" {}{}", if asked.is_some() { "" } else { "in " }, call(s)));
    let mut reply = reply! { "at": format!("{}:{}-{}{name}", f.path, lines.start(), lines.end()), "also": also };
    // Of a type it is these lines that one wants to know about, of a function all of it.
    let whole = around.filter(|s| asked.is_some() || s.kind == Kind::Function);
    why(look, f, whole, whole.map_or(lines, |s| &s.lines), &mut reply)?;
    if look.is_inside() {
        reply.put("changing_now", around.map(|s| changing(look, &f.path, &s.name)).transpose()?);
        reply.put("notes", look.fit(chat::about_paths(look.view, std::slice::from_ref(&f.path), &look.who.name)?, 3, ""));
    }
    if let Some(s) = asked {
        users::users(look, f, s, &mut reply)?;
        let is_inner = |m: &&Symbol| m.kind == Kind::Function && m.name.starts_with(&format!("{}::", s.name)) && !s.lines.contains(m.lines.start());
        reply.put("has", look.fit(symbols.iter().filter(is_inner).map(|m| one_line(&m.signature, 160)), 20, &look.how(&f.path)));
    }
    code(look, f, lines, &mut reply);
    Ok(reply)
}

/// The least that is shown of any code.
const ROOM_FOR_CODE: usize = 1800;

/// The code itself gets all the room that is left.
fn code(look: &Look, f: &File, lines: &Lines, reply: &mut Reply) {
    let room = ROOM_FOR_CODE.max(look.room.get());
    let mut text = String::new();
    let (from, to) = (*lines.start(), *lines.end());
    let mut next = from;
    for line in lines_of(&f.text, lines).split_inclusive('\n') {
        if text.len() + line.len() > room && next > from {
            break;
        }
        text += &line[..line.floor_char_boundary(room)];
        next += 1;
    }
    if next <= to {
        reply.put("cut", format!("{} more lines: {}", to + 1 - next, look.how(&format!("{}:{next}-{to}", f.path))));
    }
    look.saw(f, (from, next - 1));
    reply.put("code", quoted(&text));
}

/// The reasons, instead of blame.
fn why(look: &Look, f: &File, s: Option<&Symbol>, lines: &Lines, reply: &mut Reply) -> Result<()> {
    let story = story(look, f, s, lines)?;
    let mut list = vec![];
    for (i, step) in story.iter().take(3).enumerate() {
        let c = &step.change;
        let long = if i == 0 { 260 } else { 120 };
        let mut line = format!("{}. {}", change_line(look.view, c)?.trim_end_matches('.'), one_line(&c.why, long)).trim_end().to_string();
        if !c.ruled_out.is_empty() {
            line += &format!(" Ruled out: {}", one_line(&c.ruled_out, long));
        }
        if let Some(was) = &step.was {
            line += &format!(" (It was {was} before.)");
        }
        list.push(line);
    }
    if story.len() > 3 {
        list.push(format!("earlier: {}", some(story[3..].iter().map(|s| s.change.id), 8)));
    }
    reply.put("why", look.fit(list, 4, ""));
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
        let is_in = |other: &str| other.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with("::"));
        let print = near::footprint(look.view, &w)?;
        let changes = print.files.iter().filter(|f| f.path == path).flat_map(|f| &f.changes);
        let what: Vec<String> = changes.filter(|c| is_in(&c.name)).map(|c| one_line(&c.to_string(), 120)).collect();
        if !what.is_empty() {
            let task = w.task.map_or(String::new(), |t| format!(" for {t}"));
            out.push(format!("{}{task}, {} ago: {}", crate::called::by(look.view, &w.agent)?, ago(w.updated), some(what, 4)));
        }
    }
    Ok(look.fit(out, 5, ""))
}

/// What is known about a file or a directory, and what is in it, one line for each thing.
pub fn place(look: &Look, path: &str, also: Vec<String>) -> Result<Reply> {
    let (file, node) = (look.file(path)?, look.node(path)?);
    let text = file.as_ref().filter(|f| is_text(&f.text));
    let count = text.map_or(0, |f| f.text.split_inclusive(|c| *c == b'\n').count());
    let at = match &file {
        None => format!("{path}/"),
        Some(f) if text.is_none() => format!("{path}, {} bytes, no text", f.text.len()),
        Some(_) => format!("{path}, {count} lines"),
    };
    let paths = [path.to_string()];
    let mut changes = things::changes_in(look.view, path, look.since(), look.upto, 3)?;
    if look.since().0 > 0 && changes.len() < 3 {
        let first = look.view.get_change(look.since())?;
        if look.node_in(first.tree, path)?.is_some() {
            changes.push(first);
        }
    }
    let mut reply = reply! {
        "at": at,
        "also": also,
        "about": text.map(headline),
        "changes": look.fit(things::known_lines(look, &changes, 3)?, 3, ""),
    };
    if look.is_inside() {
        reply.put("near", near::around(look.view, &look.who.name, &paths)?);
        reply.put("notes", look.fit(chat::about_paths(look.view, &paths, &look.who.name)?, 4, ""));
    }
    match (node, text) {
        (Some(Node::Dir(dir)), _) => reply.put("has", contents_of(look, path, dir)?),
        (_, Some(f)) if f.text.len() < 1500 || f.read(look.versions).outline.is_empty() => code(look, f, &(1..=count.max(1)), &mut reply),
        (_, Some(f)) => contents(look, f, &mut reply),
        (None, _) => return Err(unknown(path)),
        _ => {}
    }
    Ok(reply)
}

/// The outline of a file. If not all of it fits, the details go first.
fn contents(look: &Look, f: &File, reply: &mut Reply) {
    let file = f.read(look.versions);
    let symbols = &file.outline;
    let line = |s: &Symbol| {
        let about = if s.about.is_empty() || s.kind == Kind::Section { String::new() } else { format!("  // {}", one_line(&s.about, 60)) };
        format!("{}{} {}{about}", "  ".repeat(s.name.matches("::").count().min(4)), s.lines.start(), one_line(&s.signature, 120))
    };
    let mut list: Vec<String> = symbols.iter().map(line).collect();
    if list.iter().map(|line| line.len() + 4).sum::<usize>() > look.room.get() {
        let main = symbols.iter().filter(|s| s.kind != Kind::Value && !is_test(&f.path, &s.name));
        list = main.map(|s| format!("{} {}", s.lines.start(), call(s))).collect();
        reply.put("left_out", format!("fields, tests and signatures. For anything in it: {}", look.how(&format!("{}:<name>", f.path))));
    }
    reply.put("outline", quoted(&look.fit(list, usize::MAX, "").join("\n")));
}

/// The first sentence of what a file says about itself. A comment with something right below it is
/// about that.
fn headline(f: &File) -> String {
    let start = String::from_utf8_lossy(&f.text[..f.text.len().min(2000)]).into_owned();
    let mut lines = start.lines().map(str::trim).skip_while(|l| l.is_empty() || l.starts_with("#!")).peekable();
    let is_about_all = lines.peek().is_some_and(|l| l.starts_with("//!") || l.starts_with("\"\"\""));
    let is_comment = |l: &&str| ["//", "/*", "*", "# ", "--", "\"\"\"", "<!--"].iter().any(|mark| l.starts_with(mark));
    let said: Vec<&str> = std::iter::from_fn(|| lines.next_if(is_comment)).map(|l| l.trim_matches(|c: char| c.is_whitespace() || "/!*#-\"<>".contains(c))).collect();
    if !is_about_all && lines.next().is_some_and(|l| !l.is_empty()) {
        return String::new();
    }
    let first = said.split(|l| l.is_empty()).find(|part| !part.is_empty()).unwrap_or_default().join(" ");
    one_line(first.split_inclusive(". ").next().unwrap_or_default(), 100)
}

/// Where a directory says what it is for.
const FRONT: [&str; 6] = ["src/lib.rs", "lib.rs", "src/main.rs", "index.ts", "__init__.py", "README.md"];

/// Something in a directory, and what it is for.
#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub about: String,
}

/// What is in a directory, and how much more there is.
pub fn directory(look: &Look, path: &str, dir: Hash, most: usize) -> Result<(Vec<Entry>, usize)> {
    let entries = look.view.tree(dir)?;
    let says = |path: &str| Ok::<_, Error>(if look.is_small(look.tree, path)? { look.file(path)?.map(|f| headline(&f)) } else { None }.unwrap_or_default());
    let mut list = vec![];
    for e in entries.entries().iter().take(most) {
        let inner = if path.is_empty() { e.name.to_string() } else { format!("{path}/{}", e.name) };
        let (is_dir, about) = match e.node {
            Node::File(_) => (false, says(&inner)?),
            Node::Dir(below) => {
                let said = FRONT.iter().map(|front| says(&format!("{inner}/{front}"))).collect::<Result<Vec<_>>>()?.into_iter().find(|said| !said.is_empty());
                let names = some(look.view.tree(below)?.entries().iter().map(|e| one_line(&e.name, 40)), 6);
                (true, said.unwrap_or(names))
            }
        };
        list.push(Entry { name: e.name.to_string(), is_dir, about });
    }
    let more = entries.entries().len() - list.len();
    Ok((list, more))
}

pub fn contents_of(look: &Look, path: &str, dir: Hash) -> Result<Vec<String>> {
    let (entries, more) = directory(look, path, dir, 80)?;
    let line = |e: &Entry| format!("{}{}{}{}", leading(&one_line(&e.name, 100)), if e.is_dir { "/" } else { "" }, if e.about.is_empty() { "" } else { ": " }, e.about);
    let list = entries.iter().map(line).chain((more > 0).then(|| format!("{more} more")));
    Ok(look.fit(list, usize::MAX, "look into one of the directories"))
}
