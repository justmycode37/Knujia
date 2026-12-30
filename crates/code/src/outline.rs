//! What is in a file, and what changed in it.

use crate::languages::Role;
use crate::tree::{MAX_DEPTH, Parsed, children, leaves, parse};
use crate::{Change, Kind, Symbol, SymbolChange};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use tree_sitter::Node;

/// A signature is one line. What is longer has to be looked up.
const MAX_SIGNATURE: usize = 240;

pub struct Item<'t> {
    pub symbol: Symbol,
    node: Node<'t>,
    body: Option<Node<'t>>,
    /// The type it is in, as a place in the list.
    parent: Option<usize>,
}

pub fn items<'t>(parsed: &'t Parsed) -> Vec<Item<'t>> {
    let mut walk = Walk { parsed, out: vec![] };
    walk.inside(parsed.tree.root_node(), &Place { prefix: String::new(), parent: None, level: 1, depth: 0 }, None);
    walk.out
}

struct Walk<'t, 'a> {
    parsed: &'t Parsed<'a>,
    out: Vec<Item<'t>>,
}

struct Place {
    /// What the names in here start with.
    prefix: String,
    parent: Option<usize>,
    /// Counts the items around, for languages whose outline has an end.
    level: usize,
    /// Counts the nodes around.
    depth: usize,
}

impl<'t> Walk<'t, '_> {
    /// Finds the items among the children of a node. `outer` is where the text begins that belongs
    /// to the first of them, such as its `export`.
    fn inside(&mut self, node: Node<'t>, place: &Place, outer: Option<(usize, usize)>) {
        if place.depth > MAX_DEPTH {
            return;
        }
        let mut outer = outer;
        // Comments and attributes that stand right before the next item.
        let mut before: Option<(usize, usize)> = None;
        let deeper = Place { prefix: place.prefix.clone(), depth: place.depth + 1, ..*place };
        for kid in children(node) {
            let start = before.or(outer).map_or(kid.start_byte(), |(first, _)| first);
            match self.parsed.role(kid) {
                Role::Comment | Role::Attribute => {
                    // A comment at the end of a line belongs to that line, and one with an empty line behind it to nothing.
                    let text = self.parsed.text;
                    let own_line = !text[kid.start_byte()..].starts_with(b"#!/") && text[..kid.start_byte()].iter().rev().find(|c| !matches!(c, b' ' | b'\t')).is_none_or(|c| *c == b'\n');
                    let first = before.filter(|(_, end)| !gap(text, *end, kid.start_byte())).map_or(kid.start_byte(), |(first, _)| first);
                    before = own_line.then(|| (first, self.parsed.range(kid).end));
                    continue;
                }
                Role::Wrap => self.inside(kid, &deeper, Some((start, outer.map_or(kid.start_byte(), |(_, head)| head)))),
                Role::Space | Role::Members => {
                    // Its own body first, or a node further inside.
                    self.inside(kid, &deeper, None);
                }
                Role::Item(kind) => {
                    let head = outer.map_or(kid.start_byte(), |(_, head)| head);
                    let first = before.filter(|(_, end)| !gap(self.parsed.text, *end, kid.start_byte())).map_or(outer.map_or(kid.start_byte(), |(first, _)| first), |(first, _)| first);
                    self.item(kid, kind, first, head, place);
                }
                _ => {}
            }
            before = None;
            if kid.is_named() {
                outer = None;
            }
        }
    }

    fn item(&mut self, node: Node<'t>, kind: Kind, start: usize, head: usize, place: &Place) {
        let p = self.parsed;
        let kind = p.kind(node, kind);
        if node.kind() == "assignment_expression" && kind != Kind::Function || node.kind() == "declaration" && place.level > p.language.depth {
            return;
        }
        let of = node.child_by_field_name("type").filter(|_| node.kind() == "impl_item").map(|t| bare(&p.flat(t.byte_range())));
        let Some(name) = of.or_else(|| p.name(node)).map(|name| name.replace('.', if kind == Kind::Section { "." } else { "::" })) else { return };
        // A value has nothing to hide: what it is, is what one has to know.
        let body = p.body(node).filter(|_| kind != Kind::Value);
        let end = p.range(node).end;
        let mut prefix = place.prefix.clone();
        // Blocks that add to a type that is somewhere else.
        let extends = node.kind() == "impl_item" || p.text[node.byte_range()].starts_with(b"extension ") || node.child(0).is_some_and(|c| c.kind() == "extension");
        if let Some(receiver) = node.child_by_field_name("receiver") {
            let text = p.flat(receiver.byte_range());
            let of = text.trim_matches(['(', ')']).rsplit([' ', '*']).next().map(bare).unwrap_or_default();
            prefix = format!("{prefix}{of}::");
        }
        let full = format!("{prefix}{name}");
        let comment = head;
        // In `type ( A int; B int )` what goes around is not about one of them.
        let head = if p.text[head..node.start_byte()].contains(&b'(') && !p.text[head..node.start_byte()].starts_with(b"@") { node.start_byte() } else { head };
        let signature = signature(p, node, body, head..end, kind);
        if node.kind() == "impl_item" && node.child_by_field_name("trait").is_none() {
            // A plain `impl Queue` says nothing that its functions don't say.
            return self.members(node, body, format!("{full}::"), place, None);
        }
        let shown = if extends { signature.clone() } else { full.clone() };
        let about = about(&p.str(start..comment.max(start))).or_else(|| docstring(p, body)).unwrap_or_default();
        self.out.push(Item {
            symbol: Symbol { name: shown, kind, lines: p.line(start)..=p.line(end), signature, about },
            node,
            body,
            parent: place.parent,
        });
        let here = self.out.len() - 1;
        if matches!(kind, Kind::Type | Kind::Section) && place.level < p.language.depth {
            self.members(node, body, format!("{full}::"), place, Some(here));
        }
    }

    fn members(&mut self, node: Node<'t>, body: Option<Node<'t>>, prefix: String, place: &Place, parent: Option<usize>) {
        let level = place.level + usize::from(parent.is_some());
        let place = Place { prefix, parent: parent.or(place.parent), level, depth: place.depth + 1 };
        // In TOML and YAML the members are not in a body of their own.
        let holder = body.or_else(|| node.child_by_field_name("value")).unwrap_or(node);
        self.inside(holder, &place, None);
    }
}

