//! Merges three versions of a file by meaning.
//!
//! A node of the syntax tree is a row of units: a function with its comment, a field, a statement, a
//! bracket. Units are matched between the versions, by their names where they have any, so it doesn't
//! matter where they stand. What only one side changed is taken from there. What both changed is
//! merged the same way, one level deeper. Where units don't depend on their neighbours (functions,
//! imports, fields, the elements of a list), both sides can add to the same place.
//!
//! Units carry the space in front of them, so what comes out looks like what somebody wrote.

use crate::languages::Role;
use crate::outline::{MinimalItem, usage_hash, walk_minimal};
use crate::tree::{MAX_DEPTH, Parsed, for_each_flat_piece, parse, parse_once};
use crate::{Kind, last};
use knujia_core::Hash;
use knujia_core::diff::{Hunk, hunks, lines};
use knujia_core::merge::{Labels, merge_text};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::{ControlFlow, Range};
use tree_sitter::Node;

pub fn merge(path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
    let b = parse(path, base)?;
    let (y, t) = (parse(path, yours)?, parse(path, trunk)?);
    let merger = Merger { p: [&b, &y, &t], inline: RefCell::default(), disagree: Cell::default() };
    let root = |p: &'_ Parsed| 0..p.text.len();
    let mut out = Vec::with_capacity(yours.len().max(trunk.len()));
    merger.node([b.tree.root_node(), y.tree.root_node(), t.tree.root_node()], [root(&b), root(&y), root(&t)], true, 0, &mut out)?;
    // Some grammars can't read everything that is right, above all in C with its macros. So it's enough
    // that nothing got worse.
    let result = parse_once(path, &out)?;
    let errs = errors(&result);
    let whole = errs == 0 || errs <= errors(&b).min(errors(&y)).min(errors(&t));
    if !whole || !merger.keeps_all(&out) {
        return None;
    }
    let [b_w, y_w, t_w, r_w] = [&b, &y, &t, &result].map(Walked::new);
    (!Twice::of(&r_w, true).is_new([&b_w, &y_w, &t_w])
        && !needs_what_is_gone(&gone(&b_w, &r_w), [&b_w, &y_w, &t_w])
        && has_all_it_needs([&b_w, &y_w, &t_w], &r_w))
    .then_some(out)
}

/// Checks both validity and soundness of a line merge in one pass.
pub fn accepts(path: &str, [base, yours, trunk]: [&[u8]; 3], merged: &[u8], collided: bool) -> bool {
    let b = parse(path, base);
    let Some(m) = parse_once(path, merged) else { return true };
    let mut sides: Option<(Parsed<'_>, Parsed<'_>)> = None;
    if m.tree.root_node().has_error() {
        let (Some(y), Some(t)) = (parse(path, yours), parse(path, trunk)) else { return true };
        if !y.tree.root_node().has_error() && !t.tree.root_node().has_error() {
            return false;
        }
        sides = Some((y, t));
    }
    let Some(b) = b else { return true };
    let (m_w, b_w) = (Walked::new(&m), Walked::new(&b));
    let (twice, gone) = (Twice::of(&m_w, collided), gone(&b_w, &m_w));
    if !collided && twice.is_nothing() && gone.is_empty() {
        return true;
    }
    let (y, t) = match sides {
        Some(both) => both,
        None => {
            let (Some(y), Some(t)) = (parse(path, yours), parse(path, trunk)) else { return true };
            (y, t)
        }
    };
    let (y_w, t_w) = (Walked::new(&y), Walked::new(&t));
    let sides = [&b_w, &y_w, &t_w];
    !twice.is_new(sides) && !needs_what_is_gone(&gone, sides) && (!collided || has_all_it_needs(sides, &m_w))
}

/// Whether both sides added the same, and it is there from each. An import that is there twice does no
/// harm that a compiler doesn't tell: no reason to ask about a whole file.
pub fn says_twice(path: &str, [base, yours, trunk]: [&[u8]; 3], merged: &[u8]) -> bool {
    let Some(merged) = parse_once(path, merged) else { return false };
    let m_w = Walked::new(&merged);
    let twice = Twice { imports: HashSet::new(), ..Twice::of(&m_w, false) };
    if twice.is_nothing() {
        return false;
    }
    let Some(b) = parse(path, base) else { return false };
    let (Some(y), Some(t)) = (parse(path, yours), parse(path, trunk)) else { return false };
    let (b_w, y_w, t_w) = (Walked::new(&b), Walked::new(&y), Walked::new(&t));
    twice.is_new([&b_w, &y_w, &t_w])
}

/// A parsed file whose minimal outline items and imports are computed at most once in a single pass.
struct Walked<'t, 'a> {
    p: &'t Parsed<'a>,
    walked: OnceCell<(Vec<MinimalItem<'t>>, Vec<Node<'t>>)>,
}

impl<'t, 'a> Walked<'t, 'a> {
    fn new(p: &'t Parsed<'a>) -> Walked<'t, 'a> {
        Walked { p, walked: OnceCell::new() }
    }

    fn both(&self) -> &(Vec<MinimalItem<'t>>, Vec<Node<'t>>) {
        self.walked.get_or_init(|| walk_minimal(self.p))
    }

    fn items(&self) -> &[MinimalItem<'t>] {
        &self.both().0
    }

    fn imports(&self) -> &[Node<'t>] {
        &self.both().1
    }
}

fn has_all_it_needs(sides: [&Walked; 3], merged: &Walked) -> bool {
    !calls_what_changed(sides) && !misses_an_import(sides, merged) && !misses_a_wildcard(sides[0], sides[1], sides[2]) && !misses_a_wildcard(sides[0], sides[2], sides[1])
}

/// The names of functions, types and values that a merge has no more.
fn gone<'w>(base: &'w Walked<'_, '_>, merged: &Walked<'_, '_>) -> HashSet<&'w str> {
    let now = names(merged);
    names(base).into_iter().filter(|name| !now.contains(name)).collect()
}

fn names<'w>(w: &'w Walked<'_, '_>) -> HashSet<&'w str> {
    w.items().iter().filter(|item| item.kind != Kind::Section).map(|item| last(&item.name)).collect()
}

