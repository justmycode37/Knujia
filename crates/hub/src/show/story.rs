//! Why code is the way it is: the changes that touched exactly this function, also when it had
//! another name or was in another file. This is instead of blame.
//!
//! Nothing is stored for it. Going back through the versions of a file, most of them have the
//! function word for word, and that is seen without understanding the file.

use super::{File, Look, node, outline, readable, words};
use crate::rows::Change;
use knujia_code::{Kind, Symbol};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Node, Source, find};
use knujia_core::{Hash, Result};
use std::collections::HashMap;

pub struct Step {
    pub change: Change,
    /// What it was called until then, or where it was.
    pub was: Option<String>,
}

pub struct Story {
    /// The newest first. The last one made it, unless `cut`.
    pub steps: Vec<Step>,
    /// There is more than anybody wants to look at.
    pub cut: bool,
}

/// What has a story: some lines of a file, or a symbol, which can also be found under another name.
struct Part {
    path: String,
    name: Option<String>,
    text: String,
    /// What a function does, whatever its comments and its formatting.
    does: Option<(u64, u64)>,
}

fn does(s: &Symbol) -> Option<(u64, u64)> {
    (s.kind == Kind::Function).then_some((s.usage, s.inside))
}

/// The most versions of a file that are looked at, and the most of them that are read closely. Not a
/// time, or the same question would have another answer whenever the computer is busy.
const MOST_VERSIONS: usize = 500;
const MOST_STEPS: usize = 40;

/// The story of these lines, which may be a symbol, as of the newest change in the version that
/// is looked at.
pub fn story(look: &Look, f: &File, symbol: Option<&Symbol>, text: &str) -> Result<Story> {
    let mut story = Story { steps: vec![], cut: false };
    let mut part = Part { path: f.path.clone(), name: symbol.map(|s| s.name.clone()), text: text.trim().into(), does: symbol.and_then(does) };
    let mut versions = 0;
    let mut below = ChangeId(look.upto.0 + 1);
    // The agent's own edits aren't on trunk yet, so the story begins with what they were made from.
    let trunk = look.view.get_change(look.upto)?.tree;
    if trunk != look.tree && find(look.view, trunk, &f.path)?.map(|t| t.hash) != Some(f.file.hash) {
        let paths = if find(look.view, trunk, &f.path)?.is_some() { vec![f.path.clone()] } else { super::edits::between(look.view, trunk, look.tree, |p| p == f.path)?.into_iter().filter_map(|e| e.from).collect() };
        match earlier(look, trunk, &paths, &part, None)? {
            Some(before) => part = before,
            None => return Ok(story),
        }
    }
    loop {
        let row = "SELECT c.change, m.path FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE p.path = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT 1";
        let Some((change, moved_from)) = look.view.row::<(ChangeId, Option<String>)>(row, (&part.path, below))? else { break };
        versions += 1;
        if versions > MOST_VERSIONS || story.steps.len() == MOST_STEPS {
            story.cut = true;
            break;
        }
        below = change;
        let path = moved_from.unwrap_or_else(|| part.path.clone());
        let before: Hash = look.view.value("SELECT tree FROM changes WHERE id = ?1", (change.0 - 1,))?.unwrap_or(*knujia_core::objects::EMPTY_TREE);
        if let Some(f) = find(look.view, before, &path)?
            && readable(&look.view.blob(f.hash)?).contains(&part.text)
        {
            part.path = path;
            continue;
        }
        let was = earlier(look, before, std::slice::from_ref(&path), &part, Some(change))?;
        let is_renamed = |was: &Part| was.name.as_deref().and_then(words::last_name) != part.name.as_deref().and_then(words::last_name);
        // Taken to another place, or formatted: that has nothing to do with why it is that way.
        if was.as_ref().is_none_or(|was| was.text != part.text && (was.does.is_none() || was.does != part.does || is_renamed(was))) {
            let name = was.as_ref().and_then(|was| if is_renamed(was) { was.name.clone() } else { (was.path != part.path).then(|| was.path.clone()) });
            story.steps.push(Step { change: look.view.get_change(change)?, was: name });
        }
        match was {
            Some(was) => part = was,
            None => break,
        }
    }
    Ok(story)
}

/// The same part before a change: under its name in its file, or else wherever the change took it
/// from, if it is still like it.
fn earlier(look: &Look, tree: Hash, paths: &[String], part: &Part, change: Option<ChangeId>) -> Result<Option<Part>> {
    let Some(name) = &part.name else { return Ok(None) };
    let last = words::last_name(name);
    let file = |path: &String| -> Result<Option<File>> {
        Ok(match node(look.view, tree, path)? {
            Some(Node::File(file)) => Some(File { path: path.clone(), file, text: look.view.blob(file.hash)? }),
            _ => None,
        })
    };
    let found = |f: &File, s: &Symbol| Part { path: f.path.clone(), name: Some(s.name.clone()), text: lines_of(&f.text, *s.lines.start(), *s.lines.end()).trim().into(), does: does(s) };
    let here: Vec<File> = paths.iter().filter_map(|p| file(p).transpose()).collect::<Result<_>>()?;
    for f in &here {
        if let Some(s) = outline(look.versions, f).iter().find(|s| s.name == *name) {
            return Ok(Some(found(f, s)));
        }
    }
    // It has another name now, or comes from another file.
    let mut others = vec![];
    if let Some(change) = change {
        let touched: Vec<String> = look.view.column("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change = ?1 LIMIT 100", (change,))?;
        others = touched.iter().filter(|p| !paths.contains(p)).filter_map(|p| file(p).transpose()).collect::<Result<_>>()?;
    }
    let after = change.map(|c| look.view.get_change(c)).transpose()?.map_or(look.tree, |c| c.tree);
    let mut best: Option<(f64, Part)> = None;
    for f in here.iter().chain(&others) {
        let symbols = outline(look.versions, f);
        let left = match node(look.view, after, &f.path)? {
            Some(Node::File(file)) => outline(look.versions, &File { path: f.path.clone(), file, text: look.view.blob(file.hash)? }),
            _ => Default::default(),
        };
        // What is still where it was didn't become this.
        for s in symbols.iter().filter(|s| !left.iter().any(|l| l.name == s.name)) {
            let part_then = found(f, s);
            let alike = alike(&part.text, &part_then.text);
            let least = if words::last_name(&s.name) == last { 0.4 } else { 0.6 };
            if alike >= least && best.as_ref().is_none_or(|(most, _)| alike > *most) {
                best = Some((alike, part_then));
            }
        }
    }
    Ok(best.map(|(_, part)| part))
}

/// How much of two texts is the same, from 0 to 1, by their words.
fn alike(a: &str, b: &str) -> f64 {
    let mut count: HashMap<&str, i32> = HashMap::new();
    let (mut total, mut same) = (0, 0);
    for word in words::names(a) {
        *count.entry(word).or_default() += 1;
        total += 1;
    }
    for word in words::names(b) {
        total += 1;
        if let Some(left) = count.get_mut(word).filter(|left| **left > 0) {
            *left -= 1;
            same += 2;
        }
    }
    if total == 0 { 0.0 } else { f64::from(same) / f64::from(total) }
}

/// These lines of a text. They count from 1.
pub fn lines_of(text: &[u8], from: usize, to: usize) -> String {
    let lines = text.split_inclusive(|c| *c == b'\n').skip(from.saturating_sub(1)).take((to + 1).saturating_sub(from.max(1)));
    String::from_utf8_lossy(&lines.collect::<Vec<_>>().concat()).into_owned()
}