fn signature(p: &Parsed, node: Node, body: Option<Node>, whole: Range<usize>, kind: Kind) -> String {
    let start = whole.start;
    let mut text = match body {
        // `type Run interface {`: the word belongs to what comes before.
        Some(body) => p.flat(start..body.child(0).filter(|c| !c.is_named() && p.text[c.start_byte()].is_ascii_alphabetic()).map_or(body.start_byte(), |c| c.end_byte()).max(start)),
        None if kind == Kind::Section => p.str(whole).lines().next().unwrap_or_default().trim().to_string(),
        None if kind == Kind::Function => p.str(whole).split('{').next().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" "),
        None => p.flat(whole),
    };
    while let Some(rest) = ["=>", "{", "=", ":", ";", ",", "->", " end"].iter().find_map(|end| text.strip_suffix(end)) {
        text = rest.trim_end().to_string();
    }
    if node.kind() == "type_definition" && body.is_some() {
        text += " ";
        text += &p.name(node).unwrap_or_default();
    }
    text
}

/// Whether there is an empty line between two places.
fn gap(text: &[u8], from: usize, to: usize) -> bool {
    text[from.min(to)..to].iter().filter(|c| **c == b'\n').count() > 1
}

/// `Queue` for `&mut Queue<T>`.
fn bare(name: &str) -> String {
    let end = name.find(['<', '[']).unwrap_or(name.len());
    name[..end].rsplit([' ', '&', '*', ':']).next().unwrap_or_default().to_string()
}

/// The first sentence of a comment, without what makes it a comment.
fn about(comment: &str) -> Option<String> {
    let mut words = String::new();
    for line in comment.lines() {
        let line = line.trim();
        let line = line.trim_start_matches("<!--").trim_start_matches(['/', '*', '#', '!', '-']).trim_end_matches("*/").trim();
        if line.starts_with(['[', '@']) || line.is_empty() {
            if words.is_empty() { continue } else { break }
        }
        let line = line.trim_start_matches("<summary>").trim_end_matches("</summary>").trim();
        words.push_str(if words.is_empty() { "" } else { " " });
        words.push_str(line);
        if words.len() > MAX_SIGNATURE {
            break;
        }
    }
    let end = words.match_indices(['.', '!', '?']).map(|(i, _)| i + 1).find(|i| words[*i..].starts_with(' ')).unwrap_or(words.len());
    let sentence = cut(words[..end].trim(), MAX_SIGNATURE);
    (!sentence.is_empty()).then_some(sentence)
}