/// Whether the word itself is gone on one side, and the other, which still has what it names, uses
/// it in a new place.
fn needs_what_is_gone(gone: &HashSet<&str>, [b, y, t]: [&Walked; 3]) -> bool {
    if gone.is_empty() {
        return false;
    }
    let (y_names, t_names) = (names(y), names(t));
    let mut in_t: Vec<&[u8]> = gone.iter().filter(|name| t_names.contains(*name)).map(|name| name.as_bytes()).collect();
    let mut in_y: Vec<&[u8]> = gone.iter().filter(|name| y_names.contains(*name)).map(|name| name.as_bytes()).collect();
    if in_t.is_empty() && in_y.is_empty() {
        return false;
    }
    // Where something gets this name, inside of a function too, it isn't used.
    // Defining still inserts `Some(0)` so `Some(0) > None` matches the full-map semantics.
    fn count_uses<'k>(p: &Parsed, wanted: &[&'k [u8]]) -> HashMap<&'k [u8], usize> {
        let mut uses: HashMap<&'k [u8], usize> = HashMap::with_capacity(wanted.len());
        p.leaves_matching(wanted, |leaf, above, key| {
            let defines = above.is_some_and(|above| matches!(p.role(above), Role::Item(_)) && above.child_by_field_name("name") == Some(leaf));
            *uses.entry(key).or_default() += usize::from(!defines);
            ControlFlow::Continue(())
        });
        uses
    }
    // Single-direction fast path: walk `without` first to narrow candidates, stopping early if all
    // are seen, then `with`, then `base` — each at most once.
    let check_one = |without: &Walked, with: &Walked, targets: &[&[u8]]| -> bool {
        let mut missing: HashSet<&[u8]> = targets.iter().copied().collect();
        without.p.leaves_matching(targets, |_, _, key| {
            missing.remove(key);
            if missing.is_empty() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        if missing.is_empty() {
            return false;
        }
        let absent: Vec<&[u8]> = missing.into_iter().collect();
        let with_uses = count_uses(with.p, &absent);
        let still: Vec<&[u8]> = absent.into_iter().filter(|n| with_uses.contains_key(n)).collect();
        if still.is_empty() {
            return false;
        }
        let before_uses = count_uses(b.p, &still);
        still.iter().any(|n| with_uses.get(n) > before_uses.get(n))
    };
    match (!in_t.is_empty(), !in_y.is_empty()) {
        (true, false) => check_one(y, t, &in_t),
        (false, true) => check_one(t, y, &in_y),
        (true, true) => {
            let mut wanted_y = in_t.clone();
            wanted_y.extend(&in_y);
            wanted_y.sort_unstable();
            wanted_y.dedup();
            let uses_y = count_uses(y.p, &wanted_y);
            in_t.retain(|n| !uses_y.contains_key(n));
            let mut wanted_t = in_t.clone();
            wanted_t.extend(&in_y);
            wanted_t.sort_unstable();
            wanted_t.dedup();
            let uses_t = count_uses(t.p, &wanted_t);
            in_y.retain(|n| !uses_t.contains_key(n) && uses_y.contains_key(n));
            in_t.retain(|n| uses_t.contains_key(n));
            let mut need_b = in_t.clone();
            need_b.extend(&in_y);
            need_b.sort_unstable();
            need_b.dedup();
            if need_b.is_empty() {
                return false;
            }
            let uses_b = count_uses(b.p, &need_b);
            in_t.iter().any(|n| uses_t.get(n) > uses_b.get(n)) || in_y.iter().any(|n| uses_y.get(n) > uses_b.get(n))
        }
        (false, false) => false,
    }
}

/// Functions and types that are there twice in one place. A value can be set again.
fn defined_twice<'w>(w: &'w Walked<'_, '_>) -> HashSet<&'w str> {
    let mut seen = HashSet::new();
    let mut twice = HashSet::new();
    for item in w.items().iter().filter(|item| matches!(item.kind, Kind::Function | Kind::Type)) {
        let mut place = item.node.parent();
        while let Some(wrap) = place.filter(|node| w.p.role(*node) == Role::Wrap) {
            place = wrap.parent();
        }
        let one = (place.map(|node| node.id()), item.name.as_str());
        if !seen.insert(one) {
            twice.insert(item.name.as_str());
        }
    }
    twice
}

/// What is there more than once: names that are imported, and how often something is defined.
struct Twice<'w, 'a> {
    imports: HashSet<&'a [u8]>,
    names: HashSet<&'w str>,
    defined: HashMap<(&'w str, &'a [u8]), usize>,
    by_name: bool,
}

/// Definitions that appear more than once in `w`. Only inspects item texts when two items share a name.
fn duplicate_definitions<'w, 'a>(w: &'w Walked<'_, 'a>, by_name: bool) -> HashMap<(&'w str, &'a [u8]), usize> {
    let mut name_counts: HashMap<&'w str, usize> = HashMap::new();
    for item in w.items() {
        *name_counts.entry(item.name.as_str()).or_default() += 1;
    }
    let mut count: HashMap<(&'w str, &'a [u8]), usize> = HashMap::new();
    for item in w.items() {
        if name_counts[item.name.as_str()] < 2 {
            continue;
        }
        let text: &[u8] = if by_name { b"" } else { w.p.text[item.node.byte_range()].trim_ascii() };
        if by_name || text.contains(&b'\n') {
            *count.entry((item.name.as_str(), text)).or_default() += 1;
        }
    }
    count.retain(|_, c| *c > 1);
    count
}

impl<'w, 'a> Twice<'w, 'a> {
    fn of(w: &'w Walked<'_, 'a>, by_name: bool) -> Twice<'w, 'a> {
        Twice { imports: imported_twice(w), names: defined_twice(w), defined: duplicate_definitions(w, by_name), by_name }
    }

    fn is_nothing(&self) -> bool {
        self.imports.is_empty() && self.names.is_empty() && self.defined.is_empty()
    }

    /// Whether both sides added the same, and now it is there from each.
    fn is_new(&self, versions: [&Walked<'_, '_>; 3]) -> bool {
        if self.is_nothing() {
            return false;
        }
        if !self.imports.is_empty() {
            let (y_imp, t_imp) = (imported_twice(versions[1]), imported_twice(versions[2]));
            if self.imports.iter().any(|name| !y_imp.contains(name) && !t_imp.contains(name)) {
                return true;
            }
        }
        if !self.names.is_empty() {
            let (y_names, t_names) = (defined_twice(versions[1]), defined_twice(versions[2]));
            if self.names.iter().any(|name| !y_names.contains(name) && !t_names.contains(name)) {
                return true;
            }
        }
        if self.defined.is_empty() {
            return false;
        }
        let [b, y, t] = versions.map(|w| {
            let mut count: HashMap<(&str, &[u8]), usize> = HashMap::new();
            for item in w.items() {
                let text: &[u8] = if self.by_name { b"" } else { w.p.text[item.node.byte_range()].trim_ascii() };
                let key = (item.name.as_str(), text);
                if self.defined.contains_key(&key) {
                    *count.entry(key).or_default() += 1;
                }
            }
            count
        });
        self.defined.iter().any(|(one, now)| {
            let (b, y, t) = (b.get(one).copied().unwrap_or(0), y.get(one).copied().unwrap_or(0), t.get(one).copied().unwrap_or(0));
            y > b && t > b && *now > y.max(t)
        })
    }
}

/// Whether one side did away with an import because it had no use for it any more, and the other has.
fn misses_an_import([b, y, t]: [&Walked; 3], merged: &Walked) -> bool {
    fn imported_names<'a>(w: &Walked<'_, 'a>) -> HashSet<&'a [u8]> {
        imported(w).into_iter().map(|(_, name)| name).collect()
    }
    let merged_names = imported_names(merged);
    let gone: HashSet<&[u8]> = imported_names(b).into_iter().filter(|n| !merged_names.contains(n)).collect();
    if gone.is_empty() {
        return false;
    }
    // `a.name` is something else.
    let used = |w: &Walked| -> HashSet<&[u8]> {
        let mut used = HashSet::new();
        let mut last: &[u8] = b"";
        let mut inside = 0..0;
        let imports: HashMap<usize, usize> = w.imports().iter().map(|node| (node.start_byte(), node.end_byte())).collect();
        w.p.leaves(w.p.tree.root_node(), |leaf, _| {
            if let Some(end) = imports.get(&leaf.start_byte()) {
                inside = leaf.start_byte()..*end;
            }
            let text = &w.p.text[leaf.byte_range()];
            if !inside.contains(&leaf.start_byte()) && !matches!(last, b"." | b"->" | b"::" | b"?.") && let Some(&name) = gone.get(text) {
                used.insert(name);
            }
            last = text;
        });
        used
    };
    let now = used(merged);
    [y, t].into_iter().any(|side| {
        let side_used = used(side);
        let side_names = imported_names(side);
        now.iter().any(|name| !side_used.contains(name) && !side_names.contains(name))
    })
}

/// Whether one side did away with an import of everything (`import a.*`), and the other wrote
/// something new, which may need it: nobody sees where a name of its comes from.
fn misses_a_wildcard(base: &Walked, gone: &Walked, other: &Walked) -> bool {
    let is_wildcard = |bytes: &[u8]| {
        let trimmed = bytes.trim_ascii_end();
        trimmed.strip_suffix(b";").unwrap_or(trimmed).trim_ascii_end().ends_with(b"*")
    };
    let wildcards = |w: &Walked| -> HashSet<Vec<u8>> {
        w.imports()
            .iter()
            .map(|import| &w.p.text[import.byte_range()])
            .filter(|bytes| is_wildcard(bytes))
            .map(|bytes| bytes.split(u8::is_ascii_whitespace).collect::<Vec<_>>().concat())
            .collect()
    };
    let base_wild = wildcards(base);
    !base_wild.is_empty() && {
        let gone_wild = wildcards(gone);
        base_wild.iter().any(|w| !gone_wild.contains(w))
    } && {
        let known: HashSet<&[u8]> = words(base.p.text).collect();
        let told: HashSet<&[u8]> = other.imports().iter().flat_map(|import| words(&other.p.text[import.byte_range()])).collect();
        words(other.p.text).any(|word| !known.contains(word) && !told.contains(word))
    }
}

