//! Who is working where, and who is in whose way. Two agents who change the same function, or whose
//! edits don't merge, both hear of it once, before either of them lands. That one calls what the
//! other is changing isn't said until it is on trunk: in the trials nobody ever did anything about it.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::edits::{Edit, between};
use crate::meant::{Gifts, Imports, Reader, Thing, can_tell, gifts, only_opens};
use crate::show::users::{Used, family, is_import};
use crate::taken::{self, Edited};
use crate::versions::last;
use crate::{called, talk, work};
use knujia_code::{Change as What, File, Kind, SymbolChange};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Options, has_markers, merge_file};
use knujia_core::objects::{Draft, FileRef, Source, find, portion};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result};
use std::cell::{LazyCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::sync::Arc;

/// What some work changes, and what it has begun to call.
pub struct Footprint {
    /// Sorted by path.
    pub files: Vec<Touched>,
    /// Where those that moved stand in `files`, by the path they had before.
    moved: HashMap<String, usize>,
}

pub struct Touched {
    pub path: String,
    /// Where it was before this work moved it.
    pub was: Option<String>,
    pub before: Option<FileRef>,
    pub after: Option<FileRef>,
    pub readable: bool,
    pub changes: Vec<SymbolChange>,
}

/// Work with more files than this moves things around. Function by function it says nothing.
const MANY: usize = 300;

/// Whether it says something function by function. The marks of a collision would be functions, too.
fn is_code(view: &View, e: &Edit) -> Result<bool> {
    for file in [e.before, e.after].into_iter().flatten() {
        if !knujia_code::will_read(&e.path, view.size(file.hash)?) {
            return Ok(false);
        }
    }
    Ok(!has_markers(&view.content(e.after.map(|f| f.hash))?))
}

pub fn footprint(view: &View, w: &Workspace) -> Result<Arc<Footprint>> {
    view.versions.footprints.get("", &[Some(w.base_tree), Some(w.tree)], || {
        let edits = between(view, w.base_tree, w.tree, |_| true)?;
        let few = edits.len() <= MANY;
        let mut readable = vec![false; edits.len()];
        if few {
            let mut wanted = vec![];
            for (i, e) in edits.iter().enumerate() {
                if is_code(view, e)? {
                    readable[i] = true;
                    wanted.extend(e.before.map(|f| (e.path.as_str(), f.hash)));
                    wanted.extend(e.after.map(|f| (e.path.as_str(), f.hash)));
                }
            }
            view.warm_files(wanted)?;
        }
        let files = edits.into_iter().zip(readable).map(|(Edit { path, from: was, before, after }, readable)| {
            let changes = if readable { view.readable_changes(&path, before.map(|f| f.hash), after.map(|f| f.hash))? } else { vec![] };
            Ok(Touched { path, was, before, after, readable, changes })
        });
        Ok(Footprint::new(files.collect::<Result<_>>()?))
    })
}

/// Short edit summaries for `show`: parses only the first `max` files per uncached workspace, in one parallel batch.
pub fn glance_edits(view: &View, workspaces: &[&Workspace], max: usize) -> Result<Vec<String>> {
    let key = max.to_string();
    let mut out = vec![String::new(); workspaces.len()];
    let mut todo = vec![];
    for (i, w) in workspaces.iter().enumerate() {
        let trees = [Some(w.base_tree), Some(w.tree)];
        if let Some(cached) = view.versions.glances.peek(&key, &trees) {
            out[i] = (*cached).clone();
            continue;
        }
        if let Some(fp) = view.versions.footprints.peek("", &trees) {
            out[i] = fp.in_words(max);
            continue;
        }
        let edits = between(view, w.base_tree, w.tree, |_| true)?;
        let (few, more) = (edits.len() <= MANY, edits.len().saturating_sub(max));
        let shown: Vec<(bool, Edit)> = edits.into_iter().take(max).map(|e| Ok((few && is_code(view, &e)?, e))).collect::<Result<_>>()?;
        todo.push((i, trees, shown, more));
    }
    view.warm_files(todo.iter().flat_map(|(_, _, shown, _)| shown).filter(|(ok, _)| *ok).flat_map(|(_, e)| e.before.into_iter().chain(e.after).map(|f| (e.path.as_str(), f.hash))))?;
    for (i, trees, shown, more) in todo {
        let list: Vec<String> = shown.into_iter().map(|(ok, e)| Ok(file_in_words(&e.path, &if ok { view.readable_changes(&e.path, e.before.map(|f| f.hash), e.after.map(|f| f.hash))? } else { vec![] }))).collect::<Result<_>>()?;
        let text = if more > 0 { format!("{}; and {more} more files", list.join("; ")) } else { list.join("; ") };
        view.versions.glances.insert(&key, &trees, text.clone());
        out[i] = text;
    }
    Ok(out)
}

fn file_in_words(path: &str, changes: &[SymbolChange]) -> String {
    if changes.is_empty() { path.to_string() } else { format!("{} in {path}", some(changes.iter().map(|c| called(&c.name, c.kind)), 4)) }
}

impl Touched {
    /// The edits of others that are in it. Whoever has taken something along may have taken it out again: then it
    /// could simply be added once more. What is from `but`, the other one of the two, stays in: if either goes on with it, the
    /// one who lands second has both versions in that place.
    fn along(&self, view: &View, others: &HashMap<String, Vec<(String, Edited)>>, but: &str) -> Result<Vec<Edited>> {
        let mut along: Vec<Edited> = others.get(&self.path).into_iter().flatten().filter(|(by, _)| by != but).map(|(_, edited)| *edited).collect();
        for i in (0..along.len()).rev() {
            if let ([Some(before), Some(after)], Some(now)) = (along[i], self.after)
                && let merged = merge_file(view, &self.path, Some(before), now, after, &OPTIONS)?
                && match &merged {
                    FileMerge::Same(file) => *file != now,
                    FileMerge::Text(_, merged) => merged.regions.is_empty() && Hash::of(&merged.text) != now.hash,
                    FileMerge::Binary => false,
                }
            {
                along.remove(i);
            }
        }
        Ok(along)
    }

    /// What its agent has changed itself, and not only taken along of others.
    fn own(&self, view: &View, others: &[Edited]) -> Result<Vec<&SymbolChange>> {
        let mut own: Vec<&SymbolChange> = self.changes.iter().collect();
        for [_, theirs] in others {
            let since = view.readable_changes(&self.path, theirs.map(|f| f.hash), self.after.map(|f| f.hash))?;
            own.retain(|c| since.iter().any(|s| s.name == c.name));
        }
        Ok(own)
    }

    /// The file as it was before its agent has done anything themselves: with the edits of others in it.
    fn begun(&self, draft: &mut Draft, others: &[Edited]) -> Result<Option<FileRef>> {
        let mut begun = self.before;
        for [before, after] in others {
            begun = match (begun, *after) {
                (now, after) if now == *before => after,
                (Some(now), Some(after)) => match merge_file(draft, &self.path, *before, now, after, &OPTIONS)? {
                    FileMerge::Same(file) => Some(file),
                    FileMerge::Text(kind, merged) if merged.regions.is_empty() => Some(FileRef { kind, hash: draft.put_blob(merged.text) }),
                    _ => begun,
                },
                _ => begun,
            };
        }
        Ok(begun)
    }

    /// `store(), set() in src/work.rs`
    fn in_words(&self) -> String {
        file_in_words(&self.path, &self.changes)
    }
}

impl Footprint {
    fn new(files: Vec<Touched>) -> Footprint {
        let moved = files.iter().enumerate().filter_map(|(i, f)| Some((f.was.clone()?, i))).collect();
        Footprint { files, moved }
    }

    fn file(&self, path: &str) -> Option<&Touched> {
        let at = self.files.binary_search_by(|f| f.path.as_str().cmp(path)).ok();
        at.or_else(|| self.moved.get(path).copied()).map(|at| &self.files[at])
    }

    pub fn has(&self, path: &str) -> bool {
        self.file(path).is_some()
    }

    pub fn edits(&self, path: &str, name: &str) -> bool {
        self.file(path).is_some_and(|f| f.changes.iter().any(|c| c.name == name && !matches!(c.change, What::Added { .. })))
    }

    /// `store(), set() in src/work.rs; src/a.txt`
    pub fn in_words(&self, max: usize) -> String {
        self.in_words_of(max, |_| true)
    }

    /// The same, of some of its files.
    pub fn in_words_of(&self, max: usize, is_meant: impl Fn(&str) -> bool) -> String {
        let files: Vec<&Touched> = self.files.iter().filter(|f| is_meant(&f.path)).collect();
        let more = files.len().saturating_sub(max);
        let list = files.into_iter().take(max).map(Touched::in_words).collect::<Vec<_>>().join("; ");
        if more > 0 { format!("{list}; and {more} more files") } else { list }
    }
}

/// What some work has begun to call. A landing can change thousands of names, so each file is read
/// once and not for each of them.
pub struct Calls<'a> {
    view: &'a View<'a>,
    pub work: &'a Footprint,
    files: Vec<(&'a Touched, Hash, Arc<File>)>,
    /// Which of them use a name. Both sides can have thousands.
    users: HashMap<String, Vec<usize>>,
    /// Of those files that were looked into, by their place in `files`.
    texts: RefCell<HashMap<usize, Rc<Text>>>,
    /// Everything as this work has it.
    tree: Hash,
    /// What the modules bring in that hand on what others define.
    hands_on: RefCell<HashMap<String, Option<Rc<Imports>>>>,
    /// What the functions of a file give.
    gifts: RefCell<HashMap<String, Rc<Gifts>>>,
}

struct Text {
    text: String,
    lines: Vec<Range<usize>>,
    /// The lines that this work has written.
    new: Vec<RangeInclusive<usize>>,
    /// What it says anywhere: words, and the parts of longer ones.
    words: HashSet<Vec<u8>>,
    /// What it has of its own.
    own: HashSet<String>,
    imports: Imports,
}

impl<'a> Calls<'a> {
    pub fn of(view: &'a View<'a>, tree: Hash, work: &'a Footprint) -> Result<Calls<'a>> {
        let readable: Vec<_> = work.files.iter().filter(|f| f.readable).filter_map(|f| Some((f, f.after?.hash))).collect();
        // They all stay in memory, and nobody writes more than a portion by hand.
        let readable = portion(&readable, |(_, hash)| view.size(*hash))?;
        let files: Vec<(&Touched, Hash, Arc<File>)> = readable.iter().map(|&(f, hash)| Ok((f, hash, view.file(&f.path, Some(hash))?))).collect::<Result<_>>()?;
        let mut users: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, (_, _, file)) in files.iter().enumerate() {
            file.uses.keys().for_each(|name| users.entry(name.clone()).or_default().push(i));
        }
        Ok(Calls { view, work, files, users, texts: RefCell::default(), tree, hands_on: RefCell::default(), gifts: RefCell::default() })
    }

    fn text(&self, i: usize) -> Result<Rc<Text>> {
        if let Some(text) = self.texts.borrow().get(&i) {
            return Ok(text.clone());
        }
        let (f, hash, file) = &self.files[i];
        let blob = self.view.blob(*hash)?;
        let text = String::from_utf8_lossy(&blob).into_owned();
        let mut lines = vec![];
        for line in text.split_inclusive('\n') {
            let at = lines.last().map_or(0, |last: &Range<usize>| last.end);
            lines.push(at..at + line.len());
        }
        let text = Rc::new(Text {
            imports: Imports::of(&f.path, &text),
            text,
            lines,
            new: self.view.new_lines(f.before.map(|b| b.hash), *hash)?,
            words: mentioned(&blob).map(<[u8]>::to_vec).collect(),
            own: file.outline.iter().map(|s| last(&s.name).to_string()).collect(),
        });
        self.texts.borrow_mut().insert(i, text.clone());
        Ok(text)
    }

    /// Where it has begun to call something that is defined in `path`. A false alarm costs more than
    /// a missing one, so a file that has something of its own with that name doesn't count. What is
    /// private can only be meant next to its file and below.
    pub fn find(&self, path: &str, c: &SymbolChange) -> Result<Option<String>> {
        let gifts = if self.users.contains_key(last(&c.name)) { self.gifts(path)? } else { Rc::default() };
        let thing = Thing { path, kind: c.kind, name: &c.name, gifts: &gifts };
        let used = Used { path, kind: c.kind, whole: &c.name, name: last(&c.name), is_only: false };
        let home = &path[..path.rfind('/').map_or(0, |at| at + 1)];
        for &i in self.users.get(used.name).into_iter().flatten() {
            let (f, _, file) = &self.files[i];
            let Some(uses) = file.uses.get(used.name).filter(|_| c.public || f.path.starts_with(home)) else { continue };
            let is_elsewhere = f.path != path;
            if is_elsewhere && family(&f.path) != family(path) {
                continue;
            }
            let t = self.text(i)?;
            let is_new = |at: &&usize| t.new.get(t.new.partition_point(|new| new.end() < *at)).is_some_and(|new| new.contains(*at));
            if can_tell(path) {
                let hands_on = |dir: &str, module: &[&str]| self.hands_on(dir, module, &thing);
                if let Some(at) = Reader::new(&f.path, &t.text, &t.lines, &file.outline, &t.imports, &thing, &hands_on).first(uses.iter().filter(is_new).copied())? {
                    return Ok(Some(format!("{}:{at}", f.path)));
                }
                continue;
            }
            let is_variable = LazyCell::new(|| used.is_variable_in(&t.text));
            if is_elsewhere && (!owner(path, &c.name).is_some_and(|owner| t.words.contains(owner.as_bytes())) || t.own.contains(used.name) || *is_variable) {
                continue;
            }
            let is_meant = |at: &&usize| {
                let line = t.lines.get(**at - 1).map(|line| t.text[line.clone()].trim_end_matches(['\n', '\r']));
                line.is_some_and(|line| is_import(line) || used.is_on(line, &f.path, || *is_variable))
            };
            if let Some(at) = uses.iter().filter(is_new).take(20).find(is_meant) {
                return Ok(Some(format!("{}:{at}", f.path)));
            }
        }
        Ok(None)
    }

    fn gifts(&self, path: &str) -> Result<Rc<Gifts>> {
        if let Some(gifts) = self.gifts.borrow().get(path) {
            return Ok(gifts.clone());
        }
        let file = find(self.view, self.tree, path)?.map(|f| self.view.file(path, Some(f.hash))).transpose()?;
        let all = Rc::new(file.map(|file| gifts(path, &file.outline)).unwrap_or_default());
        self.gifts.borrow_mut().insert(path.into(), all.clone());
        Ok(all)
    }

    /// Whether this module, in the crate in `dir`, says that it has something from another one.
    fn hands_on(&self, dir: &str, module: &[&str], thing: &Thing) -> Result<bool> {
        let dir = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let paths: Vec<String> = match family(thing.path) {
            "py" => vec![format!("{dir}__init__.py")],
            "js" => ["ts", "tsx", "js", "jsx", "mjs", "cjs"].iter().map(|end| format!("{dir}index.{end}")).collect(),
            _ => {
                let names = if module.is_empty() { vec!["lib".into(), "main".into()] } else { vec![module.join("/"), module.join("/") + "/mod"] };
                names.iter().flat_map(|name| [format!("{dir}src/{name}.rs"), format!("{dir}{name}.rs")]).collect()
            }
        };
        for path in paths {
            if !self.hands_on.borrow().contains_key(&path) {
                let file = find(self.view, self.tree, &path)?;
                let imports = file.map(|f| self.view.blob(f.hash)).transpose()?.map(|text| Rc::new(Imports::of(&path, &String::from_utf8_lossy(&text))));
                self.hands_on.borrow_mut().insert(path.clone(), imports);
            }
            let imports = self.hands_on.borrow().get(&path).cloned().flatten();
            // What a module of Rust hands on it names itself.
            let further = |dir: &str, module: &[&str]| Ok(family(thing.path) != "rs" && self.hands_on(dir, module, thing)?);
            if let Some(imports) = imports && imports.hand_on(&path, thing, &further)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub fn called(name: &str, kind: Kind) -> String {
    if kind == Kind::Function { format!("{name}()") } else { name.into() }
}

/// Whether the file `user`, which uses some name, can mean the one that is defined in `path`. There
/// are many functions called `new`, so it also has to mention the type, or the file: `near` for
/// `hub/src/near.rs`, `code` for `code/src/lib.rs`.
pub fn refers(user: &str, text: &[u8], path: &str, name: &str) -> bool {
    family(user) == family(path) && owner(path, name).is_some_and(|owner| mentioned(text).any(|word| word == owner.as_bytes()))
}

fn owner<'a>(path: &'a str, name: &'a str) -> Option<&'a str> {
    const SAY_NOTHING: [&str; 7] = ["src", "lib", "mod", "index", "main", "init", "__init__"];
    name.rsplit("::").nth(1).or_else(|| path.rsplit('/').map(|part| part.split('.').next().unwrap_or_default()).find(|part| !part.is_empty() && !SAY_NOTHING.contains(part)))
}

/// The words of a text, and the parts of those with a line in them.
fn mentioned(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let is_line = |c: &u8| *c == b'_' || *c == b'-';
    let words = text.split(move |c| !(c.is_ascii_alphanumeric() || is_line(c) || !c.is_ascii())).filter(|word| !word.is_empty());
    words.flat_map(move |word| std::iter::once(word).chain(word.split(is_line).filter(|part| part.len() < word.len())))
}

/// What stands on these lines: functions, and types only where nothing smaller is meant.
pub fn names_at(view: &View, path: &str, version: Hash, (first, end): (usize, usize)) -> Result<BTreeSet<String>> {
    // The hub may never have seen the version that was read.
    if !view.has(version, false)? {
        return Ok(BTreeSet::new());
    }
    let file = view.file(path, Some(version))?;
    let outline = &file.outline;
    let here = outline.iter().filter(|s| *s.lines.start() <= end && *s.lines.end() >= first);
    // Inside a type is not the type: whoever reads one method hasn't read them all.
    let around = |s: &&knujia_code::Symbol| *s.lines.start() < first && matches!(s.kind, Kind::Type | Kind::Section) && outline.iter().any(|i| i.name.len() > s.name.len() && i.name.starts_with(&format!("{}::", s.name)));
    Ok(here.filter(|s| !around(s)).map(|s| s.name.clone()).collect())
}

/// The work of everybody else who is here, or only of those who edit something in these files and
/// directories. Everything in a directory lies between two paths, because "0" comes after "/".
pub fn others(view: &View, who: &str, paths: Option<&[String]>) -> Result<Vec<Workspace>> {
    let paths = paths.map(serde_json::to_string).transpose()?;
    let mut all: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND review IS NULL AND agent <> ?1 AND (?2 IS NULL OR id IN (
           SELECT e.workspace FROM json_each(?2) named
           CROSS JOIN paths p ON p.path = named.value OR p.path > named.value || '/' AND p.path < named.value || '0'
           CROSS JOIN edits e ON e.path = p.id))
         ORDER BY id",
        (who, paths),
    )?;
    all.retain(|w| view.project.is_here(&w.agent));
    Ok(all)
}

// --- Who is in whose way ---

/// One place that two agents change, which both have to know.
struct Meeting {
    path: String,
    /// `store(), set() in src/work.rs`
    place: String,
    merges: bool,
    /// The other one has it from here, and needn't hear of it.
    is_known: bool,
}

impl Meeting {
    /// What is said only once. That they are at the same place is, however many places there are.
    fn key(&self) -> String {
        if self.merges { String::new() } else { format!("lines {}", self.path) }
    }

    fn in_words(&self, other: &str) -> String {
        if self.merges { format!("{other} is changing {} too", self.place) } else { format!("Your edits and those of {other} don't merge: {}", self.place) }
    }
}

/// Whoever is settling a conflict has both versions in their files, which says nothing about what
/// they will do.
fn is_readable(w: &Workspace) -> bool {
    w.has_edits() && !w.conflicts.iter().any(|c| c.marked)
}

fn meetings(view: &View, w: &Workspace) -> Result<Vec<(Workspace, Vec<Meeting>)>> {
    if w.review.is_some() || !is_readable(w) {
        return Ok(vec![]);
    }
    let w_handed = is_handed_in(view, w)?;
    let (mine, not_mine) = (footprint(view, w)?, taken::of_others(view, w)?);
    let near: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND review IS NULL AND agent <> ?1
           AND id IN (SELECT e.workspace FROM edits mine CROSS JOIN edits e ON e.path = mine.path AND e.workspace <> ?2 WHERE mine.workspace = ?2)
         ORDER BY id",
        (&w.agent, w.id),
    )?;
    let mut found = vec![];
    for other in near.into_iter().filter(|w| view.project.is_here(&w.agent) && is_readable(w)) {
        let o_handed = is_handed_in(view, &other)?;
        if w_handed && o_handed {
            continue;
        }
        let (mut w_told, mut o_told) = (HashSet::new(), HashSet::new());
        for (ws, what) in view.rows::<(WorkspaceId, String)>(
            "SELECT workspace, what FROM told WHERE (workspace = ?1 AND other = ?2) OR (workspace = ?2 AND other = ?1)",
            (w.id, other.id),
        )? {
            if ws == w.id { w_told.insert(what); } else { o_told.insert(what); }
        }
        let needs_note = (!w_handed && !other.is_loose() && !other.note.is_empty() && !w_told.contains("note"))
            || (!o_handed && !w.is_loose() && !w.note.is_empty() && !o_told.contains("note"));
        let (theirs, not_theirs) = (footprint(view, &other)?, taken::of_others(view, &other)?);
        let (taken, given) = (taken::had(view, &other, &w.agent)?, taken::had(view, w, &other.agent)?);
        let mut places = vec![];
        for f in &mine.files {
            let Some(g) = theirs.file(&f.path).or_else(|| theirs.file(f.was.as_deref()?)).filter(|g| !taken.contains(&taken::has(&g.path, g.after))) else { continue };
            let is_known = given.contains(&taken::has(&f.path, f.after));
            let line_key = format!("lines {}", f.path);
            let wants_clash = (!w_handed && !w_told.contains(&line_key)) || (!o_handed && !is_known && !o_told.contains(&line_key));
            let wants_same = (!w_handed && !w_told.contains("")) || (!o_handed && !is_known && !o_told.contains(""));
            if !wants_clash && !wants_same && (!needs_note || !places.is_empty()) {
                continue;
            }
            let (f_has, g_has) = (f.along(view, &not_mine, &other.agent)?, g.along(view, &not_theirs, &w.agent)?);
            if f_has.iter().any(|[_, after]| *after == f.after) || g_has.iter().any(|[_, after]| *after == g.after) {
                continue;
            }
            let meeting = if f.after.is_some() != g.after.is_some() {
                Some((format!("one of you deletes {}", f.path), false))
            } else if let Some(place) = collision(view, (w, f, &f_has), (&other, g, &g_has))? {
                Some((place, false))
            } else if wants_same || (needs_note && places.is_empty()) {
                let (own, their_own) = (f.own(view, &f_has)?, g.own(view, &g_has)?);
                let both = own.iter().filter(|c| c.kind == Kind::Function && their_own.iter().any(|d| (&d.name, d.kind) == (&c.name, c.kind)));
                let both = some(both.map(|c| called(&c.name, c.kind)), 4);
                (!both.is_empty()).then(|| (format!("{both} in {}", f.path), true))
            } else {
                None
            };
            if let Some((place, merges)) = meeting {
                places.push(Meeting { path: f.path.clone(), place, merges, is_known });
            }
        }
        if !places.is_empty() {
            found.push((other, places));
        }
    }
    Ok(found)
}

/// What this work has begun to call, and trunk has changed since its base. Such work merges without
/// a conflict and is broken all the same, which nobody sees where no check does.
pub fn outdated_calls(view: &View, w: &Workspace, trunk: Hash) -> Result<Vec<String>> {
    if w.base_tree == trunk {
        return Ok(vec![]);
    }
    let landed = footprint(view, &Workspace { id: WorkspaceId(0), tree: trunk, ..w.clone() })?;
    let mine = footprint(view, w)?;
    let calls = Calls::of(view, w.tree, &mine)?;
    let mut new: HashMap<&str, &str> = HashMap::new();
    for (path, c) in landed.files.iter().flat_map(|f| f.changes.iter().map(|c| (&f.path, c))) {
        if matches!(c.change, What::Added { .. }) {
            new.entry(&c.name).or_insert(path);
        }
    }
    let (mut found, mut more, mut from) = (vec![], 0, BTreeSet::new());
    for g in &landed.files {
        for c in g.changes.iter().filter(|c| matches!(c.kind, Kind::Function | Kind::Type) && matches!(c.change, What::Signature { .. } | What::Removed)) {
            if matches!(&c.change, What::Signature { before, after } if only_opens(before, after)) {
                continue;
            }
            let Some(place) = calls.find(&g.path, c)? else { continue };
            if found.len() == ENOUGH {
                more += 1;
                from.insert(&g.path);
                continue;
            }
            found.push(match new.get(c.name.as_str()).filter(|_| c.change == What::Removed) {
                Some(to) => format!("{place}: {} is in {to} now, not in {}", called(&c.name, c.kind), g.path),
                None => format!("{place}: {c} ({})", g.path),
            });
        }
    }
    if more > 0 {
        found.push(format!("and {more} more from {}", some(from, 4)));
    }
    Ok(found)
}

/// Whoever has more to repair than this looks at the whole file.
const ENOUGH: usize = 12;

const OPTIONS: Options = Options { labels: None, syntax: Some(&knujia_code::Meaning) };

/// Some work, a file in it, and what of that file others have done.
type Side<'a> = (&'a Workspace, &'a Touched, &'a [Edited]);

/// A file made from `base`, as it is when made from `newer`, if that merges. Kept, because many edits
/// need the same.
fn onto(view: &View, draft: &mut Draft, path: &str, base: Option<FileRef>, file: FileRef, newer: FileRef) -> Result<Option<FileRef>> {
    let moved = view.versions.rebased.get(path, &[base.map(|file| file.hash), Some(file.hash), Some(newer.hash)], || {
        Ok(match merge_file(draft, path, base, file, newer, &OPTIONS)? {
            FileMerge::Same(file) => Some((file, None)),
            FileMerge::Text(kind, merged) if merged.regions.is_empty() => Some((FileRef { kind, hash: Hash::of(&merged.text) }, Some(merged.text.into()))),
            _ => None,
        })
    })?;
    Ok(moved.map(|(file, text)| {
        if let Some(text) = text {
            draft.new.blobs.insert(file.hash, text);
        }
        file
    }))
}

/// Where the edits of two agents to one file don't merge, if so. What they have taken along isn't theirs.
fn collision(view: &View, one: Side, two: Side) -> Result<Option<String>> {
    // Always in the same order, so that both sides get the same answer. Whoever has edits of others comes
    // first: their own ones alone go to where the other's begin.
    let order = |(w, _, has): &Side| (has.is_empty(), w.base, w.id);
    let ((_, f, f_has), (_, g, g_has)) = if order(&one) < order(&two) { (one, two) } else { (two, one) };
    let (Some(a), Some(b)) = (f.after, g.after) else { return Ok(None) };
    if a == b {
        return Ok(None);
    }
    let versions = [f.before, f.after, g.before, g.after].into_iter().chain(f_has.iter().flatten().copied()).chain([None]).chain(g_has.iter().flatten().copied());
    let versions: Vec<Option<Hash>> = versions.map(|file| file.map(|file| file.hash)).collect();
    let place = view.versions.collisions.get(&f.path, &versions, || {
        let mut draft = Draft::new(view);
        let (base_a, base_b) = (f.begun(&mut draft, f_has)?, g.begun(&mut draft, g_has)?);
        let (mut a, mut b, mut base) = (a, b, base_b);
        if base_a != base_b
            && let Some(newer) = base_b
        {
            // The older work gets what has landed since. If that already collides, it is about
            // trunk and not about the two.
            if let Some(moved) = onto(view, &mut draft, &f.path, base_a, a, newer)? {
                a = moved;
            } else if let Some(taken) = base_a.filter(|_| !f_has.is_empty())
                && let Some(moved) = onto(view, &mut draft, &f.path, base_b, b, taken)?
            {
                // What was made out of edits of others can't be had without them. So the other's goes on top
                // of those, as it will once they have landed.
                (b, base) = (moved, base_a);
            } else {
                return Ok(None);
            }
        }
        Ok(match merge_file(&draft, &f.path, base, a, b, &OPTIONS)? {
            FileMerge::Same(_) => None,
            FileMerge::Binary => Some(f.path.clone()),
            FileMerge::Text(_, merged) if merged.regions.is_empty() => None,
            FileMerge::Text(_, merged) => {
                let file = view.versions.read(&f.path, a.hash, &draft.blob(a.hash)?);
                let at = |line: usize| knujia_code::at(&file.outline, line).map_or_else(|| format!("line {line}"), |s| called(&s.name, s.kind));
                let mut places: Vec<String> = merged.regions.iter().map(|r| at(r.your_line)).collect();
                places.dedup();
                (!places.is_empty()).then(|| format!("{} in {}", some(places, 4), f.path))
            }
        })
    })?;
    Ok((*place).clone())
}

/// `true` only once for each of these.
pub fn first_time(tx: &Tx, w: WorkspaceId, other: WorkspaceId, what: &str) -> Result<bool> {
    Ok(tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, ?3)", (w, other, what))? > 0)
}

/// `T5 Faster saves: store() keeps what it has`
fn doing(view: &View, w: &Workspace) -> Result<String> {
    let note = short(w.note.lines().next().unwrap_or_default(), 100);
    let on = work::doing(view, w)?;
    Ok(if note.is_empty() { on } else { format!("{on}: {note}") })
}

// Explicit index hints keep SQLite off full table scans on closed workspaces and read receipts.
const OVER_SQL: &str = "UPDATE receipts INDEXED BY receipts_unread SET read = ?1 WHERE read IS NULL
    AND agent IN (
        SELECT agent FROM workspaces WHERE id = ?3
        UNION
        SELECT w.agent FROM workspaces w INDEXED BY workspaces_active
        WHERE w.state = 'active' AND EXISTS (SELECT 1 FROM told WHERE workspace = w.id AND other = ?3)
    )
    AND (SELECT sender = '' AND (target LIKE ?2 || ' for W%' OR target LIKE 'W% for ' || ?2) FROM messages WHERE id = message)";

const BEGIN_ANEW_MINE_SQL: &str = "DELETE FROM told WHERE workspace = ?1 AND what NOT LIKE 'has %'";
const BEGIN_ANEW_OTHERS_SQL: &str = "DELETE FROM told WHERE workspace IN (SELECT id FROM workspaces INDEXED BY workspaces_active WHERE state = 'active') AND other = ?1 AND what NOT LIKE 'has %'";

/// This work has landed or was given up. What nobody has heard yet about it and other work, nobody
/// needs to hear: not that it is under way, and not who was in its way.
pub fn over(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run(OVER_SQL, (now(), w.to_string(), w))?;
    Ok(())
}

/// From here on the workspace is other work. Whoever has met its agent there meets them for the first
/// time now, and both sides hear it. What they have of each other they still have.
pub fn begin_anew(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run(BEGIN_ANEW_MINE_SQL, (w,))?;
    tx.run(BEGIN_ANEW_OTHERS_SQL, (w,))?;
    Ok(())
}

/// Whether this is with the hub as it is. Then it is for the others to get along with it.
fn is_handed_in(view: &View, w: &Workspace) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open' AND handed = ?2", (w.id, w.tree))?.is_some())
}

