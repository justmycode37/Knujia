//! Merges three versions of a file by meaning.
//!
//! A node of the syntax tree is a row of units: a function with its comment, a field, a statement, a
//! bracket. Units are matched between the versions, by their names where they have any, so it doesn't
//! matter where they stand. What only one side changed is taken from there. What both changed is
//! merged the same way, one level deeper. Where units don't depend on their neighbours (functions,
//! imports, fields, the elements of a list), both sides can add to the same place.
//!
//! Units carry the space in front of them, so what comes out looks like what somebody wrote.

use crate::Kind;
use crate::languages::Role;
use crate::tree::{MAX_DEPTH, Parsed, children, leaves, parse};
use knujia_core::diff::{hunks, lines};
use knujia_core::merge::{Labels, merge_text};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::Node;

pub fn merge(path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
    let (b, y, t) = (parse(path, base)?, parse(path, yours)?, parse(path, trunk)?);
    let merger = Merger { b: &b, y: &y, t: &t, inline: RefCell::default(), disagree: Cell::default() };
    let root = |p: &'_ Parsed| 0..p.text.len();
    let out = merger.node([b.tree.root_node(), y.tree.root_node(), t.tree.root_node()], [root(&b), root(&y), root(&t)], true, 0)?;
    // Some grammars can't read everything that is right, above all in C with its macros. So it's enough
    // that nothing got worse.
    let result = parse(path, &out)?;
    let whole = errors(&result) <= errors(&b).min(errors(&y)).min(errors(&t));
    let twice = imported_twice(&result);
    let clear = twice.is_empty() || twice.is_subset(&(&imported_twice(&y) | &imported_twice(&t)));
    (whole && clear && merger.keeps_all(&out)).then_some(out)
}

/// Names that two imports in one place both bring in. `use a::{B, C}` and `use a::B` each make sense
/// alone, and so do `B` from here and `B` from there.
fn imported_twice<'a>(p: &Parsed<'a>) -> HashSet<&'a [u8]> {
    let (mut seen, mut twice) = (HashSet::new(), HashSet::new());
    let mut within = |import: Node| {
        let place = import.parent().map(|n| n.id());
        let mut last: Option<&[u8]> = None;
        let mut see = |next: &'a [u8]| {
            let name = last.replace(next).filter(|name| is_word(name) && *name != b"self" && *name != b"_");
            if let Some(name) = name.filter(|_| matches!(next, b"," | b"}" | b")" | b";" | b"from" | b""))
                && !seen.insert((place, name))
            {
                twice.insert(name);
            }
        };
        leaves(import, |leaf, _| see(&p.text[leaf.byte_range()]));
        see(b"");
    };
    // What C# imports are the names in a namespace, not its own.
    let mut open = vec![(p.tree.root_node(), 0)];
    while let Some((node, depth)) = open.pop() {
        match p.role(node) {
            Role::Import if node.kind() != "using_directive" => within(node),
            _ if depth < MAX_DEPTH => open.extend(children(node).into_iter().map(|kid| (kid, depth + 1))),
            _ => {}
        }
    }
    twice
}

fn is_word(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c >= 0x80)
}

/// The words of a text that say something.
fn words(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|c| !is_word(&[*c])).filter(|word| word.len() > 2 && !word[0].is_ascii_digit())
}

/// What Git would do.
fn by_lines(base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
    let merged = merge_text(base, yours, trunk, &Labels::default());
    merged.regions.is_empty().then_some(merged.text)
}

fn errors(p: &Parsed) -> usize {
    let mut count = 0;
    if p.tree.root_node().has_error() {
        leaves(p.tree.root_node(), |leaf, above| count += usize::from(leaf.is_missing() || leaf.is_error() || above.is_some_and(|a| a.is_error())));
    }
    count
}

struct Merger<'a> {
    b: &'a Parsed<'a>,
    y: &'a Parsed<'a>,
    t: &'a Parsed<'a>,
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
    /// Whether what is in it is free: members, imports, elements.
    opens: bool,
}

/// All children of a node, and the space after the last one.
struct Row<'t> {
    units: Vec<Unit<'t>>,
    tail: Range<usize>,
}