/// Whether one side gives a function another signature, and the other begins to call it.
fn calls_what_changed(versions: [&Walked; 3]) -> bool {
    /// Unique functions by bare name. Of functions with the same name nobody knows which is meant.
    fn functions<'w, 't>(w: &'w Walked<'t, '_>) -> HashMap<&'w str, Option<&'w MinimalItem<'t>>> {
        let mut found = HashMap::new();
        for item in w.items().iter().filter(|item| item.kind == Kind::Function) {
            found.entry(last(&item.name)).and_modify(|slot| *slot = None).or_insert(Some(item));
        }
        found
    }
    fn header_bytes<'a>(p: &Parsed<'a>, item: &MinimalItem) -> &'a [u8] {
        let end = item.body.map_or(item.node.end_byte(), |b| b.start_byte());
        &p.text[item.node.start_byte()..end]
    }
    // Equal raw header bytes on clean nodes guarantee equal usage hashes; only hash when bytes differ.
    let same_usage = |p1: &Parsed, a: &MinimalItem, p2: &Parsed, b: &MinimalItem| -> bool {
        if a.node.kind_id() == b.node.kind_id() && !a.node.has_error() && !b.node.has_error() && header_bytes(p1, a) == header_bytes(p2, b) {
            return true;
        }
        usage_hash(p1, a.node, a.body, &a.name) == usage_hash(p2, b.node, b.body, &b.name)
    };
    let [b_w, y_w, t_w] = versions;
    let [b, y, t] = versions.map(functions);
    let mut changed_y: Vec<&[u8]> = vec![];
    let mut changed_t: Vec<&[u8]> = vec![];
    for (&name, &base_item) in &b {
        let (Some(fb), Some(Some(fy)), Some(Some(ft))) = (base_item, y.get(name), t.get(name)) else { continue };
        let y_same = same_usage(b_w.p, fb, y_w.p, fy);
        let t_same = same_usage(b_w.p, fb, t_w.p, ft);
        if !y_same && t_same {
            changed_y.push(name.as_bytes());
        } else if !t_same && y_same {
            changed_t.push(name.as_bytes());
        }
    }
    if changed_y.is_empty() && changed_t.is_empty() {
        return false;
    }
    fn count<'k>(p: &Parsed, wanted: &[&'k [u8]]) -> HashMap<&'k [u8], usize> {
        let mut counts: HashMap<&'k [u8], usize> = HashMap::with_capacity(wanted.len());
        p.leaves_matching(wanted, |_, _, key| {
            *counts.entry(key).or_default() += 1;
            ControlFlow::Continue(())
        });
        counts
    }
    let mut all_changed = changed_y.clone();
    all_changed.extend(&changed_t);
    let before = count(b_w.p, &all_changed);
    (!changed_y.is_empty() && count(t_w.p, &changed_y).into_iter().any(|(name, now)| now > before.get(name).copied().unwrap_or(0)))
        || (!changed_t.is_empty() && count(y_w.p, &changed_t).into_iter().any(|(name, now)| now > before.get(name).copied().unwrap_or(0)))
}

/// Names that two imports in one place both bring in. `use a::{B, C}` and `use a::B` each make sense
/// alone, and so do `B` from here and `B` from there.
fn imported_twice<'a>(w: &Walked<'_, 'a>) -> HashSet<&'a [u8]> {
    let mut seen = HashSet::new();
    imported(w).into_iter().filter(|one| !seen.insert(*one)).map(|(_, name)| name).collect()
}

/// The names that imports bring in, each with the place it is there for.
fn imported<'a>(w: &Walked<'_, 'a>) -> Vec<(Option<usize>, &'a [u8])> {
    let mut found = vec![];
    let mut within = |import: Node| {
        let place = import.parent().map(|n| n.id());
        let mut last: Option<&[u8]> = None;
        let mut see = |next: &'a [u8]| {
            let name = last.replace(next).filter(|name| is_word(name) && *name != b"self" && *name != b"_");
            found.extend(name.filter(|_| matches!(next, b"," | b"}" | b")" | b";" | b"from" | b"")).map(|name| (place, name)));
        };
        w.p.leaves(import, |leaf, _| see(&w.p.text[leaf.byte_range()]));
        see(b"");
    };
    // What C# imports are the names in a namespace, not its own.
    w.imports().iter().copied().filter(|node| node.kind() != "using_directive").for_each(&mut within);
    found
}

fn is_word(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c >= 0x80)
}

/// What an entry like `- python>=3.10` is about, without its version.
fn package(entry: &[u8]) -> Option<&[u8]> {
    let entry = entry.trim_ascii().strip_prefix(b"- ").unwrap_or(entry).trim_ascii();
    let entry = entry.strip_prefix(b"\"").or(entry.strip_prefix(b"'")).unwrap_or(entry);
    let end = entry.iter().position(|c| !is_word(&[*c]) && !matches!(c, b'-' | b'.' | b'/')).unwrap_or(entry.len());
    let rest = entry[end..].trim_ascii_start();
    (end > 0 && (rest.is_empty() || matches!(rest[0], b'=' | b'<' | b'>' | b'~' | b'^' | b'!' | b'@' | b'"' | b'\''))).then_some(&entry[..end])
}

/// The words of a text that say something.
fn words(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|c| !is_word(&[*c])).filter(|word| word.len() > 2 && !word[0].is_ascii_digit())
}

/// What Git would do.
fn by_lines([base, yours, trunk]: [&[u8]; 3]) -> Option<Vec<u8>> {
    let merged = merge_text(base, yours, trunk, &Labels::default());
    merged.regions.is_empty().then_some(merged.text)
}

fn errors(p: &Parsed) -> usize {
    let mut count = 0;
    if p.tree.root_node().has_error() {
        p.leaves(p.tree.root_node(), |leaf, above| count += usize::from(leaf.is_missing() || leaf.is_error() || above.is_some_and(|a| a.is_error())));
    }
    count
}

struct Merger<'a> {
    /// The base, your version and trunk's. So is everything that comes in threes.
    p: [&'a Parsed<'a>; 3],
    /// Lines of your version and of trunk's that a list is on to which both added. In the result
    /// they are one line, so it can't be the same as either.
    inline: RefCell<[HashSet<usize>; 2]>,
    /// Set when both are known to disagree, so no simpler way to merge may be tried.
    disagree: Cell<bool>,
}

/// A child of a node with everything that goes with it.
struct Unit<'t> {
    /// Where it stands, with the comments and attributes in front of it, and without the space before.
    range: Range<usize>,
    node: Node<'t>,
    /// The comma or semicolon behind it, with the space before that.
    separator: Range<usize>,
    /// The rest of its last line: a comment.
    trail: Range<usize>,
    /// The space in front of it.
    lead: Range<usize>,
    /// What makes it the same unit, wherever it stands and however it changed.
    key: Option<String>,
    /// Whether it means the same whatever is added next to it.
    free: bool,
    /// Whether it stands in a list, with separators between it and its neighbours.
    element: bool,
    /// Whether it is one of the names in an import.
    imported: bool,
    /// Whether what is in it is free: members, imports, elements.
    opens: bool,
}

/// All children of a node, and the space after the last one.
struct Row<'t> {
    units: Vec<Unit<'t>>,
    tail: Range<usize>,
}

/// Where a unit of the result comes from: its place in each of the three versions.
#[derive(Clone, Copy)]
struct Place([Option<usize>; 3]);

/// For each place how many before it are so. With that, a question about many of them takes no time.
fn counts(all: impl Iterator<Item = bool>) -> Vec<usize> {
    let count = all.scan(0, |count, is| {
        *count += usize::from(is);
        Some(*count)
    });
    std::iter::once(0).chain(count).collect()
}

/// One of the two versions, compared with the base.
struct Side<'r> {
    p: &'r Parsed<'r>,
    units: &'r [Unit<'r>],
    /// For each unit of the base, where it is here.
    pairs: &'r [Option<usize>],
    /// For each unit here, what it was in the base.
    back: Vec<Option<usize>>,
    runs: Vec<Run>,
}

/// Neighbours that are new, and the units of the base they stand between.
struct Run {
    units: Range<usize>,
    before: Option<usize>,
    after: Option<usize>,
}

