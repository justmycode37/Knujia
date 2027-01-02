//! What is in a file, and what changed in it.

use crate::languages::{Public, Role};
use crate::tree::{MAX_DEPTH, Parsed, contains_word, find_subslice, flat_bytes, lossy_capped, parse};
use crate::{Change, Kind, Symbol, SymbolChange, last};
use knujia_core::reply::short;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use tree_sitter::Node;

/// A signature is one line. What is longer has to be looked up.
const MAX_SIGNATURE: usize = 240;

/// Names in what has a longer one leave that out. Else every name holds all of those around it, and a
/// small file takes as much room as a thousand others.
const MAX_AROUND: usize = 400;

pub struct Item<'t> {
    pub symbol: Symbol,
    pub node: Node<'t>,
    body: Option<Node<'t>>,
}

/// The parts of an outline item that `meaning` uses, without signatures, docstrings or line numbers.
pub struct MinimalItem<'t> {
    pub name: String,
    pub kind: Kind,
    pub node: Node<'t>,
    pub body: Option<Node<'t>>,
}

pub fn walk<'t>(parsed: &'t Parsed) -> Vec<Item<'t>> {
    let root = parsed.tree.root_node();
    let mut walk = Walk { parsed, exported: exported(parsed, root), out: vec![] };
    walk.inside(root, Place { prefix: "", level: 1, depth: 0, public: true, says: true }, None);
    walk.out
}