/// Edits came in. Tells both sides what they should know of each other, each thing once. It goes
/// into their inboxes and nowhere else, so nobody hears it in two places.
pub fn watch(ctx: &Ctx) -> Result<()> {
    let found = ctx.project.read(|view| {
        let Some(w) = work::current(view, &ctx.who.name)? else { return Ok(None) };
        let meetings = meetings(view, &w)?;
        Ok((!meetings.is_empty()).then_some((w, meetings)))
    })?;
    let Some((w, meetings)) = found else { return Ok(()) };
    ctx.project.write(|tx| {
        for (other, places) in &meetings {
            for (me, them) in [(&w, other), (other, &w)] {
                if is_handed_in(tx, me)? {
                    continue;
                }
                let is_new = |what: &str| first_time(tx, me.id, them.id, what);
                let mut news = vec![];
                let by_a_person = them.is_loose() && tx.is_person(&them.agent)?;
                for meeting in places.iter().filter(|meeting| me.id == w.id || !meeting.is_known) {
                    if is_new(&meeting.key())? {
                        // A person's folder stays as it is until somebody does that.
                        let settle = if by_a_person && !meeting.merges { format!(". Only you can settle that: undo {} --at {}", meeting.path, them.id) } else { String::new() };
                        news.push(meeting.in_words(&called::by(tx, &them.agent)?) + &settle);
                    }
                }
                if !news.is_empty() {
                    // Whoever knows that much needn't hear of the other's next function too.
                    is_new("")?;
                }
                // What the other one is on comes along if it is new. Only their first note is worth
                // a message of its own: many write another one with every save.
                let on = format!("{} is on {}", called::with_kind(tx, &them.agent)?, doing(tx, them)?);
                let is_first_note = !them.note.is_empty() && is_new("note")?;
                if !them.is_loose() && (is_first_note || !news.is_empty()) && is_new(&format!("on {}", Hash::of(on.as_bytes()).short()))? {
                    news.push(on);
                }
                if !news.is_empty() {
                    talk::tell_about(tx, &[&me.agent], format!("{} for {}", them.id, me.id), &news.join(". "), None)?;
                }
            }
        }
        Ok(())
    })
}