/// Where a unit of the result comes from: its place in each of the three versions.
#[derive(Clone, Copy, Default, Debug)]
struct Place {
    b: Option<usize>,
    y: Option<usize>,
    t: Option<usize>,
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
    /// Merges a node that both sides changed. The ranges are what of the text belongs to it.
    fn node(&self, nodes: [Node; 3], ranges: [Range<usize>; 3], free: bool, depth: usize) -> Option<Vec<u8>> {
        let [b, y, t] = nodes;
        if depth > MAX_DEPTH || b.kind_id() != y.kind_id() || b.kind_id() != t.kind_id() || nodes.iter().any(|n| n.child_count() == 0 || n.is_error()) {
            return None;
        }
        let [rb, ry, rt] = ranges;
        let mut rows = [row(self.b, b, rb.clone(), free)?, row(self.y, y, ry.clone(), free)?, row(self.t, t, rt.clone(), free)?];
        tell_apart([self.b, self.y, self.t], &mut rows);
        let [rows_b, rows_y, rows_t] = &rows;
        if free {
            let mut inline = self.inline.borrow_mut();
            for (side, p, range) in [(0, self.y, &ry), (1, self.t, &rt)] {
                let (first, last) = (p.line(range.start), p.line(range.end));
                if first == last || matches!(p.role(y), Role::List | Role::Import) {
                    inline[side].extend(first..=last);
                }
            }
        }
        let y_pairs = pair(self.b, rows_b, self.y, rows_y);
        let t_pairs = pair(self.b, rows_b, self.t, rows_t);
        let order = self.order(&rows, &y_pairs, &t_pairs)?;
        if self.says_twice(&rows, &order) || self.became_another(&rows, &order) || matches!(self.b.role(b), Role::List | Role::Import) && self.one_in_two_versions(&rows, &order, &rb) {
            self.disagree.set(true);
            return None;
        }
        self.write(&rows, &order, depth)
    }

