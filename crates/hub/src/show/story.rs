//! Why code is the way it is: the changes that touched exactly this function, also when it had
//! another name or was in another file. This is instead of blame.
//!
//! Nothing is stored for it. Going back through the versions of a file, most of them have the
//! function word for word, and that is seen without understanding the file.

use super::*;
use knujia_code::became;
use knujia_core::diff::{hunks, lines as split};

pub struct Step {
    pub change: Change,
    /// What it was called until then, or where it was.
    pub was: Option<String>,
}

/// What has a story: some lines of a file, or a symbol, which can also be found under another name.
#[derive(Clone)]
struct Part {
    path: String,
    symbol: Option<Symbol>,
    text: String,
}

impl Part {
    fn new(f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Part {
        Part { path: f.path.clone(), symbol: symbol.cloned(), text: lines_of(&f.text, lines).trim().into() }
    }

    fn called(&self) -> Option<&str> {
        self.symbol.as_ref().and_then(|s| words::last_name(&s.name))
    }

    /// What a function does, whatever its comments and its formatting.
    fn does(&self) -> Option<(u64, u64)> {
        self.symbol.as_ref().filter(|s| s.kind == Kind::Function).map(|s| (s.usage, s.inside))
    }
}

/// The most versions of a file that are looked at. Not a time, or the same question would have
/// another answer whenever the computer is busy.
const MOST: usize = 500;

/// The newest change to a file before another one, the state before it, and where the file was then.
fn last_change(look: &Look, path: &str, below: ChangeId) -> Result<Option<(Change, Hash, String)>> {
    let row = "SELECT c.change, m.path FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE p.path = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT 1";
    let Some((id, moved_from)) = look.view.row::<(ChangeId, Option<String>)>(row, (path, below))? else { return Ok(None) };
    let before: Hash = look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?.unwrap_or(*EMPTY_TREE);
    Ok(Some((look.view.get_change(id)?, before, moved_from.unwrap_or_else(|| path.into()))))
}

fn of_lines(look: &Look, f: &File, lines: &Lines) -> Result<Vec<Step>> {
    Ok(origins(look, f, lines)?.into_iter().map(|(change, _)| Step { change, was: None }).collect())
}

/// The changes that these lines come from, the newest first, each with the lines that it was the last
/// to touch. They count from 0, and empty ones come from nowhere.
pub fn origins(look: &Look, f: &File, lines: &Lines) -> Result<Vec<(Change, Vec<usize>)>> {
    let mut all = vec![];
    if f.text.len() > MAX_TEXT {
        return Ok(all);
    }
    let mut now = f.clone();
    let mut left: Vec<(usize, usize)> = split(&f.text).iter().enumerate().take(*lines.end()).skip(lines.start().saturating_sub(1)).filter(|(_, line)| !line.trim_ascii().is_empty()).map(|(at, _)| (at, at)).collect();
    // The agent's own edits aren't on trunk yet, and have no reason that it doesn't know.
    let trunk = look.view.get_change(look.upto)?.tree;
    if let Some(edit) = edits::between(look.view, trunk, look.tree, |_| true)?.into_iter().find(|e| e.path == f.path) {
        let path = edit.from.as_ref().unwrap_or(&edit.path);
        let Some(before) = (if look.is_small(trunk, path)? { look.file_in(trunk, path)? } else { None }) else { return Ok(all) };
        _ = go_back(&before, &now, &mut left);
        now = before;
    }
    let mut below = ChangeId(look.upto.0 + 1);
    for _ in 0..MOST {
        if left.is_empty() {
            break;
        }
        let Some((change, before, path)) = last_change(look, &now.path, below)? else { break };
        below = change.id;
        let is_past = change.id <= look.since();
        if !is_past && !look.is_small(before, &path)? {
            break;
        }
        let Some(before) = (if is_past { None } else { look.file_in(before, &path)? }) else {
            all.push((change, left.into_iter().map(|(_, first)| first).collect()));
            break;
        };
        let new = go_back(&before, &now, &mut left);
        if !new.is_empty() {
            all.push((change, new));
        }
        now = before;
    }
    Ok(all)
}

/// Finds lines in the version before: where each is now, and where it was in the beginning. Those that
/// aren't there are new, and given back.
fn go_back(before: &File, after: &File, lines: &mut Vec<(usize, usize)>) -> Vec<usize> {
    let hunks = hunks(&split(&before.text), &split(&after.text));
    let mut new = vec![];
    lines.retain_mut(|(line, first)| match hunks.get(hunks.partition_point(|h| h.b.start <= *line).wrapping_sub(1)) {
        Some(h) if h.b.contains(line) => { new.push(*first); false }
        Some(h) => { *line = *line - h.b.end + h.a.end; true }
        None => true,
    });
    new
}

/// The story of these lines, which may be a symbol, as of the newest change in the version that
/// is looked at. The newest step comes first.
pub fn story(look: &Look, f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Result<Vec<Step>> {
    let mut story = if symbol.is_none() { of_lines(look, f, lines)? } else { of_symbol(look, f, symbol, lines)? };
    // What came before that is one first change for those who aren't in the project.
    if look.since().0 > 0 && let Some(at) = story.iter().position(|step| step.change.id <= look.since()) {
        story.truncate(at + 1);
        story[at].was = None;
    }
    story.into_iter().map(|step| Ok(Step { change: look.known(step.change)?, ..step })).collect()
}

fn of_symbol(look: &Look, f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Result<Vec<Step>> {
    let mut story = vec![];
    let mut part = Part::new(f, symbol, lines);
    // The agent's own edits aren't on trunk yet, so the story begins with what they were made from.
    let trunk = look.view.get_change(look.upto)?.tree;
    let own = edits::between(look.view, trunk, look.tree, |_| true)?;
    if let Some(edit) = own.iter().find(|e| e.path == part.path) {
        let touched = own.iter().map(|e| e.from.as_ref().unwrap_or(&e.path).clone()).collect();
        match earlier(look, (trunk, look.tree), edit.from.as_ref().unwrap_or(&edit.path), touched, &part)? {
            Some(before) => part = before,
            None => return Ok(story),
        }
    }
    let mut below = ChangeId(look.upto.0 + 1);
    for _ in 0..MOST {
        let Some((change, before, path)) = last_change(look, &part.path, below)? else { break };
        below = change.id;
        // What was before that isn't for them, so nobody looks for it either.
        if change.id <= look.since() {
            story.push(Step { change, was: None });
            break;
        }
        if !look.is_small(before, &path)? {
            break;
        }
        let touched = look.view.column("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change = ?1 LIMIT 100", (change.id,))?;
        let Some(was) = earlier(look, (before, change.tree), &path, touched, &part)? else {
            story.push(Step { change, was: None });
            break;
        };
        let is_renamed = was.called() != part.called();
        // Taken to another place, or formatted: that has nothing to do with why it is that way.
        if was.text != part.text && (is_renamed || was.does().is_none() || was.does() != part.does()) {
            let name = if is_renamed { was.symbol.as_ref().map(|s| s.name.clone()) } else { Some(was.path.clone()).filter(|path| *path != part.path) };
            story.push(Step { change, was: name });
        }
        part = was;
    }
    Ok(story)
}

/// The same part before a change: in its file, or else wherever the change took it from. If it was
/// renamed and rewritten at once, nobody can tell, and its story begins there.
fn earlier(look: &Look, (before, after): (Hash, Hash), path: &str, touched: Vec<String>, part: &Part) -> Result<Option<Part>> {
    let here = look.file_in(before, path)?;
    if let Some(f) = here.as_ref().filter(|f| f.str().contains(&part.text)) {
        return Ok(Some(Part { path: f.path.clone(), ..part.clone() }));
    }
    let Some(Symbol { name, .. }) = &part.symbol else { return Ok(None) };
    let found = |f: &File, s: &Symbol| Some(Part::new(f, Some(s), &s.lines));
    if let Some(f) = &here && let Some(s) = f.read(look.versions).outline.iter().find(|s| s.name == *name) {
        return Ok(found(f, s));
    }
    // One after the other: a change can touch many files, and each of them can be large.
    let outline = |tree, path: &str| look.view.file(path, find(look.view, tree, path)?.map(|f| f.hash));
    let mut old = vec![];
    for path in [path].into_iter().chain(touched.iter().map(|p| &**p).filter(|p| *p != path)) {
        if find(look.view, before, path)?.is_some() {
            old.push(path);
        }
    }
    let mut now: Vec<Symbol> = vec![];
    for path in [&*part.path].into_iter().chain(old.iter().copied().filter(|p| *p != part.path)) {
        now.extend(outline(after, path)?.outline.iter().cloned());
    }
    let Some(this) = now.iter().find(|s| s.name == *name) else { return Ok(None) };
    for path in old {
        if let Some(s) = outline(before, path)?.outline.iter().find(|s| became(s, &now).is_some_and(|s| std::ptr::eq(s, this))) {
            return Ok(look.file_in(before, path)?.and_then(|f| found(&f, s)));
        }
    }
    Ok(None)
}

/// These lines of a text. They count from 1.
pub fn lines_of(text: &[u8], lines: &Lines) -> String {
    let lines: Vec<&[u8]> = text.split_inclusive(|c| *c == b'\n').take(*lines.end()).skip(lines.start().saturating_sub(1)).collect();
    String::from_utf8_lossy(&lines.concat()).into_owned()
}