impl Run {
    /// The part of the base that is around it, neighbours included.
    fn span(&self, len: usize) -> Range<usize> {
        self.before.unwrap_or(0)..self.after.map_or(len, |after| after + 1)
    }
}

impl<'r> Side<'r> {
    fn new(p: &'r Parsed<'r>, row: &'r Row<'r>, pairs: &'r [Option<usize>]) -> Side<'r> {
        let mut back = vec![None; row.units.len()];
        pairs.iter().enumerate().for_each(|(i, n)| if let Some(n) = n { back[*n] = Some(i) });
        let mut runs: Vec<Run> = vec![];
        let mut before = None;
        for (n, was) in back.iter().enumerate() {
            match (was, runs.last_mut()) {
                (None, Some(run)) if run.units.end == n => run.units.end += 1,
                (None, _) => runs.push(Run { units: n..n + 1, before, after: None }),
                (Some(_), Some(run)) if run.units.end == n => run.after = *was,
                _ => {}
            }
            before = was.or(before);
        }
        Side { p, units: &row.units, pairs, back, runs }
    }

    fn added(&self) -> impl Iterator<Item = usize> {
        self.runs.iter().flat_map(|run| run.units.clone())
    }

    fn text(&self, n: usize) -> &[u8] {
        self.p.text(&self.units[n].range)
    }
}

impl<'a> Merger<'a> {
    /// Merges a node that both sides changed into `out`. The ranges are what of the text belongs to it.
    fn node(&self, nodes: [Node; 3], ranges: [Range<usize>; 3], free: bool, depth: usize, out: &mut Vec<u8>) -> Option<()> {
        if depth > MAX_DEPTH || nodes.iter().any(|n| n.kind_id() != nodes[0].kind_id()) || nodes.iter().any(|n| n.child_count() == 0 || n.is_error()) {
            return None;
        }
        let row = |side: usize| row(self.p[side], nodes[side], ranges[side].clone(), free);
        let mut rows = [row(0)?, row(1)?, row(2)?];
        tell_apart(self.p, &mut rows);
        let is_list = matches!(self.p[0].role(nodes[0]), Role::List | Role::Import);
        if free {
            let mut inline = self.inline.borrow_mut();
            for side in [1, 2] {
                let (first, last) = (self.p[side].line(ranges[side].start), self.p[side].line(ranges[side].end));
                if first == last || is_list {
                    inline[side - 1].extend(first..=last);
                }
            }
        }
        let order = self.order(&rows)?;
        if self.says_twice(&rows, &order) || missed_what_all_got(self.p, &rows, &order) || self.became_another(&rows, &order) || is_list && self.one_in_two_versions(&rows, &order, &ranges[0]) {
            self.disagree.set(true);
            return None;
        }
        self.write(&rows, &order, depth, out)
    }

    /// Which units the result has, and in which order.
    fn order(&self, rows: &[Row; 3]) -> Option<Vec<Place>> {
        let pairs = [1, 2].map(|side| pair(self.p[0], &rows[0], self.p[side], &rows[side]));
        // Gone on one side: fine if the other left it as it was.
        for (i, unit) in rows[0].units.iter().enumerate() {
            let was = self.p[0].text(&unit.range);
            let is_as_it_was = |side: usize, n: usize| self.p[side].text(&rows[side].units[n].range) == was;
            match (pairs[0][i], pairs[1][i]) {
                (None, Some(n)) if !is_as_it_was(2, n) => return None,
                (Some(n), None) if !is_as_it_was(1, n) => return None,
                _ => {}
            }
        }
        // One side gives the order, and what the other has added is put in. If only you moved things,
        // that is you.
        let [yours, trunk] = [1, 2].map(|side| Side::new(self.p[side], &rows[side], &pairs[side - 1]));
        let moved = |side: &Side| !side.back.iter().flatten().is_sorted();
        let you_lead = moved(&yours);
        if you_lead && moved(&trunk) {
            return None;
        }
        let (lead, other) = if you_lead { (yours, trunk) } else { (trunk, yours) };
        let place = |b: Option<usize>, l: Option<usize>, o: Option<usize>| Place(if you_lead { [b, l, o] } else { [b, o, l] });

        // What both added is there once.
        let mut both = [vec![None; lead.back.len()], vec![None; other.back.len()]];
        let mut same = |l: usize, o: usize| (both[0][l], both[1][o]) = (Some(o), Some(l));
        let added: HashMap<&str, usize> = lead.added().filter_map(|l| Some((lead.units[l].key.as_deref()?, l))).collect();
        let names: HashSet<&str> = added.keys().map(|key| name_of(key)).collect();
        for o in other.added().filter(|o| other.units[*o].free) {
            let key = other.units[o].key.as_deref().unwrap_or_default();
            match added.get(key) {
                Some(l) if other.text(o) == lead.text(*l) => same(*l, o),
                // Two things with one name.
                None if !names.contains(name_of(key)) => {}
                _ => {
                    self.disagree.set(true);
                    return None;
                }
            }
        }
        let lead_runs: HashMap<_, &Run> = lead.runs.iter().map(|run| ((run.before, run.after), run)).collect();
        for run in &other.runs {
            if let Some(twin) = lead_runs.get(&(run.before, run.after))
                && run.units.clone().map(|o| other.text(o)).eq(twin.units.clone().map(|l| lead.text(l)))
            {
                twin.units.clone().zip(run.units.clone()).for_each(|(l, o)| same(l, o));
            }
        }
        let [lead_both, other_both] = both;

        // Gone on both sides, but something took its place: maybe that is what became of it.
        let len = rows[0].units.len();
        let any = |counts: &[usize], range: Range<usize>| !range.is_empty() && counts[range.start] < counts[range.end];
        let gone = counts((0..len).map(|b| lead.pairs[b].is_none() && other.pairs[b].is_none()));
        let new = |both: &[Option<usize>], run: &Run| run.units.clone().any(|n| both[n].is_none());
        if [(&lead, &lead_both), (&other, &other_both)].iter().any(|(side, both)| side.runs.iter().any(|run| any(&gone, run.span(len)) && new(both, run))) {
            return None;
        }
        // What is new stands between two others. If those have changed places, and something that depends
        // on its place is there too, such as `private`, nobody knows on which side of it that belongs.
        for (side, both, across) in [(&lead, &lead_both, &other), (&other, &other_both, &lead)] {
            let fixed = counts(across.units.iter().map(|unit| !unit.free));
            let to = |b: Option<usize>| b.and_then(|b| across.pairs[b]);
            if side.runs.iter().filter(|run| new(both, run)).any(|run| to(run.before).zip(to(run.after)).is_some_and(|(before, after)| any(&fixed, after..before + 1))) {
                return None;
            }
        }
        // A statement depends on what is before and after it, so the other side must have left that alone.
        // If it took the place of something, nothing at all may be new there: that stood before or after
        // what is gone.
        for (side, both, across) in [(&lead, &lead_both, &other), (&other, &other_both, &lead)] {
            let gone = counts(across.pairs.iter().map(Option::is_none));
            let replaced = counts(side.pairs.iter().map(Option::is_none));
            let [added, fixed] = [true, false].map(|free| counts((0..across.back.len()).map(|n| across.back[n].is_none() && (free || !across.units[n].free))));
            for run in side.runs.iter().filter(|run| run.units.clone().any(|n| both[n].is_none() && !side.units[n].free)) {
                let around = run.span(len);
                let from = run.before.and_then(|b| across.pairs[b]).map_or(0, |n| n + 1);
                let to = run.after.and_then(|b| across.pairs[b]).unwrap_or(across.back.len());
                if around.start > around.end || any(&gone, around.clone()) || any(if any(&replaced, around) { &added } else { &fixed }, from..to) {
                    return None;
                }
            }
        }

        // The units of the leading side, and after each of them what the other side added there.
        let mut after: HashMap<Option<usize>, Vec<Place>> = HashMap::new();
        let new_top = |side: &Side| side.back.first() == Some(&None) && side.p.role(side.units[0].node) == Role::Comment;
        // Nothing comes before a comment that is new at the top.
        let mut anchor = new_top(&lead).then_some(0);
        for o in 0..other.back.len() {
            match other.back[o] {
                Some(b) => anchor = lead.pairs[b].or(anchor),
                None if other_both[o].is_some() => anchor = other_both[o],
                None => after.entry(anchor).or_default().push(place(None, None, Some(o))),
            }
        }
        let mut waiting = after.remove(&None).unwrap_or_default();
        let mut out: Vec<Place> = waiting.drain(..usize::from(new_top(&other) && !waiting.is_empty())).collect();
        // Where the additions in this place begin. Those of the lead come first.
        let mut from = out.len();
        for l in 0..lead.back.len() {
            let ends = lead.back[l].is_some() || !lead.units[l].free;
            if ends {
                out.append(&mut waiting);
                self.sort_imports(rows, &mut out[from..]);
            }
            match lead.back[l] {
                // Unless the other side removed it.
                Some(b) => out.extend(other.pairs[b].map(|o| place(Some(b), Some(l), Some(o)))),
                None => out.push(place(None, Some(l), lead_both[l])),
            }
            if ends {
                from = out.len();
            }
            waiting.append(&mut after.remove(&Some(l)).unwrap_or_default());
        }
        out.append(&mut waiting);
        self.sort_imports(rows, &mut out[from..]);
        Some(out)
    }