/// Collects minimal outline items and all import nodes in a single pass.
pub fn walk_minimal<'t>(parsed: &'t Parsed) -> (Vec<MinimalItem<'t>>, Vec<Node<'t>>) {
    let root = parsed.tree.root_node();
    if parsed.role(root) == Role::Import {
        return (vec![], vec![root]);
    }
    let mut walk = MinimalWalk { parsed, import_scan: import_scan(parsed), items: vec![], imports: vec![] };
    walk.inside(root, Place { prefix: "", level: 1, depth: 0, public: true, says: true }, None, 0);
    (walk.items, walk.imports)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportScan {
    None,
    Word(&'static [u8]),
    All,
}

fn import_scan(p: &Parsed) -> ImportScan {
    let g = &p.language.grammar;
    if p.language.preprocessed {
        return ImportScan::Word(b"include");
    }
    if g.id_for_node_kind("use_declaration", true) != 0 {
        return ImportScan::Word(b"use");
    }
    if g.id_for_node_kind("using_directive", true) != 0 {
        return ImportScan::Word(b"using");
    }
    if g.id_for_node_kind("singleton_method", true) != 0
        || g.id_for_node_kind("namespace_use_declaration", true) != 0
        || g.id_for_node_kind("rule_set", true) != 0
    {
        return ImportScan::All;
    }
    if g.id_for_node_kind("import_from_statement", true) != 0
        || g.id_for_node_kind("import_statement", true) != 0
        || g.id_for_node_kind("import_declaration", true) != 0
        || g.id_for_node_kind("import", true) != 0
    {
        return ImportScan::Word(b"import");
    }
    ImportScan::None
}

struct MinimalWalk<'t, 'a> {
    parsed: &'t Parsed<'a>,
    import_scan: ImportScan,
    items: Vec<MinimalItem<'t>>,
    imports: Vec<Node<'t>>,
}

impl<'t> MinimalWalk<'t, '_> {
    fn inside(&mut self, node: Node<'t>, place: Place<'_>, outer_head: Option<usize>, ast_depth: usize) {
        if place.depth > MAX_DEPTH || node.child_count() == 0 {
            return;
        }
        let mut outer_head = outer_head;
        let deeper = Place { depth: place.depth + 1, ..place };
        let kid_depth = ast_depth + 1;
        let mut cursor = node.walk();
        for kid in node.children(&mut cursor) {
            match self.parsed.role(kid) {
                Role::Comment | Role::Attribute => {
                    if self.parsed.role(kid) == Role::Attribute && kid.child_count() > 0 {
                        self.scan_imports(kid, kid_depth, None);
                    }
                    continue;
                }
                Role::Import => {
                    if kid_depth <= MAX_DEPTH {
                        self.imports.push(kid);
                    }
                }
                Role::Wrap => self.inside(kid, deeper, Some(outer_head.unwrap_or(kid.start_byte())), kid_depth),
                Role::Space | Role::Members => self.inside(kid, deeper, None, kid_depth),
                Role::Item(kind) => {
                    let head = outer_head.unwrap_or(kid.start_byte());
                    self.item(kid, kind, head, place, kid_depth);
                }
                _ if kid.is_named() && kid.child_count() > 0 => self.scan_imports(kid, kid_depth, None),
                _ => {}
            }
            if kid.is_named() {
                outer_head = None;
            }
        }
    }

    fn item(&mut self, node: Node<'t>, kind: Kind, head: usize, place: Place<'_>, node_depth: usize) {
        let p = self.parsed;
        let kind = p.kind(node, kind);
        if node.kind() == "assignment_expression" && kind != Kind::Function || node.kind() == "declaration" && place.level > p.language.depth {
            self.scan_imports(node, node_depth, None);
            return;
        }
        let of = node.child_by_field_name("type").filter(|_| node.kind() == "impl_item").map(|t| bare(&p.flat(t.byte_range())));
        let Some(name) = of.or_else(|| p.name(node)).map(|name| name.replace('.', if kind == Kind::Section { "." } else { "::" })) else {
            self.scan_imports(node, node_depth, None);
            return;
        };
        let body = p.body(node).filter(|_| kind != Kind::Value);
        let extends = node.kind() == "impl_item" || p.text[node.byte_range()].starts_with(b"extension ") || node.child(0).is_some_and(|c| c.kind() == "extension");
        let full = if let Some(receiver) = node.child_by_field_name("receiver") {
            let text = p.flat(receiver.byte_range());
            let of = text.trim_matches(['(', ')']).rsplit([' ', '*']).next().map(bare).unwrap_or_default();
            format!("{}{of}::{name}", place.prefix)
        } else if place.prefix.is_empty() {
            name.clone()
        } else {
            format!("{}{name}", place.prefix)
        };
        if node.kind() == "impl_item" && node.child_by_field_name("trait").is_none() {
            let next_prefix = around(&full, place);
            return self.members(node, body, Place { prefix: &next_prefix, ..place }, node_depth);
        }
        let shown = if extends {
            let end = p.range(node).end;
            let head = if p.text[head..node.start_byte()].contains(&b'(') && !p.text[head..node.start_byte()].starts_with(b"@") { node.start_byte() } else { head };
            signature(p, node, body, head..end, kind, None)
        } else {
            full.clone()
        };
        self.items.push(MinimalItem { name: shown, kind, node, body });
        if matches!(kind, Kind::Type | Kind::Section) && place.level < p.language.depth {
            let next_prefix = around(&full, place);
            self.members(node, body, Place { prefix: &next_prefix, level: place.level + 1, depth: place.depth, public: true, says: true }, node_depth);
        } else {
            self.scan_imports(node, node_depth, None);
        }
    }

    fn members(&mut self, node: Node<'t>, body: Option<Node<'t>>, place: Place<'_>, node_depth: usize) {
        let place = Place { depth: place.depth + 1, ..place };
        let holder = body.or_else(|| node.child_by_field_name("value")).unwrap_or(node);
        if holder.id() == node.id() {
            self.inside(holder, place, None, node_depth);
            return;
        }
        // Scan any sibling parts of `node` outside `holder`, then descend into `holder` once.
        self.scan_imports(node, node_depth, Some(holder.id()));
        let mut holder_depth = node_depth;
        let mut cur = Some(holder);
        while let Some(n) = cur && n.id() != node.id() {
            holder_depth += 1;
            cur = n.parent();
        }
        if self.parsed.role(holder) == Role::Import {
            if holder_depth <= MAX_DEPTH {
                self.imports.push(holder);
            }
        } else {
            self.inside(holder, place, None, holder_depth);
        }
    }

    fn scan_imports(&mut self, root: Node<'t>, start_depth: usize, skip_id: Option<usize>) {
        if start_depth > MAX_DEPTH {
            return;
        }
        match self.import_scan {
            ImportScan::None => return,
            ImportScan::Word(word) if !root.has_error() && !contains_word(&self.parsed.text[root.byte_range()], word) => return,
            _ => {}
        }
        let mut cursor = root.walk();
        let mut depth = start_depth;
        loop {
            let node = cursor.node();
            let skipped = skip_id == Some(node.id());
            if !skipped && self.parsed.role(node) == Role::Import {
                self.imports.push(node);
            } else if !skipped && depth < MAX_DEPTH && node.is_named() && cursor.goto_first_child() {
                depth += 1;
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
                depth -= 1;
            }
        }
    }
}

/// The usage hash of a single item (what one has to know to use it), skipping its body in O(1).
pub fn usage_hash(parsed: &Parsed, node: Node, body: Option<Node>, name: &str) -> u64 {
    let mut hash = NOTHING;
    let bare_name = last(name).as_bytes();
    let comment = |n: Node| parsed.role(n) == Role::Comment;
    let mut cursor = node.walk();
    let mut above: Vec<Node> = Vec::with_capacity(16);
    loop {
        let cur = cursor.node();
        if body.is_some_and(|b| cur.start_byte() >= b.start_byte()) {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return hash;
                }
                above.pop();
            }
            continue;
        }
        if !parsed.language.is_whole(cur) && cursor.goto_first_child() {
            above.push(cur);
            continue;
        }
        let text = parsed.text[cur.byte_range()].trim_ascii();
        let body_brace = matches!(text, b"{" | b"}") && body.is_some_and(|b| cur.start_byte() == b.start_byte() || cur.end_byte() == b.end_byte());
        if !text.is_empty() && !matches!(text, b"," | b";") && !comment(cur) && !above.last().copied().is_some_and(comment) && text != bare_name && !body_brace {
            add(&mut hash, text);
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return hash;
            }
            above.pop();
        }
    }
}