    /// Which units the result has, and in which order.
    fn order(&self, rows: &[Row; 3], y_pairs: &[Option<usize>], t_pairs: &[Option<usize>]) -> Option<Vec<Place>> {
        let [b, y, t] = rows;
        // Gone on one side: fine if the other left it as it was.
        for (i, unit) in b.units.iter().enumerate() {
            let was = self.b.text(&unit.range);
            match (y_pairs[i], t_pairs[i]) {
                (None, Some(n)) if self.t.text(&t.units[n].range) != was => return None,
                (Some(n), None) if self.y.text(&y.units[n].range) != was => return None,
                _ => {}
            }
        }
        // One side gives the order, and what the other has added is put in. If only you moved things,
        // that is you.
        let (yours, trunk) = (Side::new(self.y, y, y_pairs), Side::new(self.t, t, t_pairs));
        let moved = |side: &Side| !side.back.iter().flatten().is_sorted();
        let you_lead = moved(&yours);
        if you_lead && moved(&trunk) {
            return None;
        }
        let (lead, other) = if you_lead { (yours, trunk) } else { (trunk, yours) };
        let place = |b: Option<usize>, l: Option<usize>, o: Option<usize>| if you_lead { Place { b, y: l, t: o } } else { Place { b, y: o, t: l } };

        // What both added is there once.
        let mut both = [vec![None; lead.back.len()], vec![None; other.back.len()]];
        let mut same = |l: usize, o: usize| (both[0][l], both[1][o]) = (Some(o), Some(l));
        let added: HashMap<&str, usize> = lead.added().filter_map(|l| Some((lead.units[l].key.as_deref()?, l))).collect();
        let names: HashSet<&str> = added.keys().map(|key| name_of(key)).collect();
        for o in other.added().filter(|o| other.units[*o].free) {
            let key = other.units[o].key.as_deref().unwrap_or_default();
            match added.get(key) {
                Some(l) if other.text(o) == lead.text(*l) || other.p.role(other.units[o].node) == Role::Import => same(*l, o),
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
        let mut replaced = vec![false; b.units.len()];
        for (side, both) in [(&lead, &lead_both), (&other, &other_both)] {
            for run in side.runs.iter().filter(|run| run.units.clone().any(|n| both[n].is_none())) {
                replaced.get_mut(run.span(b.units.len())).into_iter().flatten().for_each(|r| *r = true);
            }
        }
        if (0..replaced.len()).any(|i| replaced[i] && lead.pairs[i].is_none() && other.pairs[i].is_none()) {
            return None;
        }
        // A statement depends on what is before and after it, so the other side must have left that alone.
        for (side, both, across) in [(&lead, &lead_both, &other), (&other, &other_both, &lead)] {
            for run in side.runs.iter().filter(|run| run.units.clone().any(|n| both[n].is_none() && !side.units[n].free)) {
                let around = across.pairs.get(run.span(b.units.len()))?;
                let from = run.before.and_then(|b| across.pairs[b]).map_or(0, |n| n + 1);
                let to = run.after.and_then(|b| across.pairs[b]).unwrap_or(across.back.len());
                if around.contains(&None) || (from..to).any(|n| across.back[n].is_none() && !across.units[n].free) {
                    return None;
                }
            }
        }

        // The units of the leading side, and after each of them what the other side added there.
        let mut after: HashMap<Option<usize>, Vec<Place>> = HashMap::new();
        let mut anchor = None;
        for o in 0..other.back.len() {
            match other.back[o] {
                Some(b) => anchor = lead.pairs[b].or(anchor),
                None if other_both[o].is_some() => anchor = other_both[o],
                None => after.entry(anchor).or_default().push(place(None, None, Some(o))),
            }
        }
        let mut out = vec![];
        let mut waiting = after.remove(&None).unwrap_or_default();
        for l in 0..lead.back.len() {
            // The lead's own additions in this place come first.
            if lead.back[l].is_some() || !lead.units[l].free {
                out.append(&mut waiting);
            }
            match lead.back[l] {
                // Unless the other side removed it.
                Some(b) => out.extend(other.pairs[b].map(|o| place(Some(b), Some(l), Some(o)))),
                None => out.push(place(None, Some(l), lead_both[l])),
            }
            waiting.append(&mut after.remove(&Some(l)).unwrap_or_default());
        }
        out.append(&mut waiting);
        Some(out)
    }

    /// Whether both wrote the same in different places, so that it would be there twice.
    fn says_twice(&self, rows: &[Row; 3], order: &[Place]) -> bool {
        let mut count: HashMap<&[u8], [usize; 4]> = HashMap::new();
        let mut see = |side: usize, unit: &Unit, column: usize| if unit.node.is_named() { count.entry(self.p(side).text(&unit.range)).or_default()[column] += 1 };
        (0..3).for_each(|side| rows[side].units.iter().for_each(|unit| see(side, unit, side)));
        for from in order {
            let [y, t] = [from.y.map(|n| &rows[1].units[n]), from.t.map(|n| &rows[2].units[n])];
            y.into_iter().for_each(|unit| see(1, unit, 3));
            t.filter(|t| y.is_none_or(|y| self.y.text(&y.range) != self.t.text(&t.range))).into_iter().for_each(|unit| see(2, unit, 3));
        }
        count.values().any(|[b, y, t, out]| y > b && t > b && out > y.max(t))
    }

    /// Whether something that both changed has given its name away: one side has a new thing that has
    /// more of the old lines than what is called like that now. Then the other side's change would
    /// come to the wrong one.
    fn became_another(&self, rows: &[Row; 3], order: &[Place]) -> bool {
        fn telling<'t>(p: &'t Parsed, unit: &Unit) -> impl Iterator<Item = &'t [u8]> {
            lines(&p.text[unit.range.clone()]).into_iter().map(|line| line.trim_ascii()).filter(|line| line.len() > 3)
        }
        let both_changed = |from: &&Place| from.b.is_some() && self.pick(rows, from, |u| u.range.clone()).is_none();
        if !order.iter().any(|from| both_changed(&from)) {
            return false;
        }
        [1, 2].into_iter().any(|side| {
            let at = |from: &Place| if side == 1 { from.y } else { from.t };
            let p = self.p(side);
            // Lines that many have say nothing, and looking at all of them would take forever.
            let mut owners: HashMap<&[u8], Vec<usize>> = HashMap::new();
            for n in order.iter().filter(|from| from.b.is_none()).filter_map(at) {
                for line in telling(p, &rows[side].units[n]) {
                    let owners = owners.entry(line).or_default();
                    if owners.len() < 9 && owners.last() != Some(&n) {
                        owners.push(n);
                    }
                }
            }
            order.iter().filter(both_changed).any(|from| {
                let (Some(b), Some(n)) = (from.b, at(from)) else { return false };
                let now: HashSet<&[u8]> = telling(p, &rows[side].units[n]).collect();
                let (mut here, mut there) = (0, HashMap::new());
                for line in telling(self.b, &rows[0].units[b]) {
                    here += usize::from(now.contains(line));
                    owners.get(line).filter(|owners| owners.len() < 9).into_iter().flatten().for_each(|n| *there.entry(n).or_insert(0) += 1);
                }
                there.into_values().any(|there| there > here)
            })
        })
    }