fn docstring(p: &Parsed, body: Option<Node>) -> Option<String> {
    let first = body?.named_child(0).filter(|n| n.kind() == "expression_statement")?;
    let string = first.named_child(0).filter(|n| n.kind() == "string")?;
    about(p.str(string.byte_range()).trim_matches(['"', '\'', 'r']))
}

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let end = (0..=max).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}…", text[..end].trim_end())
}

pub fn outline(path: &str, text: &[u8]) -> Vec<Symbol> {
    if is_markdown(path) {
        return headings(text);
    }
    let Some(parsed) = parse(path, text) else { return vec![] };
    items(&parsed).into_iter().map(|item| Symbol { signature: cut(&item.symbol.signature, MAX_SIGNATURE), ..item.symbol }).collect()
}

fn is_markdown(path: &str) -> bool {
    [".md", ".mdx", ".markdown"].iter().any(|end| path.to_lowercase().ends_with(end))
}

/// A grammar for Markdown would cost more than all of this file.
fn headings(text: &[u8]) -> Vec<Symbol> {
    let text = String::from_utf8_lossy(text);
    let mut found: Vec<(usize, usize, String)> = vec![];
    let mut fence: Option<&str> = None;
    let mut count = 0;
    for (n, line) in text.lines().enumerate() {
        count = n + 1;
        let line = line.trim_end();
        let marker = ["```", "~~~"].into_iter().find(|m| line.trim_start().starts_with(m));
        match (fence, marker) {
            (None, Some(_)) => fence = marker,
            (Some(open), Some(close)) if open == close => fence = None,
            _ => {}
        }
        let level = line.bytes().take_while(|c| *c == b'#').count();
        if fence.is_none() && (1..=6).contains(&level) && line[level..].starts_with(' ') {
            found.push((n + 1, level, line[level..].trim().to_string()));
        }
    }
    let end = |i: usize| found[i + 1..].iter().find(|(_, level, _)| *level <= found[i].1).map_or(count, |(line, ..)| line - 1);
    (0..found.len().min(2000))
        .map(|i| Symbol { name: found[i].2.clone(), kind: Kind::Section, lines: found[i].0..=end(i), signature: format!("{} {}", "#".repeat(found[i].1), found[i].2), about: String::new() })
        .collect()
}

/// What changing means for one item: how it is used, and what is in it.
struct Print {
    signature: u64,
    body: u64,
}

/// Hashes the words of every item, without comments and without the items in it.
fn prints(parsed: &Parsed, items: &[Item]) -> Vec<Print> {
    let mut owners: Vec<(usize, usize, usize)> = items.iter().enumerate().map(|(i, item)| (item.node.start_byte(), item.node.end_byte(), i)).collect();
    owners.sort_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
    let mut hashers: Vec<(DefaultHasher, DefaultHasher)> = items.iter().map(|_| Default::default()).collect();
    let (mut next, mut open): (usize, Vec<usize>) = (0, vec![]);
    leaves(parsed.tree.root_node(), |leaf, above| {
        while next < owners.len() && owners[next].0 <= leaf.start_byte() {
            open.push(next);
            next += 1;
        }
        while open.last().is_some_and(|o| owners[*o].1 <= leaf.start_byte()) {
            open.pop();
        }
        let comment = |n: Node| parsed.role(n) == Role::Comment;
        let text = parsed.text[leaf.byte_range()].trim_ascii();
        // Separators come and go with what stands next to them.
        if text.is_empty() || matches!(text, b"," | b";") || comment(leaf) || above.is_some_and(comment) {
            return;
        }
        if let Some(open) = open.last() {
            let i = owners[*open].2;
            let inside = items[i].body.is_some_and(|b| leaf.start_byte() >= b.start_byte());
            text.hash(if inside { &mut hashers[i].1 } else { &mut hashers[i].0 });
        }
    });
    hashers.into_iter().map(|(a, b)| Print { signature: a.finish(), body: b.finish() }).collect()
}