pub fn items<'t>(parsed: &'t Parsed) -> Vec<Item<'t>> {
    let mut out = walk(parsed);
    hash_all(parsed, &mut out, None);
    out
}

/// Extracts both outline symbols and identifier uses from one tree in a single leaf walk.
pub(crate) fn read_parsed(parsed: &Parsed) -> (Vec<Symbol>, HashMap<String, Vec<usize>>) {
    let mut out = walk(parsed);
    let mut uses = HashMap::new();
    hash_all(parsed, &mut out, Some(&mut uses));
    let symbols = out.into_iter().map(|item| item.symbol).collect();
    (symbols, uses)
}

struct Walk<'t, 'a> {
    parsed: &'t Parsed<'a>,
    exported: Option<HashSet<&'t [u8]>>,
    out: Vec<Item<'t>>,
}

/// Names that a script exports in a line of their own. `None` if it doesn't export like that at all.
fn exported<'t>(p: &'t Parsed, root: Node) -> Option<HashSet<&'t [u8]>> {
    let mut names = HashSet::new();
    let mut any = false;
    let mut cursor = root.walk();
    for n in root.children(&mut cursor).filter(|n| n.kind() == "export_statement") {
        any = true;
        if n.child_by_field_name("declaration").is_none() {
            p.leaves(n, |leaf, _| _ = names.insert(&p.text[leaf.byte_range()]));
        }
    }
    any.then_some(names)
}

#[derive(Clone, Copy)]
struct Place<'s> {
    /// What the names in here start with.
    prefix: &'s str,
    /// Counts the items around, for languages whose outline has an end.
    level: usize,
    /// Counts the nodes around.
    depth: usize,
    /// Whether what is around can be used from elsewhere.
    public: bool,
    /// Whether what is in here has to say so itself. The variants of an enum don't.
    says: bool,
}

/// What the names in an item start with.
fn around(full: &str, place: Place<'_>) -> String {
    if full.len() > MAX_AROUND { place.prefix.into() } else { format!("{full}::") }
}