    /// Whether what one added to a list and what the other added share a word that nobody used there
    /// before. Then they are probably the same thing, said differently.
    fn one_in_two_versions(&self, rows: &[Row; 3], order: &[Place], base: &Range<usize>) -> bool {
        let new = |side: usize, at: fn(&Place) -> Option<usize>| {
            let units = order.iter().filter(|from| from.b.is_none() && (from.y.is_none() || from.t.is_none())).filter_map(at).map(move |n| &rows[side].units[n]);
            units.filter(|unit| unit.key.as_ref().is_some_and(|key| key.starts_with("text "))).flat_map(move |unit| words(self.p(side).text(&unit.range)))
        };
        let yours: HashSet<&[u8]> = new(1, |from| from.y).collect();
        let mut shared = new(2, |from| from.t).filter(|word| yours.contains(word)).peekable();
        shared.peek().is_some() && {
            let known: HashSet<&[u8]> = words(self.b.text(base)).collect();
            shared.any(|word| !known.contains(word))
        }
    }

    fn write(&self, rows: &[Row; 3], order: &[Place], depth: usize) -> Option<Vec<u8>> {
        let [b, y, t] = rows;
        let mut out = vec![];
        // The style of the separators, and whether the last element has one.
        let comma = rows.iter().zip([self.b, self.y, self.t]).flat_map(|(row, p)| row.units.iter().map(move |u| p.text(&u.separator))).find(|s| !s.is_empty()).map(|s| s[s.len() - 1]);
        let last_has = |row: &Row| row.units.iter().rfind(|u| u.is_element()).is_some_and(|u| !u.separator.is_empty());
        let trailing = pick(last_has(b), last_has(y), last_has(t)).unwrap_or(last_has(y));
        let element = |from: &Place| from.any(rows).is_some_and(|(_, u)| u.is_element());
        let last_element = order.iter().rposition(element);
        let each_on_its_line = rows.iter().zip([self.b, self.y, self.t]).any(|(row, p)| row.units.iter().any(Unit::is_element) && row.units.iter().filter(|u| u.is_element()).all(|u| p.text(&u.lead).contains(&b'\n')));
        let mut space_before: Option<Vec<u8>> = None;
        let mut comment_before = false;
        for (i, from) in order.iter().enumerate() {
            let (side, unit) = from.any(rows)?;
            let mut lead = self.lead(rows, from, i)?;
            if element(from) {
                // One element per line stays one element per line.
                match &space_before {
                    Some(space) if from.b.is_none() && !lead.contains(&b'\n') && each_on_its_line => lead = space.clone(),
                    // It was the first in its version, and isn't any more.
                    Some(_) if lead.is_empty() && from.stands_first(rows) => lead = b" ".to_vec(),
                    _ => {}
                }
                space_before = Some(lead.clone());
            }
            if comment_before && !lead.contains(&b'\n') {
                return None;
            }
            out.extend_from_slice(&lead);
            out.extend(self.unit(rows, from, depth)?);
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
                Some(b',') if next.is_none() && Some(i) == last_element && !trailing => {}
                _ => out.extend_from_slice(own),
            }
            let trail = self.pick(rows, from, |u| u.trail.clone())?;
            out.extend_from_slice(trail);
            comment_before = !trail.is_empty() || self.p(side).role(unit.node) == Role::Comment;
        }
        let tail = |p: &'a Parsed, row: &Row| p.text(&row.tail);
        let (b, y, t) = (tail(self.b, b), tail(self.y, y), tail(self.t, t));
        out.extend_from_slice(pick(b, y, t).unwrap_or(y));
        Some(out)
    }

    fn p(&self, side: usize) -> &'a Parsed<'a> {
        [self.b, self.y, self.t][side]
    }

    /// The version of a part of a unit that counts: the changed one.
    fn pick(&self, rows: &[Row; 3], from: &Place, part: fn(&Unit) -> Range<usize>) -> Option<&'a [u8]> {
        let text = |side: usize, at: Option<usize>| at.map(|n| self.p(side).text(&part(&rows[side].units[n])));
        let (b, y, t) = (text(0, from.b), text(1, from.y), text(2, from.t));
        match (b, y, t) {
            (Some(b), Some(y), Some(t)) => pick(b, y, t),
            (None, Some(y), Some(t)) => (y == t).then_some(y),
            (_, y, t) => y.or(t),
        }
    }

    /// The space in front of a unit. Where a file or a block begins there is none, so if something
    /// comes to stand there or goes from there, it takes the space of its neighbour.
    fn lead(&self, rows: &[Row; 3], from: &Place, i: usize) -> Option<Vec<u8>> {
        let first = |side: usize| rows[side].units.first().map(|u| self.p(side).text(&u.lead));
        if i == 0 {
            return first(1).map(Vec::from);
        }
        let of = |side: usize, at: Option<usize>| {
            let units = &rows[side].units;
            match at? {
                0 => units.get(1).map(|u| self.p(side).text(&u.lead)),
                n => Some(self.p(side).text(&units[n].lead)),
            }
        };
        let (b, y, t) = (of(0, from.b), of(1, from.y), of(2, from.t));
        let lead = match (b, y, t) {
            (Some(b), Some(y), Some(t)) => pick(b, y, t).or(Some(y)),
            (_, y, t) => y.or(t),
        };
        Some(lead.unwrap_or(b"\n").to_vec())
    }

    /// One unit with its comments, without its separator.
    fn unit(&self, rows: &[Row; 3], from: &Place, depth: usize) -> Option<Vec<u8>> {
        if let Some(text) = self.pick(rows, from, |u| u.range.clone()) {
            return Some(text.to_vec());
        }
        let (y, t) = (&rows[1].units[from.y?], &rows[2].units[from.t?]);
        let Some(b) = from.b.map(|b| &rows[0].units[b]) else {
            return self.both(y, t);
        };
        // The comments are one part, the thing itself is the other.
        let comments = |p: &'a Parsed, u: &Unit| p.text(&(u.range.start..u.node.start_byte()));
        let (b_says, y_says, t_says) = (comments(self.b, b), comments(self.y, y), comments(self.t, t));
        let mut out = pick(b_says, y_says, t_says).map(Vec::from).or_else(|| by_lines(b_says, y_says, t_says))?;
        let ranges = [self.b.range(b.node), self.y.range(y.node), self.t.range(t.node)];
        let text = pick(self.b.text(&ranges[0]), self.y.text(&ranges[1]), self.t.text(&ranges[2]));
        out.extend(match text {
            Some(text) => text.to_vec(),
            None => {
                let whole = || {
                    let text = by_lines(self.b.text(&ranges[0]), self.y.text(&ranges[1]), self.t.text(&ranges[2]))?;
                    // A line-level merge inside a node (e.g. disjoint tokens or re-indentation)
                    // combines lines from both sides into new lines, so `keeps_all` should not
                    // expect the unmerged originals verbatim.
                    let mut inline = self.inline.borrow_mut();
                    inline[0].extend(self.y.line(ranges[1].start)..=self.y.line(ranges[1].end));
                    inline[1].extend(self.t.line(ranges[2].start)..=self.t.line(ranges[2].end));
                    Some(text)
                };
                self.node([b.node, y.node, t.node], ranges.clone(), b.opens, depth + 1)
                    .or_else(|| if b.opens || self.disagree.get() { None } else { whole() })?
            }
        });
        Some(out)
    }

    /// Two new imports from one place become one with the names of both.
    fn both(&self, y: &Unit, t: &Unit) -> Option<Vec<u8>> {
        let (y_list, t_list) = (import_list(self.y, y.node)?, import_list(self.t, t.node)?);
        let (y_row, t_row) = (row(self.y, y_list, self.y.range(y_list), true)?, row(self.t, t_list, self.t.range(t_list), true)?);
        let there: HashSet<&str> = t_row.units.iter().filter_map(|u| u.key.as_deref()).collect();
        let last = t_row.units.iter().rfind(|u| u.is_element())?;
        let mut out = self.t.text[t.range.start..last.range.end].to_vec();
        for unit in y_row.units.iter().filter(|u| u.is_element() && !there.contains(u.key.as_deref().unwrap_or_default())) {
            out.push(b',');
            let lead = self.t.text(&last.lead);
            out.extend_from_slice(if lead.is_empty() { b" " } else { lead });
            out.extend_from_slice(self.y.text(&unit.range));
        }
        out.extend_from_slice(&self.t.text[last.range.end..t.range.end]);
        let mut inline = self.inline.borrow_mut();
        inline[0].extend(self.y.line(y.range.start)..=self.y.line(y.range.end));
        inline[1].extend(self.t.line(t.range.start)..=self.t.line(t.range.end));
        Some(out)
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
        let (base, out) = (count(self.b.text), count(out));
        [self.y, self.t].iter().zip(&*self.inline.borrow()).all(|(side, inline)| {
            let all = count(side.text);
            lines(side.text).iter().enumerate().all(|(n, line)| {
                let line = bare(line);
                let new = all[line].saturating_sub(base.get(line).copied().unwrap_or(0));
                new == 0 || inline.contains(&(n + 1)) || out.get(line).copied().unwrap_or(0) >= new
            })
        })
    }
}