    /// Imports that both added in one place are in order if those of each side were: many projects
    /// check that.
    fn sort_imports(&self, rows: &[Row; 3], added: &mut [Place]) {
        let mut texts: [Vec<&[u8]>; 3] = Default::default();
        let mut leads = HashSet::new();
        for place in added.iter() {
            let Some((side, unit)) = place.any(rows) else { return };
            if self.p[side].role(unit.node) != Role::Import && !unit.imported {
                return;
            }
            texts[side].push(self.p[side].text(&unit.range));
            leads.insert(self.p[side].text(&unit.lead));
        }
        if leads.len() == 1 && texts.iter().all(|texts| texts.is_sorted()) {
            added.sort_by_key(|place| place.any(rows).map(|(side, unit)| self.p[side].text(&unit.range)));
        }
    }

    /// Whether both wrote the same in different places, so that it would be there twice.
    fn says_twice(&self, rows: &[Row; 3], order: &[Place]) -> bool {
        if order.len() < 2 {
            return false;
        }
        // Only texts that appear at least twice in `order` can satisfy `out > y.max(t)` with `y > b && t > b`.
        let mut out_count: HashMap<&[u8], usize> = HashMap::new();
        for from in order {
            let [y, t] = [1, 2].map(|side| from.0[side].map(|n| &rows[side].units[n]).filter(|u| u.node.is_named()));
            if let Some(unit) = y {
                *out_count.entry(self.p[1].text(&unit.range)).or_default() += 1;
            }
            if let Some(unit) = t
                && y.is_none_or(|y| self.p[1].text(&y.range) != self.p[2].text(&unit.range))
            {
                *out_count.entry(self.p[2].text(&unit.range)).or_default() += 1;
            }
        }
        out_count.retain(|_, c| *c > 1);
        if out_count.is_empty() {
            return false;
        }
        let mut count: HashMap<&[u8], [usize; 3]> = out_count.keys().map(|&k| (k, [0; 3])).collect();
        for side in 0..3 {
            for unit in &rows[side].units {
                if unit.node.is_named() && let Some(slots) = count.get_mut(self.p[side].text(&unit.range)) {
                    slots[side] += 1;
                }
            }
        }
        out_count.into_iter().any(|(text, out)| {
            let [b, y, t] = count[text];
            y > b && t > b && out > y.max(t)
        })
    }