impl<'t> Walk<'t, '_> {
    /// Finds the items among the children of a node. `outer` is where the text begins that belongs
    /// to the first of them, such as its `export`.
    fn inside(&mut self, node: Node<'t>, place: Place<'_>, outer: Option<(usize, usize)>) {
        if place.depth > MAX_DEPTH || node.child_count() == 0 {
            return;
        }
        let mut outer = outer;
        // Comments and attributes that stand right before the next item.
        let mut before: Option<(usize, usize)> = None;
        let deeper = Place { depth: place.depth + 1, ..place };
        let mut cursor = node.walk();
        for kid in node.children(&mut cursor) {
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
                Role::Wrap => self.inside(kid, deeper, Some((start, outer.map_or(kid.start_byte(), |(_, head)| head)))),
                Role::Space | Role::Members => {
                    // Its own body first, or a node further inside.
                    self.inside(kid, deeper, None);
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

    fn item(&mut self, node: Node<'t>, kind: Kind, start: usize, head: usize, place: Place<'_>) {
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
        // Blocks that add to a type that is somewhere else.
        let extends = node.kind() == "impl_item" || p.text[node.byte_range()].starts_with(b"extension ") || node.child(0).is_some_and(|c| c.kind() == "extension");
        let full = if let Some(receiver) = node.child_by_field_name("receiver") {
            let text = p.flat(receiver.byte_range());
            let of = text.trim_matches(['(', ')']).rsplit([' ', '*']).next().map(bare).unwrap_or_default();
            format!("{}{of}::{name}", place.prefix)
        } else if place.prefix.is_empty() {
            name.clone()
        } else {
            format!("{}{name}", place.prefix)
        };
        let comment = head;
        if node.kind() == "impl_item" && node.child_by_field_name("trait").is_none() {
            // A plain `impl Queue` says nothing that its functions don't say.
            let next_prefix = around(&full, place);
            return self.members(node, body, Place { prefix: &next_prefix, ..place });
        }
        // In `type ( A int; B int )` what goes around is not about one of them.
        let head = if p.text[head..node.start_byte()].contains(&b'(') && !p.text[head..node.start_byte()].starts_with(b"@") { node.start_byte() } else { head };
        let cap = (!extends).then_some(MAX_SIGNATURE + 1);
        let signature = signature(p, node, body, head..end, kind, cap);
        let shown = if extends { signature.clone() } else { full.clone() };
        let about = if comment > start { about(&p.str(start..comment)) } else { None }.or_else(|| docstring(p, body)).unwrap_or_default();
        let bare_name = last(&name);
        let public = if cap.is_some() && signature.chars().nth(MAX_SIGNATURE).is_some() && !signature.contains(bare_name) {
            let before = find_subslice(&p.text[head..end], bare_name.as_bytes()).map_or(end, |off| head + off);
            self.public(node, &flat_bytes(&p.text[head..before], None), &name, place)
        } else {
            self.public(node, &signature, &name, place)
        };
        let signature = truncate_short(signature, MAX_SIGNATURE);
        self.out.push(Item {
            symbol: Symbol { name: shown, public, kind, lines: p.line(start)..=p.line(end), signature, about, usage: NOTHING, inside: NOTHING },
            node,
            body,
        });
        if matches!(kind, Kind::Type | Kind::Section) && place.level < p.language.depth {
            let says = matches!(node.kind(), "struct_item" | "union_item" | "mod_item" | "internal_module" | "module");
            let next_prefix = around(&full, place);
            self.members(node, body, Place { prefix: &next_prefix, level: place.level + 1, depth: place.depth, public, says });
        }
    }

    fn public(&self, node: Node, signature: &str, full: &str, place: Place<'_>) -> bool {
        let name = last(full);
        let says = |word: &str| signature.split(name).next().unwrap_or_default().split(|c: char| !c.is_alphanumeric()).any(|w| w == word);
        match self.parsed.language.public {
            Public::With(word) if place.says && !matches!(node.kind(), "impl_item" | "macro_definition") => {
                // `exports.go = …` and `Box.prototype.go = …` add to something that is elsewhere.
                let script = || full.contains("::") || says("declare") || self.exported.as_ref().is_none_or(|names| names.contains(name.as_bytes()));
                says(word) || word == "export" && script()
            }
            Public::With(_) => place.public && !name.starts_with('#') && !says("private"),
            Public::Without(words) => place.public && !words.iter().any(|word| says(word)),
            Public::Capital => name.starts_with(char::is_uppercase),
            Public::NoUnderscore => place.public && (!name.starts_with('_') || name.ends_with("__")),
        }
    }

    fn members(&mut self, node: Node<'t>, body: Option<Node<'t>>, place: Place<'_>) {
        let place = Place { depth: place.depth + 1, ..place };
        // In TOML and YAML the members are not in a body of their own.
        let holder = body.or_else(|| node.child_by_field_name("value")).unwrap_or(node);
        self.inside(holder, place, None);
    }
}

fn is_ws_ascii(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0B' | b'\x0C' | b'\r')
}

fn trim_ws_start(mut bytes: &[u8]) -> &[u8] {
    loop {
        while let Some((&first, rest)) = bytes.split_first() {
            if is_ws_ascii(first) {
                bytes = rest;
            } else {
                break;
            }
        }
        if bytes.first().is_none_or(|&b| b < 0x80) {
            return bytes;
        }
        let end = bytes.len().min(4);
        let trimmed = (1..=end).find_map(|len| {
            let c = std::str::from_utf8(&bytes[..len]).ok()?.chars().next()?;
            (c.len_utf8() == len && c.is_whitespace()).then_some(&bytes[len..])
        });
        match trimmed {
            Some(rest) => bytes = rest,
            None => return bytes,
        }
    }
}

fn trim_ws_end(mut bytes: &[u8]) -> &[u8] {
    loop {
        while let Some((&last, rest)) = bytes.split_last() {
            if is_ws_ascii(last) {
                bytes = rest;
            } else {
                break;
            }
        }
        if bytes.last().is_none_or(|&b| b < 0x80) {
            return bytes;
        }
        let start = bytes.len().saturating_sub(4);
        let trimmed = (start..bytes.len()).find_map(|i| {
            let c = std::str::from_utf8(&bytes[i..]).ok()?.chars().next()?;
            (c.len_utf8() == bytes.len() - i && c.is_whitespace()).then_some(&bytes[..i])
        });
        match trimmed {
            Some(rest) => bytes = rest,
            None => return bytes,
        }
    }
}

/// Strips trailing delimiters from `bytes` in O(N) without copying. When `flat` is true, any run
/// of whitespace before `end` counts as the single space in `" end"`.
fn strip_signature_suffixes(bytes: &[u8], flat: bool) -> &[u8] {
    let mut bytes = trim_ws_end(trim_ws_start(bytes));
    while let Some(&last) = bytes.last() {
        let rest = match last {
            b'{' | b'=' | b':' | b';' | b',' => Some(&bytes[..bytes.len() - 1]),
            b'>' => bytes.strip_suffix(b"=>").or_else(|| bytes.strip_suffix(b"->")),
            b'd' => bytes.strip_suffix(b"end").and_then(|before_end| {
                if flat {
                    let trimmed = trim_ws_end(before_end);
                    (trimmed.len() < before_end.len() && !trimmed.is_empty()).then_some(trimmed)
                } else {
                    before_end.strip_suffix(b" ").map(trim_ws_end).filter(|trimmed| !trimmed.is_empty())
                }
            }),
            _ => None,
        };
        match rest {
            Some(rest) => bytes = trim_ws_end(rest),
            None => break,
        }
    }
    bytes
}

/// Same result as [`short`], truncating in place to avoid cloning short signatures.
fn truncate_short(mut text: String, max: usize) -> String {
    if let Some((at, _)) = text.char_indices().nth(max) {
        let keep = text.char_indices().nth(max.saturating_sub(1)).map_or(at, |(i, _)| i);
        text.truncate(keep);
        text.push('…');
    }
    text
}

fn signature(p: &Parsed, node: Node, body: Option<Node>, whole: Range<usize>, kind: Kind, cap: Option<usize>) -> String {
    let start = whole.start;
    let mut text = match body {
        _ if node.kind() == "table_array_element" => {
            let mut text = p.name(node).unwrap_or_default();
            let mut trimmed = text.as_str();
            while let Some(rest) = ["=>", "{", "=", ":", ";", ",", "->", " end"].iter().find_map(|end| trimmed.strip_suffix(end)) {
                trimmed = rest.trim_end();
            }
            let len = trimmed.len();
            text.truncate(len);
            text
        }
        // `type Run interface {`: the word belongs to what comes before.
        Some(body) => {
            let end = body.child(0).filter(|c| !c.is_named() && p.text[c.start_byte()].is_ascii_alphabetic()).map_or(body.start_byte(), |c| c.end_byte()).max(start);
            flat_bytes(strip_signature_suffixes(&p.text[start..end], true), cap)
        }
        None if kind == Kind::Section => {
            let bytes = &p.text[whole];
            let end = bytes.iter().position(|&b| b == b'\n').unwrap_or(bytes.len());
            lossy_capped(strip_signature_suffixes(&bytes[..end], false), cap)
        }
        None if kind == Kind::Function => {
            let bytes = &p.text[whole];
            let end = bytes.iter().position(|&b| b == b'{').unwrap_or(bytes.len());
            flat_bytes(strip_signature_suffixes(&bytes[..end], true), cap)
        }
        None => flat_bytes(strip_signature_suffixes(&p.text[whole], true), cap),
    };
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
    let sentence = short(words[..end].trim(), MAX_SIGNATURE);
    (!sentence.is_empty()).then_some(sentence)
}

fn docstring(p: &Parsed, body: Option<Node>) -> Option<String> {
    let first = body?.named_child(0).filter(|n| n.kind() == "expression_statement")?;
    let string = first.named_child(0).filter(|n| n.kind() == "string")?;
    about(p.str(string.byte_range()).trim_matches(['"', '\'', 'r']))
}

/// What is in a file, in its order. What is inside a type comes after it. Nothing from inside a function.
pub fn outline(path: &str, text: &[u8]) -> Vec<Symbol> {
    if is_markdown(path) {
        return headings(text);
    }
    let Some(parsed) = parse(path, text) else { return vec![] };
    items(&parsed).into_iter().map(|item| item.symbol).collect()
}

pub(crate) fn is_markdown(path: &str) -> bool {
    [".md", ".mdx", ".markdown"].iter().any(|end| path.to_lowercase().ends_with(end))
}

/// A grammar for Markdown would cost more than all of this file.
pub(crate) fn headings(text: &[u8]) -> Vec<Symbol> {
    if text.len() > crate::MAX_TEXT {
        return vec![];
    }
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
    let lines: Vec<&str> = text.lines().collect();
    // Up to the next heading, whatever its level: what is in there, is in that.
    let inside = |i: usize| {
        let mut hash = NOTHING;
        lines[found[i].0..found.get(i + 1).map_or(lines.len(), |next| next.0 - 1)].iter().flat_map(|line| line.split_whitespace()).for_each(|word| add(&mut hash, word.as_bytes()));
        hash
    };
    let end = |i: usize| found[i + 1..].iter().find(|(_, level, _)| *level <= found[i].1).map_or(count, |(line, ..)| line - 1);
    (0..found.len().min(2000))
        .map(|i| Symbol { name: found[i].2.clone(), kind: Kind::Section, lines: found[i].0..=end(i), signature: format!("{} {}", "#".repeat(found[i].1), found[i].2), about: String::new(), public: true, usage: NOTHING, inside: inside(i) })
        .collect()
}

/// The hash of no words.
pub const NOTHING: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV: the standard library's hashes may change with every version of Rust.
fn add(hash: &mut u64, word: &[u8]) {
    word.iter().chain(&[0]).for_each(|byte| *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3));
}

/// Hashes the words of every item, without comments and without the items in it. When `uses` is
/// given, collects identifier uses in the same pass.
fn hash_all(parsed: &Parsed, items: &mut [Item], mut uses: Option<&mut HashMap<String, Vec<usize>>>) {
    let mut owners: Vec<(usize, usize, usize)> = items.iter().enumerate().map(|(i, item)| (item.node.start_byte(), item.node.end_byte(), i)).collect();
    owners.sort_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
    let (mut next, mut open): (usize, Vec<usize>) = (0, vec![]);
    parsed.leaves(parsed.tree.root_node(), |leaf, above| {
        if let Some(uses) = uses.as_deref_mut() {
            crate::read::collect(parsed, leaf, above, uses);
        }
        while next < owners.len() && owners[next].0 <= leaf.start_byte() {
            open.push(next);
            next += 1;
        }
        while open.last().is_some_and(|o| owners[*o].1 <= leaf.start_byte()) {
            open.pop();
        }
        let Some(open) = open.last() else { return };
        let comment = |n: Node| parsed.role(n) == Role::Comment;
        let text = parsed.text[leaf.byte_range()].trim_ascii();
        let item = &mut items[owners[*open].2];
        // Separators come and go with what stands next to them.
        if text.is_empty() || matches!(text, b"," | b";") || comment(leaf) || above.is_some_and(comment) || text == last(&item.symbol.name).as_bytes() {
            return;
        }
        let inside = item.body.is_some_and(|b| leaf.start_byte() >= b.start_byte());
        // The brackets around a body say nothing: `{}` is an empty one.
        if matches!(text, b"{" | b"}") && item.body.is_some_and(|b| leaf.start_byte() == b.start_byte() || leaf.end_byte() == b.end_byte()) {
            return;
        }
        add(if inside { &mut item.symbol.inside } else { &mut item.symbol.usage }, text);
    });
}

/// For each symbol, the one it is in.
fn parents(symbols: &[Symbol]) -> Vec<Option<usize>> {
    let mut open: Vec<usize> = vec![];
    let mut out = vec![];
    for (i, s) in symbols.iter().enumerate() {
        // An `impl` is called by all it says, and what is in it by the name of the type.
        let holds = |o: &usize| {
            let o = &symbols[*o];
            o.lines.end() >= s.lines.end() && (o.name.contains(' ') || s.name.strip_prefix(o.name.as_str()).is_some_and(|rest| rest.starts_with("::")))
        };
        while open.last().is_some_and(|o| !holds(o)) {
            open.pop();
        }
        out.push(open.last().copied());
        open.push(i);
    }
    out
}

/// What changed between two versions of a file, by their outlines, in the order of the new one, then
/// what is gone. Comments and formatting don't count, and neither does moving something elsewhere in
/// the file. It costs next to nothing: reading the code for the outline is what takes time, so keep
/// those.
pub fn changes(old: &[Symbol], new: &[Symbol]) -> Vec<SymbolChange> {
    let (old_parents, new_parents) = (parents(old), parents(new));
    // Two things can have one name. Those that are the same are paired first, then the rest in order.
    let mut pairs: Vec<Option<usize>> = vec![None; new.len()];
    let mut kept = vec![false; old.len()];
    let key: [fn(&Symbol) -> (u64, u64); 3] = [|s| (s.usage, s.inside), |s| (s.usage, 0), |_| (0, 0)];
    for key in key {
        let mut free: HashMap<(&str, (u64, u64)), VecDeque<usize>> = HashMap::new();
        old.iter().enumerate().filter(|(o, _)| !kept[*o]).for_each(|(o, s)| free.entry((&s.name, key(s))).or_default().push_back(o));
        if free.is_empty() {
            break;
        }
        for (n, symbol) in new.iter().enumerate() {
            if pairs[n].is_none()
                && let Some(o) = free.get_mut(&(symbol.name.as_str(), key(symbol))).and_then(VecDeque::pop_front)
            {
                (pairs[n], kept[o]) = (Some(o), true);
            }
        }
    }

    let mut out = vec![];
    let mut report = |s: &Symbol, public, change| out.push(SymbolChange { name: s.name.clone(), kind: s.kind, public, change, lines: s.lines.clone() });
    for (n, symbol) in new.iter().enumerate() {
        match pairs[n].map(|o| &old[o]) {
            // What is in a new type goes without saying.
            None if new_parents[n].is_some_and(|p| pairs[p].is_none()) => {}
            None => report(symbol, symbol.public, Change::Added { signature: symbol.signature.clone() }),
            Some(old) if old.usage != symbol.usage => {
                let (before, after) = (old.signature.clone(), symbol.signature.clone());
                report(symbol, old.public || symbol.public, if before == after { Change::Body } else { Change::Signature { before, after } });
            }
            Some(old) if old.inside != symbol.inside => report(symbol, symbol.public, Change::Body),
            Some(_) => {}
        }
    }
    for (o, symbol) in old.iter().enumerate() {
        if !kept[o] && old_parents[o].is_none_or(|p| kept[p]) {
            report(symbol, symbol.public, Change::Removed);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_imports(p: &Parsed) -> Vec<usize> {
        let mut found = vec![];
        let mut cursor = p.tree.root_node().walk();
        let mut depth = 0;
        loop {
            let node = cursor.node();
            if p.role(node) == Role::Import {
                found.push(node.id());
            } else if depth < MAX_DEPTH && cursor.goto_first_child() {
                depth += 1;
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return found;
                }
                depth -= 1;
            }
        }
    }

    #[test]
    fn walk_minimal_and_usage_hash_match_full_walk_for_every_language() {
        let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
        let mut cases: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("queue.") && n != "queue.md"))
            .map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), std::fs::read(&p).unwrap()))
            .collect();
        // Extra cases covering nested imports inside functions, blocks, impls, modules, and case-insensitive grammars.
        cases.extend([
            ("nested.rs".into(), b"use a::A;\nmod m {\n    use b::B;\n    pub fn f() {\n        use c::C;\n        let user = 1;\n    }\n}\nimpl X {\n    fn g() { use d::D; }\n}\n".to_vec()),
            ("nested.py".into(), b"import os\ndef f():\n    import sys\n    if True:\n        from pkg import x\n".to_vec()),
            ("nested.rb".into(), b"require 'json'\nclass A\n  def f\n    require 'set'\n    helper()\n  end\nend\n".to_vec()),
            ("nested.php".into(), b"<?php\nUSE Foo\\Bar;\nfunction f() { return 1; }\n".to_vec()),
            ("nested.css".into(), b"@IMPORT 'a.css';\n.box { color: red; }\n".to_vec()),
            ("nested.c".into(), b"#include <stdio.h>\n#ifdef X\n#include <stdlib.h>\n#endif\nint f(void) { return 0; }\n".to_vec()),
            ("nested.cs".into(), b"using System;\nnamespace N { using System.IO; class C { void M() {} } }\n".to_vec()),
        ]);

        for (path, text) in cases {
            let parsed = parse(&path, &text).expect(&path);
            let full = items(&parsed);
            let (minimal, min_imports) = walk_minimal(&parsed);
            let full_summary: Vec<_> = full.iter().map(|i| (i.symbol.name.as_str(), i.symbol.kind, i.node.id(), i.body.map(|b| b.id()))).collect();
            let min_summary: Vec<_> = minimal.iter().map(|i| (i.name.as_str(), i.kind, i.node.id(), i.body.map(|b| b.id()))).collect();
            assert_eq!(min_summary, full_summary, "{path}: minimal items differ");

            let min_import_ids: Vec<_> = min_imports.iter().map(|n| n.id()).collect();
            assert_eq!(min_import_ids, full_imports(&parsed), "{path}: minimal imports differ");

            for item in full.iter().filter(|i| i.symbol.kind == Kind::Function) {
                assert_eq!(usage_hash(&parsed, item.node, item.body, &item.symbol.name), item.symbol.usage, "{path}: usage_hash for {}", item.symbol.name);
            }
        }
    }
}