/// A line without what depends on its neighbours.
fn bare(line: &[u8]) -> &[u8] {
    let line = line.trim_ascii();
    line.strip_suffix(b",").or(line.strip_suffix(b";")).unwrap_or(line)
}

/// The changed one of three versions, if there is only one.
fn pick<T: PartialEq>(base: T, yours: T, trunk: T) -> Option<T> {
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
        [(1, self.y), (2, self.t)].into_iter().filter_map(|(side, at)| Some((side, at?)))
    }

    fn any<'r, 't>(&self, rows: &'r [Row<'t>; 3]) -> Option<(usize, &'r Unit<'t>)> {
        [(1, self.y), (2, self.t), (0, self.b)].into_iter().find_map(|(side, at)| Some((side, &rows[side].units[at?])))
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
    let unit = |node: Node<'t>, start: usize, end: usize, at: usize, key: Option<String>, free: bool, opens: bool| Unit {
        range: start..end, node, separator: end..end, trail: end..end, lead: at..start, key, free, element: free, opens,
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
            if !last.trail.is_empty() {
                last.range.end = last.trail.end;
                last.trail = range.end..range.end;
            }
            last.separator = last.range.end..range.end;
            last.trail = range.end..range.end;
            at = range.end;
            continue;
        }
        let gap = between.iter().filter(|c| **c == b'\n').count() > 1;
        if gap && waiting.iter().all(|(n, _)| p.role(*n) == Role::Comment) {
            alone(&mut units, &mut waiting, &mut at);
        }
        let start = waiting.first().map_or(range.start, |(_, r)| r.start);
        waiting.clear();
        let in_list = matches!(p.role(node), Role::List | Role::Import);
        let key = if free { key(p, kid, in_list) } else { field.map(|f| format!("field {f}")) };
        let kid_free = free && key.is_some();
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
        _ => node.child_count() > 0 && children(node).into_iter().any(|kid| p.role(kid) == Role::Case),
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
            let inside: Vec<String> = children(node).into_iter().filter(|kid| matches!(p.role(*kid), Role::Item(_) | Role::Wrap)).filter_map(|kid| key(p, kid, false)).collect();
            (!inside.is_empty()).then(|| inside.join(" "))
        }
        Role::Space => Some(format!("space {}", p.str(node.byte_range()).lines().next().unwrap_or_default().trim())),
        Role::Case => {
            let pattern = p.flat(children(node).into_iter().find(|kid| kid.is_named())?.byte_range());
            // A pattern that can match what another one means has to stay where it is.
            let precise = pattern.contains(|c: char| c.is_uppercase() || c.is_ascii_digit() || matches!(c, '"' | '\'' | ':' | '.')) && !pattern.contains(" if ") && !pattern.contains("..");
            let guarded = children(node).iter().any(|kid| kid.kind().contains("guard") || kid.kind().contains("where") || kid.kind().contains("if_clause"));
            (precise && !guarded).then(|| format!("case {pattern}"))
        }
        _ if in_list => {
            let kids = children(node);
            let named = kids.get(1).is_some_and(|k| matches!(&p.text[k.byte_range()], b":" | b"=>" | b"="));
            Some(if named { format!("key {}", p.flat(kids[0].byte_range())) } else { format!("text {}", p.flat(p.range(node))) })
        }
        _ => None,
    }
}