    /// Whether something that both changed has given its name away: one side has a new thing that has
    /// more of the old lines than what is called like that now. Then the other side's change would
    /// come to the wrong one.
    fn became_another(&self, rows: &[Row; 3], order: &[Place]) -> bool {
        fn telling<'t>(p: &'t Parsed, unit: &Unit) -> impl Iterator<Item = &'t [u8]> {
            lines(&p.text[unit.range.clone()]).into_iter().map(|line| line.trim_ascii()).filter(|line| line.len() > 3)
        }
        let both_changed = |from: &&Place| from.0[0].is_some() && self.pick(rows, from, |u| u.range.clone()).is_none();
        if !order.iter().any(|from| both_changed(&from)) {
            return false;
        }
        [1, 2].into_iter().any(|side| {
            let p = self.p[side];
            // Lines that many have say nothing, and looking at all of them would take forever.
            let mut owners: HashMap<&[u8], Vec<usize>> = HashMap::new();
            for n in order.iter().filter(|from| from.0[0].is_none()).filter_map(|from| from.0[side]) {
                for line in telling(p, &rows[side].units[n]) {
                    let owners = owners.entry(line).or_default();
                    if owners.len() < 9 && owners.last() != Some(&n) {
                        owners.push(n);
                    }
                }
            }
            if owners.is_empty() {
                return false;
            }
            order.iter().filter(both_changed).any(|from| {
                let (Some(b), Some(n)) = (from.0[0], from.0[side]) else { return false };
                let now: HashSet<&[u8]> = telling(p, &rows[side].units[n]).collect();
                let (mut here, mut there) = (0, HashMap::new());
                for line in telling(self.p[0], &rows[0].units[b]) {
                    here += usize::from(now.contains(line));
                    owners.get(line).filter(|owners| owners.len() < 9).into_iter().flatten().for_each(|n| *there.entry(n).or_insert(0) += 1);
                }
                there.into_values().any(|there| there > here)
            })
        })
    }

    /// Whether what one added to a list and what the other added share a word that nobody used there
    /// before. Then they are probably the same thing, said differently. `python` and `python>=3` are.
    fn one_in_two_versions(&self, rows: &[Row; 3], order: &[Place], base: &Range<usize>) -> bool {
        let new = |side: usize| {
            let units = order.iter().filter_map(move |from| from.only(side)).map(move |n| &rows[side].units[n]);
            units.filter(|unit| unit.key.as_ref().is_some_and(|key| key.starts_with("text "))).map(move |unit| self.p[side].text(&unit.range))
        };
        let (yours, trunk) = (|| new(1), || new(2));
        let packages: HashSet<&[u8]> = yours().filter_map(package).collect();
        if trunk().filter_map(package).any(|name| packages.contains(name)) {
            return true;
        }
        let yours: HashSet<&[u8]> = yours().flat_map(words).collect();
        let mut shared = trunk().flat_map(words).filter(|word| yours.contains(word)).peekable();
        shared.peek().is_some() && {
            let known: HashSet<&[u8]> = words(self.p[0].text(base)).collect();
            shared.any(|word| !known.contains(word))
        }
    }

    fn write(&self, rows: &[Row; 3], order: &[Place], depth: usize, out: &mut Vec<u8>) -> Option<()> {
        // The style of the separators, and whether the last element has one.
        let comma = rows.iter().zip(self.p).flat_map(|(row, p)| row.units.iter().map(move |u| p.text(&u.separator))).find(|s| !s.is_empty()).map(|s| s[s.len() - 1]);
        let last_has = |side: usize| rows[side].units.iter().rfind(|u| u.is_element()).is_some_and(|u| !u.separator.is_empty());
        let trailing = pick([0, 1, 2].map(last_has)).unwrap_or(last_has(1));
        let element = |from: &Place| from.any(rows).is_some_and(|(_, u)| u.is_element());
        let last = order.iter().rposition(element);
        // One thing in brackets is only a tuple with a comma.
        let is_tuple = |unit: &Unit| order.iter().filter(|from| element(from)).count() == 1 && unit.node.parent().is_some_and(|list| list.kind().contains("tuple"));
        let mut comment_before = false;
        for (i, from) in order.iter().enumerate() {
            let (side, unit) = from.any(rows)?;
            let lead = self.lead(rows, from, i)?;
            // On one line with a comment it would become a part of it.
            if comment_before && !lead.contains(&b'\n') {
                return None;
            }
            // It was the first in its version, and isn't any more.
            let is_second = lead.is_empty() && element(from) && order[..i].last().is_some_and(element) && from.stands_first(rows);
            out.extend_from_slice(if is_second { b" " } else { lead });
            self.write_unit(rows, from, depth, out)?;
            // Only what was the last in its version can lack a separator that it needs now. All others
            // know better: macros in C stand where the grammar would like to see one.
            let own = self.pick(rows, from, |u| u.separator.clone()).unwrap_or_default();
            let next = order.get(i + 1).filter(|next| element(next));
            let needs = |comma| own.is_empty() && from.stands_last(rows) && match next {
                Some(next) => comma == b',' || !self.lead(rows, next, i + 1).unwrap_or_default().contains(&b'\n'),
                None => comma == b',' && trailing,
            };
            match comma.filter(|_| element(from)) {
                Some(comma) if needs(comma) => out.push(comma),
                // What was in the middle can be the last now.
                Some(b',') if last == Some(i) && !trailing && !is_tuple(unit) => {}
                _ => out.extend_from_slice(own),
            }
            let trail = self.pick(rows, from, |u| u.trail.clone())?;
            out.extend_from_slice(trail);
            comment_before = !trail.is_empty() || self.p[side].role(unit.node) == Role::Comment;
        }
        let tail = |side: usize| self.p[side].text(&rows[side].tail);
        out.extend_from_slice(pick([0, 1, 2].map(tail)).unwrap_or(tail(1)));
        Some(())
    }

    /// The version of a part of a unit that counts: the changed one.
    fn pick(&self, rows: &[Row; 3], from: &Place, part: fn(&Unit) -> Range<usize>) -> Option<&'a [u8]> {
        match [0, 1, 2].map(|side| from.0[side].map(|n| self.p[side].text(&part(&rows[side].units[n])))) {
            [Some(b), Some(y), Some(t)] => pick([b, y, t]),
            [None, Some(y), Some(t)] => (y == t).then_some(y),
            [_, y, t] => y.or(t),
        }
    }

    /// The space in front of a unit. Where a file or a block begins there is none, so if something
    /// comes to stand there or goes from there, it takes the space of its neighbour.
    fn lead(&self, rows: &[Row; 3], from: &Place, i: usize) -> Option<&'a [u8]> {
        let first = |side: usize| rows[side].units.first().map(|u| self.p[side].text(&u.lead));
        if i == 0 {
            return first(1);
        }
        let of = |side: usize| {
            let units = &rows[side].units;
            match from.0[side]? {
                0 => units.get(1).map(|u| self.p[side].text(&u.lead)),
                n => Some(self.p[side].text(&units[n].lead)),
            }
        };
        let lead = match [0, 1, 2].map(of) {
            [Some(b), Some(y), Some(t)] => pick([b, y, t]).or(Some(y)),
            [_, y, t] => y.or(t),
        };
        Some(lead.unwrap_or(b"\n"))
    }

    /// Appends one unit with its comments, without its separator, to `out`.
    fn write_unit(&self, rows: &[Row; 3], from: &Place, depth: usize, out: &mut Vec<u8>) -> Option<()> {
        if let Some(text) = self.pick(rows, from, |u| u.range.clone()) {
            out.extend_from_slice(text);
            return Some(());
        }
        let unit = |side: usize| from.0[side].map(|n| &rows[side].units[n]);
        let units = [unit(0)?, unit(1)?, unit(2)?];
        // The comments are one part, the thing itself is the other.
        let comments = [0, 1, 2].map(|side| self.p[side].text(&(units[side].range.start..units[side].node.start_byte())));
        match pick(comments) {
            Some(text) => out.extend_from_slice(text),
            None => out.extend_from_slice(&by_lines(comments)?),
        }
        let ranges = [0, 1, 2].map(|side| self.p[side].range(units[side].node));
        let texts = [0, 1, 2].map(|side| self.p[side].text(&ranges[side]));
        let opens = units[0].opens;
        match pick(texts) {
            Some(text) => out.extend_from_slice(text),
            None => {
                let saved = out.len();
                if self.node(units.map(|unit| unit.node), ranges, opens, depth + 1, out).is_none() {
                    out.truncate(saved);
                    if opens || self.disagree.get() {
                        return None;
                    }
                    out.extend_from_slice(&by_lines(texts)?);
                }
            }
        }
        Some(())
    }

    /// The last check, which doesn't rely on anything above: every line that someone wrote is there.
    fn keeps_all(&self, out: &[u8]) -> bool {
        fn count(text: &[u8]) -> HashMap<&[u8], usize> {
            let mut count = HashMap::new();
            for line in lines(text) {
                *count.entry(bare(line)).or_default() += 1;
            }
            count
        }
        let (base, out) = (count(self.p[0].text), count(out));
        self.p[1..].iter().zip(&*self.inline.borrow()).all(|(side, inline)| {
            let all = count(side.text);
            lines(side.text).iter().enumerate().all(|(n, line)| {
                let line = bare(line);
                let new = all[line].saturating_sub(base.get(line).copied().unwrap_or(0));
                new == 0 || inline.contains(&(n + 1)) || out.get(line).copied().unwrap_or(0) >= new
            })
        })
    }
}

/// Whether one side has gone over all there was of a kind, and the other added one more, which it
/// didn't get to see: every method became a test with `@Test`, every `f(1)` in a list `{x: f(1)}`.
fn missed_what_all_got(versions: [&Parsed; 3], rows: &[Row; 3], order: &[Place]) -> bool {
    fn kind(unit: &Unit) -> u16 {
        let mut node = unit.node;
        while let Some(inner) = node.named_child(0).filter(|inner| inner.byte_range() == node.byte_range()) {
            node = inner;
        }
        node.kind_id()
    }
    let named = |side: usize| rows[side].units.iter().filter(|unit| unit.node.is_named());
    let text = |side: usize, unit: &Unit| &versions[side].text[unit.range.clone()];
    [(1, 2), (2, 1)].into_iter().any(|(all, one): (usize, usize)| {
        if !order.iter().filter_map(|from| from.only(one)).any(|n| rows[one].units[n].node.is_named()) {
            return false;
        }
        let now: HashSet<&[u8]> = named(all).map(|unit| text(all, unit)).collect();
        let kinds: HashSet<u16> = named(all).map(kind).collect();
        // How many there were of each kind, or none if one of them is as before.
        let mut were: HashMap<u16, Option<usize>> = HashMap::new();
        for unit in named(0) {
            let count = were.entry(kind(unit)).or_insert(Some(0));
            *count = count.filter(|_| !now.contains(text(0, unit))).map(|count| count + 1);
        }
        order.iter().filter_map(|from| from.only(one)).map(|n| &rows[one].units[n]).filter(|unit| unit.node.is_named()).any(|unit| {
            let count = were.get(&kind(unit)).copied().flatten().unwrap_or(0);
            count > 2 || count > 0 && unit.element && !kinds.is_empty() && !kinds.contains(&kind(unit))
        })
    })
}

/// A line without what depends on its neighbours.
fn bare(line: &[u8]) -> &[u8] {
    let line = line.trim_ascii();
    line.strip_suffix(b",").or(line.strip_suffix(b";")).unwrap_or(line)
}

/// The changed one of three versions, if there is only one.
fn pick<T: PartialEq>([base, yours, trunk]: [T; 3]) -> Option<T> {
    if yours == trunk || trunk == base {
        Some(yours)
    } else if yours == base {
        Some(trunk)
    } else {
        None
    }
}

impl Place {
    /// Whether this is the first element of its list where it comes from.
    fn stands_first(&self, rows: &[Row; 3]) -> bool {
        self.own().all(|(side, n)| !rows[side].units[..n].last().is_some_and(Unit::is_element))
    }

    fn stands_last(&self, rows: &[Row; 3]) -> bool {
        self.own().any(|(side, n)| !rows[side].units[n + 1..].iter().any(Unit::is_element))
    }

    /// Its places in your version and in trunk's.
    fn own(&self) -> impl Iterator<Item = (usize, usize)> {
        [1, 2].into_iter().filter_map(|side| Some((side, self.0[side]?)))
    }

    fn any<'r, 't>(&self, rows: &'r [Row<'t>; 3]) -> Option<(usize, &'r Unit<'t>)> {
        [1, 2, 0].into_iter().find_map(|side| Some((side, &rows[side].units[self.0[side]?])))
    }

    /// Where it is on this side, if nobody else has it.
    fn only(&self, side: usize) -> Option<usize> {
        self.0[side].filter(|_| self.0.iter().flatten().count() == 1)
    }
}