/// How near each of these is to an agent, and in what way: `. Waits for your T5. Edits 2 of your files: src/a.rs`.
/// A file that many edit says little about any two of them, and what somebody has only taken along nothing.
pub fn ties(view: &View, who: &str, mine: Option<&Workspace>, others: &[(String, Workspace)]) -> Result<Vec<(f64, String)>> {
    let mut same: HashMap<WorkspaceId, Vec<(i64, String)>> = HashMap::new();
    let mut not_mine = HashMap::new();
    if let Some(w) = mine {
        let all: Vec<(WorkspaceId, String, i64)> = view.rows(
            "SELECT e.workspace, (SELECT path FROM paths WHERE id = e.path), (SELECT count(*) FROM edits a JOIN workspaces w ON w.id = a.workspace WHERE a.path = e.path AND w.state = 'active')
             FROM edits mine CROSS JOIN edits e ON e.path = mine.path AND e.workspace <> ?1 JOIN workspaces w ON w.id = e.workspace AND w.state = 'active' WHERE mine.workspace = ?1 LIMIT 20000",
            (w.id,),
        )?;
        all.into_iter().for_each(|(other, path, many)| same.entry(other).or_default().push((many, path)));
        not_mine = taken::of_others(view, w)?;
    }
    let needs = |a: Option<TaskId>, b: Option<TaskId>| -> Result<bool> {
        let (Some(a), Some(b)) = (a, b) else { return Ok(false) };
        Ok(view.value::<i64>("SELECT 1 FROM task_needs WHERE task = ?1 AND needs = ?2", (a, b))?.is_some())
    };
    let asked = talk::waiting(view, who)?;
    others
        .iter()
        .map(|(name, w)| {
            let (mut score, mut how) = (0.0, vec![]);
            if let Some(m) = asked.iter().find(|m| m.sender == *name) {
                score += 100.0;
                how.push(format!("Asked you {}", m.id));
            }
            if let Some(task) = mine.and_then(|w| w.task) {
                if needs(w.task, Some(task))? {
                    score += 100.0;
                    how.push(format!("Waits for your {task}"));
                }
                if needs(Some(task), w.task)? {
                    score += 100.0;
                    how.push("You wait for that".into());
                }
            }
            if let Some(files) = same.remove(&w.id) {
                let not_theirs = taken::of_others(view, w)?;
                // Of what somebody has taken along and then changed, the rest is their own. What has landed in
                // that file since is nobody's.
                let is_taken = |all: &HashMap<String, Vec<(String, Edited)>>, path: &str, w: &Workspace, but: &str| -> Result<bool> {
                    let Some(taken) = all.get(path) else { return Ok(false) };
                    let (begun, now) = (find(view, w.base_tree, path)?, find(view, w.tree, path)?);
                    for (_, [before, after]) in taken.iter().filter(|(by, _)| by != but) {
                        let moved = match (after, begun) {
                            (Some(after), Some(begun)) if *before != Some(begun) => onto(view, &mut Draft::new(view), path, *before, *after, begun)?,
                            _ => *after,
                        };
                        if now == *after || now == moved {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                };
                let mut own = vec![];
                for file in files {
                    if !mine.map_or(Ok(false), |w| is_taken(&not_mine, &file.1, w, name))? && !is_taken(&not_theirs, &file.1, w, who)? {
                        own.push(file);
                    }
                }
                let mut files = own;
                files.sort();
                if let Some((_, first)) = files.first() {
                    score += files.iter().map(|(many, _)| 1.0 / *many as f64).sum::<f64>();
                    how.push(if files.len() == 1 { format!("Edits {first} too") } else { format!("Edits {} files that you edit: {first}", files.len()) });
                }
            }
            Ok((score, how.iter().map(|how| format!(". {how}")).collect()))
        })
        .collect()
}

// --- Around a task ---

/// Whether a path is this file, or lies in this directory.
pub fn is_in(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Others who work on these files, and what they do there. One line for each:
/// `Basil (opus) edits store(), set() in src/work.rs, for T5 Faster saves: they skip what is there`
pub fn around(view: &View, who: &str, paths: &[String]) -> Result<Vec<String>> {
    let mut lines = vec![];
    let others = others(view, who, Some(paths))?;
    for w in others.iter().take(5) {
        let (print, taken) = (footprint(view, w)?, taken::had(view, w, who)?);
        let files = print.files.iter().filter(|f| paths.iter().any(|path| is_in(&f.path, path) || f.was.as_ref().is_some_and(|was| is_in(was, path)))).filter(|f| !taken.contains(&taken::has(&f.path, f.after)));
        let edits: Vec<String> = files.take(3).map(Touched::in_words).collect();
        if edits.is_empty() {
            continue;
        }
        lines.push(format!("{} edits {}, for {}", called::with_kind(view, &w.agent)?, edits.join("; "), doing(view, w)?));
    }
    let more = others.len().saturating_sub(5);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::time::worked;

    #[test]
    fn two_who_edit_the_same_hundred_thousand_files_find_each_other_at_once() {
        let print = || {
            Footprint::new((100_000..200_000).map(|i| Touched { path: format!("src/new/{i}.rs"), was: (i % 2 == 0).then(|| format!("src/old/{i}.rs")), before: None, after: None, readable: false, changes: vec![] }).collect())
        };
        let (mine, theirs) = (print(), print());
        let before = worked();
        for f in &mine.files {
            assert_eq!(theirs.file(&f.path).unwrap().path, f.path);
            assert!(f.was.as_ref().is_none_or(|was| theirs.file(was).unwrap().path == f.path));
        }
        assert!(!theirs.has("src/old/100001.rs"));
        // It takes a hundredth of that. Comparing each with each takes minutes.
        assert!((worked() - before).as_secs() < 10, "{:?}", worked() - before);
    }

    #[test]
    fn an_already_told_collision_is_not_merged_again() {
        use crate::hub::{Caller, Hub};
        use crate::team::Newcomer;
        use knujia_core::commands::Call;
        use knujia_core::objects::{Draft, FileRef, Kind};
        use knujia_core::wire::Desk;
        use serde_json::json;

        let home = tempfile::tempdir().unwrap();
        let project = Hub::open(home.path()).unwrap().create("p").unwrap();
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let (ann, bob) = (join("ann"), join("bob"));
        // Seed a file on trunk so both agents edit it from the same base.
        let base_bytes: Arc<[u8]> = b"fn f() -> i32 { 1 }\nfn g() -> i32 { 1 }\n".to_vec().into();
        let base_hash = Hash::of(&base_bytes);
        let base_tree = project.write(|tx| {
            let mut draft = Draft::new(&**tx);
            draft.new.blobs.insert(base_hash, base_bytes.clone());
            let tree = draft.apply(*knujia_core::objects::EMPTY_TREE, &knujia_core::objects::Edits::from([("a.rs".into(), Some(FileRef { kind: Kind::File, hash: base_hash }))]))?.tree;
            tx.put(&tx.pack(draft.new)?)?;
            tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, tree) })?;
            Ok(tree)
        }).unwrap();
        let edit = |who: &Caller, text: &[u8]| {
            let data: Arc<[u8]> = text.to_vec().into();
            let hash = Hash::of(&data);
            let desk = Desk {
                workspace: None, tree: base_tree, stamp: 1, turn: 1,
                edits: [("a.rs".into(), Some(FileRef { kind: Kind::File, hash }))].into(),
                ..Desk::default()
            };
            project.call(who, "", &Call::read("keep", json!({})).unwrap(), Some(&desk), &[(hash, data)].into()).unwrap();
            hash
        };
        let a1 = edit(&ann, b"fn f() -> i32 { 2 }\nfn g() -> i32 { 1 }\n");
        let b1 = edit(&bob, b"fn f() -> i32 { 3 }\nfn g() -> i32 { 1 }\n");
        let is_known = |a: Hash| project.read(|view| Ok(view.versions.collisions.peek("a.rs", &[Some(base_hash), Some(a), Some(base_hash), Some(b1), None]).is_some())).unwrap();
        assert!(is_known(a1));
        // A second edit to the same already-told file must not re-run collision merging.
        let a2 = edit(&ann, b"fn f() -> i32 { 4 }\nfn g() -> i32 { 1 }\n");
        assert!(!is_known(a2));
    }

    #[test]
    fn over_marks_unread_meeting_receipts_in_both_directions_and_leaves_others_untouched() {
        use crate::project::Project;
        use knujia_core::objects::EMPTY_TREE;

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let (w_ann, w_bob, w_cid, w_old) = project
            .write(|tx| {
                for name in ["ann", "bob", "cid", "dan"] {
                    tx.run("INSERT INTO agents (name, person, model, session, at, seen) VALUES (?1, 0, '', 's', 1, 1)", (name,))?;
                }
                let mk = |agent: &str, state: &str| {
                    tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, 1, ?3, ?3, '', '[]', 1, 1)",
                        (agent, state, *EMPTY_TREE),
                    )
                    .map(WorkspaceId)
                };
                let (w_ann, w_bob, w_cid, w_old) = (mk("ann", "active")?, mk("bob", "active")?, mk("cid", "active")?, mk("dan", "closed")?);
                // Active bob and closed dan were told about w_ann; active cid was told about w_bob.
                tx.run("INSERT INTO told (workspace, other, what) VALUES (?1, ?2, ''), (?3, ?2, ''), (?4, ?1, '')", (w_bob, w_ann, w_old, w_cid))?;
                let msg = |sender: &str, target: &str, agent: &str, read: Option<i64>| -> Result<i64> {
                    let id = tx.insert(
                        "INSERT INTO messages (sender, target, text, state, at) VALUES (?1, ?2, 'hi', 'said', 1)",
                        (sender, target),
                    )?;
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 2, ?3)", (agent, id, read))?;
                    Ok(id)
                };
                // 1: W1 for W2 -> bob (should be marked read)
                msg("", &format!("{w_ann} for {w_bob}"), "bob", None)?;
                // 2: W2 for W1 -> ann (should be marked read)
                msg("", &format!("{w_bob} for {w_ann}"), "ann", None)?;
                // 3: W1 for W99 -> bob (matches W1 for W%, should be marked read)
                msg("", &format!("{w_ann} for W99"), "bob", None)?;
                // 4: W10 for W2 -> bob (W10 != W1, must stay unread)
                msg("", &format!("W{}0 for {w_bob}", w_ann.0), "bob", None)?;
                // 5: W2 for W10 -> ann (W10 != W1, must stay unread)
                msg("", &format!("{w_bob} for W{}0", w_ann.0), "ann", None)?;
                // 6: non-empty sender -> ann (must stay unread)
                msg("bob", &format!("{w_ann} for {w_bob}"), "ann", None)?;
                // 7: closed dan told about W1 -> dan (workspace closed, must stay unread)
                msg("", &format!("{w_ann} for {w_old}"), "dan", None)?;
                // 8: unrelated active cid -> cid (must stay unread)
                msg("", &format!("{w_bob} for {w_cid}"), "cid", None)?;
                // 9: already read receipt for bob -> must keep original timestamp 12345
                msg("", &format!("{w_ann} for {w_bob}"), "bob", Some(12345))?;
                Ok((w_ann, w_bob, w_cid, w_old))
            })
            .unwrap();
        let _ = (w_bob, w_cid, w_old);

        project.write(|tx| over(tx, w_ann)).unwrap();

        let states: Vec<(i64, String, Option<i64>)> = project
            .read(|view| view.rows("SELECT message, agent, read FROM receipts ORDER BY message", ()))
            .unwrap();
        assert_eq!(states.len(), 9);
        assert!(states[0].2.is_some(), "W1 for W2 to bob must be marked read");
        assert!(states[1].2.is_some(), "W2 for W1 to ann must be marked read");
        assert!(states[2].2.is_some(), "W1 for W99 to bob must be marked read");
        assert_eq!(states[3].2, None, "W10 for W2 must stay unread");
        assert_eq!(states[4].2, None, "W2 for W10 must stay unread");
        assert_eq!(states[5].2, None, "non-empty sender must stay unread");
        assert_eq!(states[6].2, None, "closed workspace agent must stay unread");
        assert_eq!(states[7].2, None, "unrelated active agent must stay unread");
        assert_eq!(states[8].2, Some(12345), "already read receipt must keep timestamp");
    }

    #[test]
    fn begin_anew_clears_active_meetings_in_both_directions_and_keeps_has_and_closed_rows() {
        use crate::project::Project;
        use knujia_core::objects::EMPTY_TREE;

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let (w1, w2, w3, w4) = project
            .write(|tx| {
                let mk = |agent: &str, state: &str| {
                    tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, 1, ?3, ?3, '', '[]', 1, 1)",
                        (agent, state, *EMPTY_TREE),
                    )
                    .map(WorkspaceId)
                };
                let (w1, w2, w3, w4) = (mk("ann", "active")?, mk("bob", "active")?, mk("cid", "active")?, mk("dan", "closed")?);
                let rows = [
                    (w1, w2, ""),
                    (w1, w2, "lines a.rs"),
                    (w1, w2, "has [\"a.rs\",null,null]"),
                    (w1, w4, "note"),
                    (w2, w1, ""),
                    (w2, w1, "has [\"b.rs\",null,null]"),
                    (w4, w1, ""),
                    (w2, w3, ""),
                ];
                for (ws, other, what) in rows {
                    tx.run("INSERT INTO told (workspace, other, what) VALUES (?1, ?2, ?3)", (ws, other, what))?;
                }
                Ok((w1, w2, w3, w4))
            })
            .unwrap();

        project.write(|tx| begin_anew(tx, w1)).unwrap();

        let remaining: Vec<(WorkspaceId, WorkspaceId, String)> = project
            .read(|view| view.rows("SELECT workspace, other, what FROM told ORDER BY workspace, other, what", ()))
            .unwrap();
        assert_eq!(
            remaining,
            vec![
                (w1, w2, "has [\"a.rs\",null,null]".into()),
                (w2, w1, "has [\"b.rs\",null,null]".into()),
                (w2, w3, String::new()),
                (w4, w1, String::new()),
            ]
        );
    }

    #[test]
    #[ignore]
    fn bench_near_over_and_begin_anew() {
        use crate::project::Project;
        use knujia_core::objects::EMPTY_TREE;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();

        let (target_ws, active_other, target_msgs) = project
            .write(|tx| {
                for i in 0..20 {
                    tx.run("INSERT INTO agents (name, person, model, session, at, seen) VALUES (?1, 0, '', 's', 1, 1)", (format!("agent_{i}"),))?;
                }
                // 30,000 closed historical workspaces.
                for i in 0..30_000 {
                    tx.run(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                        (format!("agent_{}", i % 20), *EMPTY_TREE),
                    )?;
                }
                // 20 active workspaces.
                let mut active = Vec::with_capacity(20);
                for i in 0..20 {
                    let id = tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'active', 1, ?2, ?2, '', '[]', 1, 1)",
                        (format!("agent_{i}"), *EMPTY_TREE),
                    )?;
                    active.push(WorkspaceId(id));
                }
                let target_ws = active[0];
                let active_other = active[1];

                // 50,000 told rows across historical workspaces + active rows.
                for i in 1..=49_990i64 {
                    let ws = ((i - 1) % 30_000) + 1;
                    let other = ((i * 7) % 30_000) + 1;
                    let what = if i % 5 == 0 { format!("has [\"f{i}.rs\",null,null]") } else { format!("lines f{i}.rs") };
                    tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, ?3)", (ws, other, what))?;
                }
                // Ensure told rows involving target_ws.
                tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, 'has [\"keep.rs\",null,null]')", (target_ws, active_other))?;
                tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, 'has [\"keep2.rs\",null,null]')", (active_other, target_ws))?;

                // 50,000 read receipts + 50 unread receipts.
                for _ in 0..2_500 {
                    let m = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('agent_0', 'all', 'hist', 'said', 1)", ())?;
                    for a in 0..20 {
                        tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 2, 100)", (format!("agent_{a}"), m))?;
                    }
                }
                // 46 unrelated unread receipts across active agents.
                for i in 0..46 {
                    let m = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('agent_2', 'all', 'unread', 'said', 1)", ())?;
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 2, NULL)", (format!("agent_{}", (i % 18) + 2), m))?;
                }
                // 4 target meeting messages (both directions).
                let mut target_msgs = vec![];
                for (agent, target) in [
                    ("agent_1", format!("{target_ws} for {active_other}")),
                    ("agent_0", format!("{active_other} for {target_ws}")),
                    ("agent_1", format!("{target_ws} for {}", active[2])),
                    ("agent_0", format!("{} for {target_ws}", active[2])),
                ] {
                    let m = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'meet', 'said', 1)", (target,))?;
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES (?1, ?2, 2, NULL)", (agent, m))?;
                    target_msgs.push((agent.to_string(), m));
                }
                Ok((target_ws, active_other, target_msgs))
            })
            .unwrap();

        let reseed_over = || {
            project
                .write(|tx| {
                    tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, '')", (active_other, target_ws))?;
                    for (agent, m) in &target_msgs {
                        tx.run("UPDATE receipts SET read = NULL WHERE agent = ?1 AND message = ?2", (agent, *m))?;
                    }
                    Ok(())
                })
                .unwrap();
        };

        let reseed_begin_anew = || {
            project
                .write(|tx| {
                    tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, ''), (?1, ?2, 'lines a.rs'), (?2, ?1, ''), (?2, ?1, 'note')", (target_ws, active_other))?;
                    Ok(())
                })
                .unwrap();
        };

        const RUNS: usize = 5;
        const ITERS: usize = 5;

        let mut over_us = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let mut total = std::time::Duration::ZERO;
            for _ in 0..ITERS {
                reseed_over();
                let start = Instant::now();
                project.write(|tx| over(tx, target_ws)).unwrap();
                total += start.elapsed();
            }
            over_us.push(total.as_secs_f64() * 1e6 / ITERS as f64);
        }

        let mut begin_us = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let mut total = std::time::Duration::ZERO;
            for _ in 0..ITERS {
                reseed_begin_anew();
                let start = Instant::now();
                project.write(|tx| begin_anew(tx, target_ws)).unwrap();
                total += start.elapsed();
            }
            begin_us.push(total.as_secs_f64() * 1e6 / ITERS as f64);
        }

        let median = |vals: &[f64]| {
            let mut sorted = vals.to_vec();
            sorted.sort_by(|a, b| a.total_cmp(b));
            sorted[sorted.len() / 2]
        };
        eprintln!("BENCH near::over       runs_us={over_us:?} median_us={:.1}", median(&over_us));
        eprintln!("BENCH near::begin_anew runs_us={begin_us:?} median_us={:.1}", median(&begin_us));
    }

    #[test]
    fn over_and_begin_anew_use_indexes_without_table_scans() {
        use crate::project::Project;
        use knujia_core::objects::EMPTY_TREE;

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("eqp", &dir.path().join("eqp.db")).unwrap();

        let check = || {
            let eqp_over: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {OVER_SQL}"), (1i64, "W1", WorkspaceId(1)))?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            let over_joined = eqp_over.join("\n");
            assert!(over_joined.contains("SEARCH receipts USING INDEX receipts_unread") || over_joined.contains("SEARCH receipts USING COVERING INDEX receipts_unread"), "{over_joined}");
            assert!(over_joined.contains("SEARCH workspaces USING INTEGER PRIMARY KEY"), "{over_joined}");
            assert!(over_joined.contains("USING COVERING INDEX workspaces_active") || over_joined.contains("USING INDEX workspaces_active"), "{over_joined}");
            assert!(over_joined.contains("SEARCH told"), "{over_joined}");
            assert!(over_joined.contains("SEARCH messages USING INTEGER PRIMARY KEY"), "{over_joined}");
            for line in &eqp_over {
                assert!(!line.starts_with("SCAN workspaces") && !line.starts_with("SCAN receipts") && !line.starts_with("SCAN told") && !line.starts_with("SCAN messages"), "unexpected full scan: {line}\n{over_joined}");
                if line.starts_with("SCAN w") {
                    assert!(line.contains("workspaces_active"), "unexpected scan on w: {line}\n{over_joined}");
                }
            }

            let eqp_mine: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {BEGIN_ANEW_MINE_SQL}"), (WorkspaceId(1),))?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            let mine_joined = eqp_mine.join("\n");
            assert!(mine_joined.contains("SEARCH told USING PRIMARY KEY (workspace=?)"), "{mine_joined}");
            assert!(!mine_joined.contains("SCAN "), "{mine_joined}");

            let eqp_others: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {BEGIN_ANEW_OTHERS_SQL}"), (WorkspaceId(1),))?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            let others_joined = eqp_others.join("\n");
            assert!(others_joined.contains("SEARCH told USING PRIMARY KEY (workspace=? AND other=?)"), "{others_joined}");
            assert!(others_joined.contains("USING COVERING INDEX workspaces_active") || others_joined.contains("USING INDEX workspaces_active"), "{others_joined}");
            for line in &eqp_others {
                assert!(!line.starts_with("SCAN told"), "unexpected full scan on told: {line}\n{others_joined}");
                if line.starts_with("SCAN workspaces") {
                    assert!(line.contains("workspaces_active"), "unexpected full scan on workspaces: {line}\n{others_joined}");
                }
            }
        };

        // Verify both before and after populating data + running ANALYZE.
        check();
        project
            .write(|tx| {
                for i in 0..200 {
                    tx.run(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                        (format!("a{}", i % 5), *EMPTY_TREE),
                    )?;
                }
                tx.run(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('a0', 'active', 1, ?1, ?1, '', '[]', 1, 1)",
                    (*EMPTY_TREE,),
                )?;
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check();
    }
}