/// The names that an import takes from one place. In Python they stand in the import itself.
fn import_list<'t>(p: &Parsed, node: Node<'t>) -> Option<Node<'t>> {
    fn find<'t>(p: &Parsed, node: Node<'t>, depth: usize) -> Option<Node<'t>> {
        let kids = children(node);
        let list = kids.iter().find(|kid| p.role(**kid) == Role::List).copied();
        list.or_else(|| kids.into_iter().filter(|_| depth < 4).find_map(|kid| find(p, kid, depth + 1)))
    }
    if node.kind() == "import_from_statement" { Some(node) } else { find(p, node, 0) }
}

/// Makes keys unique in their row. Functions with one name are told apart by their signatures, unless
/// there are as many everywhere: then the second is the second.
fn tell_apart(versions: [&Parsed; 3], rows: &mut [Row; 3]) {
    for last in [false, true] {
        let mut places: HashMap<String, [Vec<usize>; 3]> = HashMap::new();
        for (side, row) in rows.iter().enumerate() {
            for (n, unit) in row.units.iter().enumerate() {
                if let Some(key) = &unit.key {
                    places.entry(key.clone()).or_default()[side].push(n);
                }
            }
        }
        for (key, places) in places.iter().filter(|(_, places)| places.iter().any(|p| p.len() > 1)) {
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
                        true if count => Some(format!("{key} #{nth}")),
                        true => {
                            let end = p.body(unit.node).map_or(unit.node.end_byte(), |body| body.start_byte());
                            Some(format!("{key} {}", p.flat(unit.node.start_byte()..end)))
                        }
                    };
                }
            }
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
    let all = hunks(&b_names, &s_names);
    for hunk in &all {
        while at_b < hunk.a.start {
            (pairs[at_b], taken[at_s]) = (Some(at_s), true);
            (at_b, at_s) = (at_b + 1, at_s + 1);
        }
        (at_b, at_s) = (hunk.a.end, hunk.b.end);
    }
    while at_b < b.units.len() {
        (pairs[at_b], taken[at_s]) = (Some(at_s), true);
        (at_b, at_s) = (at_b + 1, at_s + 1);
    }
    // What has a name can have moved.
    let places: HashMap<&[u8], usize> = s.units.iter().enumerate().filter(|(i, u)| u.free && !taken[*i]).filter_map(|(i, u)| Some((u.key.as_ref()?.as_bytes(), i))).collect();
    for (i, unit) in b.units.iter().enumerate().filter(|(_, u)| u.free) {
        if pairs[i].is_none() && let Some(to) = unit.key.as_ref().and_then(|key| places.get(key.as_bytes())) {
            (pairs[i], taken[*to]) = (Some(*to), true);
        }
    }
    // What stands in the same place as before, and is the same kind of thing, is what it became.
    for hunk in all.iter().filter(|h| h.a.len() == h.b.len()) {
        let same = |(i, j): (usize, usize)| {
            let (old, new) = (&b.units[i], &s.units[j]);
            let body = |p: &Parsed, u: &Unit| p.body(u.node).map(|body| p.str(p.range(body)));
            pairs[i].is_none() && !taken[j] && old.node.kind_id() == new.node.kind_id()
                // With another name it is only the same if nothing else changed.
                && (old.key.is_none() && new.key.is_none() || matches!(b_p.role(old.node), Role::Item(_)) && body(b_p, old).is_some_and(|text| Some(text) == body(s_p, new)))
        };
        if hunk.a.clone().zip(hunk.b.clone()).all(same) {
            hunk.a.clone().zip(hunk.b.clone()).for_each(|(i, j)| pairs[i] = Some(j));
        }
    }
    pairs
}