impl Unit<'_> {
    fn is_element(&self) -> bool {
        self.element && self.node.is_named()
    }
}

impl Parsed<'_> {
    fn text(&self, range: &Range<usize>) -> &[u8] {
        &self.text[range.clone()]
    }
}

/// The part of a key that is a name.
fn name_of(key: &str) -> &str {
    key.split_once(' ').map_or(key, |(_, name)| name)
}

/// Splits a node into units. `None` if there is text in it that no child covers.
fn row<'t>(p: &Parsed, node: Node<'t>, range: Range<usize>, free: bool) -> Option<Row<'t>> {
    let text = p.text;
    let mut cursor = node.walk();
    let mut kids = vec![];
    if cursor.goto_first_child() {
        loop {
            // Some grammars have children without any text, such as the end of a line.
            let range = p.range(cursor.node());
            if !range.is_empty() {
                kids.push((cursor.node(), cursor.field_name(), range));
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    let commas = kids.iter().any(|(_, _, r)| p.text(r) == b",");
    let body = matches!(p.role(node), Role::Item(Kind::Type)).then(|| p.body(node)).flatten();
    let mut units: Vec<Unit> = vec![];
    let mut at = range.start;
    // Comments and attributes that wait for what they belong to.
    let mut waiting: Vec<(Node, Range<usize>)> = vec![];
    let imported = ["import", "use_"].iter().any(|word| node.kind().contains(word));
    let unit = |node: Node<'t>, start: usize, end: usize, at: usize, key: Option<String>, free: bool, opens: bool| Unit {
        range: start..end, node, separator: end..end, trail: end..end, lead: at..start, key, free, element: free, imported, opens,
    };
    // Comments that belong to nothing. They are read from top to bottom, so they keep their place.
    let alone = |units: &mut Vec<Unit<'t>>, waiting: &mut Vec<(Node<'t>, Range<usize>)>, at: &mut usize| {
        if let (Some((_, first)), Some((node, last))) = (waiting.first(), waiting.last()) {
            units.push(unit(*node, first.start, last.end, *at, None, false, false));
            *at = last.end;
        }
        waiting.clear();
    };
    for (kid, field, range) in kids {
        let from = waiting.last().map_or(at, |(_, r)| r.end);
        let between = text.get(from..range.start)?;
        if !between.trim_ascii().is_empty() {
            return None;
        }
        let same_line = !between.contains(&b'\n');
        let role = p.role(kid);
        if role == Role::Comment || role == Role::Attribute {
            let line_ends = text[range.end..].iter().find(|c| !matches!(c, b' ' | b'\t' | b'\r')).is_none_or(|c| *c == b'\n') || text[range.clone()].starts_with(b"//");
            if waiting.is_empty() && same_line && line_ends && role == Role::Comment && let Some(last) = units.last_mut() {
                last.trail = at..range.end;
                at = range.end;
                continue;
            }
            // An empty line separates a comment from what follows.
            if role == Role::Comment && between.iter().filter(|c| **c == b'\n').count() > 1 {
                alone(&mut units, &mut waiting, &mut at);
            }
            waiting.push((kid, range));
            continue;
        }
        let separates = p.text(&range) == b"," || free && !commas && p.text(&range) == b";";
        if separates && waiting.is_empty() && let Some(last) = units.last_mut().filter(|u| u.separator.is_empty()) {
            // A comment before the comma belongs to the element.
            if !last.trail.is_empty() {
                last.range.end = last.trail.end;
            }
            last.separator = last.range.end..range.end;
            last.trail = range.end..range.end;
            at = range.end;
            continue;
        }
        // What an empty line separates from this doesn't belong to it.
        if between.iter().filter(|c| **c == b'\n').count() > 1 && waiting.iter().all(|(n, _)| p.role(*n) == Role::Comment) {
            alone(&mut units, &mut waiting, &mut at);
        }
        // At the top of a file they are about the file, except the comment of a function or a type.
        if units.is_empty() && node.parent().is_none() {
            let is_item = matches!(role, Role::Item(_) | Role::Wrap);
            let about = |(n, r): &(Node, Range<usize>)| text[r.clone()].starts_with(b"#!") || text[r.clone()].starts_with(b"//!") || !is_item && p.role(*n) == Role::Comment;
            let rest = waiting.split_off(waiting.iter().take_while(|one| about(one)).count());
            alone(&mut units, &mut waiting, &mut at);
            waiting = rest;
        }
        let start = waiting.first().map_or(range.start, |(_, r)| r.start);
        waiting.clear();
        // The text that says what a file is for is the same one, whatever it says.
        let is_about = free && kid.kind() == "expression_statement" && kid.named_child(0).is_some_and(|n| n.kind() == "string" && n.byte_range() == kid.byte_range())
            && units.iter().all(|unit| p.role(unit.node) == Role::Comment);
        let in_list = matches!(p.role(node), Role::List | Role::Import);
        let key = if is_about { Some("about".to_string()) } else if free { key(p, kid, in_list) } else { field.map(|f| format!("field {f}")) };
        let kid_free = free && key.is_some() && !is_about;
        units.push(unit(kid, start, range.end, at, key, kid_free, body == Some(kid) || opens(p, kid)));
        at = range.end;
    }
    alone(&mut units, &mut waiting, &mut at);
    text.get(at..range.end).filter(|rest| rest.trim_ascii().is_empty())?;
    Some(Row { units, tail: at..range.end })
}

fn opens(p: &Parsed, node: Node) -> bool {
    match p.role(node) {
        Role::Space | Role::Members | Role::List | Role::Wrap | Role::Item(Kind::Section) => true,
        Role::Import => import_list(p, node) == Some(node),
        _ => node.child_count() > 0 && node.children(&mut node.walk()).any(|kid| p.role(kid) == Role::Case),
    }
}

/// What a unit is called among its neighbours, if they don't matter to it.
fn key(p: &Parsed, node: Node, in_list: bool) -> Option<String> {
    if !node.is_named() {
        return None;
    }
    let head = || {
        let end = p.body(node).map_or(node.end_byte(), |body| body.start_byte());
        p.flat(node.start_byte()..end)
    };
    match p.role(node) {
        Role::Import => {
            let outside = match import_list(p, node) {
                Some(list) if list == node => p.str(node.byte_range()).split(" import").next().unwrap_or_default().to_string(),
                Some(list) => p.str(node.start_byte()..list.start_byte()) + &p.str(list.end_byte()..node.end_byte()),
                None => p.str(node.byte_range()),
            };
            // In Ruby, any call can stand where an import does.
            if node.kind() == "call" && !outside.starts_with("require") {
                return None;
            }
            Some(format!("import {}", outside.split_whitespace().collect::<String>()))
        }
        // An implementation belongs to a type that is somewhere else, so it's known by all it says.
        Role::Item(_) if node.kind() == "impl_item" || head().starts_with("extension ") => Some(format!("impl {}", head())),
        Role::Item(kind) => {
            let name = p.name(node)?;
            let of = node.child_by_field_name("receiver").map(|r| p.flat(r.byte_range())).unwrap_or_default();
            let of = of.trim_matches(['(', ')']).rsplit([' ', '*']).next().unwrap_or_default().to_string();
            Some(format!("{:?} {of}{name}", p.kind(node, kind)))
        }
        Role::Wrap => {
            let mut out = String::new();
            let mut cursor = node.walk();
            for kid in node.children(&mut cursor) {
                if matches!(p.role(kid), Role::Item(_) | Role::Wrap)
                    && let Some(k) = key(p, kid, false)
                {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&k);
                }
            }
            (!out.is_empty()).then_some(out)
        }
        Role::Space => {
            let bytes = &p.text[node.byte_range()];
            let end = bytes.iter().position(|&b| b == b'\n').unwrap_or(bytes.len());
            Some(format!("space {}", String::from_utf8_lossy(&bytes[..end]).trim()))
        }
        Role::Case => {
            let first = node.children(&mut node.walk()).find(|kid| kid.is_named())?;
            let pattern = p.flat(first.byte_range());
            // A pattern that can match what another one means has to stay where it is.
            let precise = pattern.contains(|c: char| c.is_uppercase() || c.is_ascii_digit() || matches!(c, '"' | '\'' | ':' | '.')) && !pattern.contains(" if ") && !pattern.contains("..");
            let guarded = precise && node.children(&mut node.walk()).any(|kid| kid.kind().contains("guard") || kid.kind().contains("where") || kid.kind().contains("if_clause"));
            (precise && !guarded).then(|| format!("case {pattern}"))
        }
        _ if in_list => {
            let named = node.child(1).is_some_and(|k| matches!(&p.text[k.byte_range()], b":" | b"=>" | b"="));
            Some(if named {
                let first = node.child(0).map_or(0..0, |k| k.byte_range());
                format!("key {}", p.flat(first))
            } else {
                flat_text_key(p, p.range(node))
            })
        }
        _ => None,
    }
}