pub fn changes(path: &str, before: &[u8], after: &[u8]) -> Vec<SymbolChange> {
    if before == after {
        return vec![];
    }
    if is_markdown(path) {
        return changed_headings(before, after);
    }
    let (Some(old), Some(new)) = (parse(path, before), parse(path, after)) else { return vec![] };
    let (old_items, new_items) = (items(&old), items(&new));
    let (old_prints, new_prints) = (prints(&old, &old_items), prints(&new, &new_items));

    // Two things can have one name. Those that are the same are paired first, then the rest in order.
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    old_items.iter().enumerate().for_each(|(i, item)| by_name.entry(&item.symbol.name).or_default().push(i));
    let mut pairs: Vec<Option<usize>> = vec![None; new_items.len()];
    let same = [
        |a: &Print, b: &Print| a.signature == b.signature && a.body == b.body,
        |a: &Print, b: &Print| a.signature == b.signature,
        |_: &Print, _: &Print| true,
    ];
    for same in same {
        for (n, item) in new_items.iter().enumerate().filter(|(n, _)| pairs[*n].is_none()).collect::<Vec<_>>() {
            if let Some(free) = by_name.get_mut(item.symbol.name.as_str())
                && let Some(at) = free.iter().position(|o| same(&old_prints[*o], &new_prints[n]))
            {
                pairs[n] = Some(free.remove(at));
            }
        }
    }

    let mut out = vec![];
    let mut report = |item: &Item, change| out.push(SymbolChange { name: item.symbol.name.clone(), kind: item.symbol.kind, change, lines: item.symbol.lines.clone() });
    for (n, item) in new_items.iter().enumerate() {
        match pairs[n] {
            // What is in a new type goes without saying.
            None if item.parent.is_some_and(|p| pairs[p].is_none()) => {}
            None => report(item, Change::Added { signature: cut(&item.symbol.signature, MAX_SIGNATURE) }),
            Some(o) if old_prints[o].signature != new_prints[n].signature => {
                let (before, after) = (&old_items[o].symbol.signature, &item.symbol.signature);
                let (before, after) = (cut(before, MAX_SIGNATURE), cut(after, MAX_SIGNATURE));
                report(item, if before == after { Change::Body } else { Change::Signature { before, after } });
            }
            Some(o) if old_prints[o].body != new_prints[n].body => report(item, Change::Body),
            Some(_) => {}
        }
    }
    let mut kept = vec![false; old_items.len()];
    pairs.iter().flatten().for_each(|o| kept[*o] = true);
    for (o, item) in old_items.iter().enumerate() {
        if !kept[o] && item.parent.is_none_or(|p| kept[p]) {
            report(item, Change::Removed);
        }
    }
    out
}

fn changed_headings(before: &[u8], after: &[u8]) -> Vec<SymbolChange> {
    let read = |text: &[u8]| -> Vec<(Symbol, Vec<u8>)> {
        let lines = knujia_core::diff::lines(text);
        let list = headings(text);
        // Up to the next heading, whatever its level: a change in there is reported there.
        (0..list.len()).map(|i| (list[i].clone(), lines[*list[i].lines.start()..list.get(i + 1).map_or(lines.len(), |next| next.lines.start() - 1)].concat())).collect()
    };
    let (old, new) = (read(before), read(after));
    let report = |s: &Symbol, change| SymbolChange { name: s.name.clone(), kind: s.kind, change, lines: s.lines.clone() };
    let mut old_by_name: HashMap<&str, &Vec<u8>> = old.iter().map(|(s, text)| (s.name.as_str(), text)).collect();
    let mut out = vec![];
    for (s, text) in &new {
        match old_by_name.remove(s.name.as_str()) {
            None => out.push(report(s, Change::Added { signature: s.signature.clone() })),
            Some(old) if old.trim_ascii() != text.trim_ascii() => out.push(report(s, Change::Body)),
            Some(_) => {}
        }
    }
    out.extend(old.iter().filter(|(s, _)| old_by_name.contains_key(s.name.as_str())).map(|(s, _)| report(s, Change::Removed)));
    out
}