/// Key for an unnamed list element. Short elements keep their normalized text verbatim; longer
/// ones stream into a deterministic 128-bit hash so nested containers never copy O(depth * N).
fn flat_text_key(p: &Parsed, range: Range<usize>) -> String {
    const MAX_LITERAL: usize = 128;
    let mut small = String::from("text ");
    let mut hashing = false;
    let mut hashed: Option<Hash> = None;
    let mut buf = [0u8; 4096];
    let mut buf_len = 0usize;
    let feed = |hashed: &mut Option<Hash>, buf: &mut [u8; 4096], buf_len: &mut usize, mut data: &[u8]| {
        while !data.is_empty() {
            let take = (buf.len() - *buf_len).min(data.len());
            buf[*buf_len..*buf_len + take].copy_from_slice(&data[..take]);
            *buf_len += take;
            data = &data[take..];
            if *buf_len == buf.len() {
                *hashed = Some(match *hashed {
                    None => Hash::of_parts(&[b"\x00", &buf[..]]),
                    Some(prev) => Hash::of_parts(&[b"\x00", &prev.0, &buf[..]]),
                });
                *buf_len = 0;
            }
        }
    };
    for_each_flat_piece(&p.text[range], |piece| {
        if !hashing {
            let used = small.len() - 5;
            if used + piece.len() <= MAX_LITERAL {
                small.push_str(piece);
                return true;
            }
            hashing = true;
            feed(&mut hashed, &mut buf, &mut buf_len, &small.as_bytes()[5..]);
        }
        feed(&mut hashed, &mut buf, &mut buf_len, piece.as_bytes());
        true
    });
    if !hashing {
        return small;
    }
    let hash = match hashed {
        None => Hash::of_parts(&[b"\x01", &buf[..buf_len]]),
        Some(prev) => Hash::of_parts(&[b"\x01", &prev.0, &buf[..buf_len]]),
    };
    format!("text #{}", knujia_core::hash::hex(&hash.0[..16]))
}

/// The names that an import takes from one place. In Python they stand in the import itself.
fn import_list<'t>(p: &Parsed, node: Node<'t>) -> Option<Node<'t>> {
    fn find<'t>(p: &Parsed, node: Node<'t>, depth: usize) -> Option<Node<'t>> {
        let mut cursor = node.walk();
        if let Some(list) = node.children(&mut cursor).find(|kid| p.role(*kid) == Role::List) {
            return Some(list);
        }
        if depth >= 4 {
            return None;
        }
        let mut cursor = node.walk();
        node.children(&mut cursor).find_map(|kid| find(p, kid, depth + 1))
    }
    if node.kind() == "import_from_statement" { Some(node) } else { find(p, node, 0) }
}

/// Makes keys unique in their row. Functions with one name are told apart by their signatures, unless
/// there are as many everywhere: then the second is the second.
fn tell_apart(versions: [&Parsed; 3], rows: &mut [Row; 3]) {
    for last in [false, true] {
        let mut dups: HashSet<String> = HashSet::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for row in rows.iter() {
            seen.clear();
            for key in row.units.iter().filter_map(|u| u.key.as_deref()) {
                if !seen.insert(key) && !dups.contains(key) {
                    dups.insert(key.to_string());
                }
            }
        }
        if dups.is_empty() {
            return;
        }
        let mut places: HashMap<String, [Vec<usize>; 3]> = dups.into_iter().map(|key| (key, Default::default())).collect();
        for (side, row) in rows.iter().enumerate() {
            for (n, unit) in row.units.iter().enumerate() {
                if let Some(key) = unit.key.as_deref()
                    && let Some(slots) = places.get_mut(key)
                {
                    slots[side].push(n);
                }
            }
        }
        let mut renamed = false;
        for (key, places) in &places {
            // Nothing tells equal elements of a list apart but their places.
            if key.starts_with("text ") {
                for (row, places) in rows.iter_mut().zip(places) {
                    places.iter().for_each(|n| (row.units[*n].key, row.units[*n].free) = (None, false));
                }
                continue;
            }
            let count = last || places[0].len() == places[1].len() && places[0].len() == places[2].len();
            for ((row, p), places) in rows.iter_mut().zip(versions).zip(places) {
                for (nth, n) in places.iter().enumerate() {
                    let unit = &mut row.units[*n];
                    unit.key = match unit.free {
                        false => None,
                        true if count => {
                            renamed = true;
                            Some(format!("{key} #{nth}"))
                        }
                        true => {
                            renamed = true;
                            let end = p.body(unit.node).map_or(unit.node.end_byte(), |body| body.start_byte());
                            Some(format!("{key} {}", p.flat(unit.node.start_byte()..end)))
                        }
                    };
                }
            }
        }
        if !renamed {
            return;
        }
    }
}

/// For each unit of the base, where it is in the other version.
fn pair(b_p: &Parsed, b: &Row, s_p: &Parsed, s: &Row) -> Vec<Option<usize>> {
    fn names<'r>(p: &'r Parsed, row: &'r Row) -> Vec<(bool, &'r [u8])> {
        row.units.iter().map(|u| u.key.as_ref().map_or_else(|| (false, p.text(&u.range)), |key| (true, key.as_bytes()))).collect()
    }
    let (b_names, s_names) = (names(b_p, b), names(s_p, s));
    let mut pairs = vec![None; b.units.len()];
    let mut taken = vec![false; s.units.len()];
    let (mut at_b, mut at_s) = (0, 0);
    let mut all = hunks(&b_names, &s_names);
    // The end is like a last change.
    all.push(Hunk { a: b.units.len()..b.units.len(), b: s.units.len()..s.units.len() });
    for hunk in &all {
        for (b, s) in (at_b..hunk.a.start).zip(at_s..) {
            (pairs[b], taken[s]) = (Some(s), true);
        }
        (at_b, at_s) = (hunk.a.end, hunk.b.end);
    }
    // What has a name can have moved.
    let places: HashMap<&[u8], usize> = s.units.iter().enumerate().filter(|(i, u)| u.free && !taken[*i]).filter_map(|(i, u)| Some((u.key.as_ref()?.as_bytes(), i))).collect();
    for (i, unit) in b.units.iter().enumerate().filter(|(_, u)| u.free) {
        if pairs[i].is_none() && let Some(to) = unit.key.as_ref().and_then(|key| places.get(key.as_bytes())) {
            (pairs[i], taken[*to]) = (Some(*to), true);
        }
    }
    // What stands in the same place as before, and is the same kind of thing, is what it became.
    for hunk in &all {
        let same = |(i, j): (usize, usize)| {
            let (old, new) = (&b.units[i], &s.units[j]);
            pairs[i].is_none() && !taken[j] && old.node.kind_id() == new.node.kind_id()
                && old.key.is_none() && new.key.is_none()
        };
        // If there are more or fewer now, only a comment at the top still is one: the one about the file.
        let is_top = |(i, j): &(usize, usize)| *i == 0 && *j == 0 && b_p.role(b.units[0].node) == Role::Comment;
        let all: Vec<_> = hunk.a.clone().zip(hunk.b.clone()).filter(|at| hunk.a.len() == hunk.b.len() || is_top(at)).collect();
        if all.iter().copied().all(same) {
            all.into_iter().for_each(|(i, j)| pairs[i] = Some(j));
        }
    }
    pairs
}
