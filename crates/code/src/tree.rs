//! Syntax trees, and the few questions the rest of the crate has about their nodes.

use crate::languages::{Language, Role, language};
use crate::{Kind, MAX_TEXT};
use knujia_core::Hash;
use knujia_core::kept::Kept;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::{ControlFlow, Range};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tree_sitter::{Node, ParseOptions, Parser, Tree};

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// The tree of a text and where its lines begin, or that it can't be read.
type Read = Option<(Tree, Arc<[usize]>)>;

/// What the last texts were read as, by their language. Many want to know something about the same ones.
static READ: LazyLock<Kept<(usize, Hash), Read>> = LazyLock::new(|| Kept::new(256, 16 << 20));

/// What a tree takes, roughly. Ordinary code takes from half of this to a bit more than it, and very deep
/// code or thousands of long names of heredocs up to five times as much.
fn size(tree: &Tree, starts: &[usize]) -> usize {
    tree.root_node().descendant_count() * 128 + size_of_val(starts)
}

/// Trees have no text, but the names of heredocs, how long each line is, and the hash of it all.
pub fn forget() {
    READ.clear();
}

/// How deep anything here looks into nested code. No person or agent writes such code.
pub const MAX_DEPTH: usize = 200;

pub struct Parsed<'a> {
    pub language: &'static Language,
    pub text: &'a [u8],
    pub tree: Tree,
    /// Where each line begins.
    starts: Arc<[usize]>,
}

/// `None` if the language isn't known, or the text is too long or too strange to be read in time.
pub fn parse<'a>(path: &str, text: &'a [u8]) -> Option<Parsed<'a>> {
    read(path, text, true)
}

/// For a text that nobody asks about again, so that it doesn't take the place of others.
pub fn parse_once<'a>(path: &str, text: &'a [u8]) -> Option<Parsed<'a>> {
    read(path, text, false)
}

/// A text is always read from nothing, and what is kept is the tree of exactly that text. So the same three
/// versions always merge to the same, whoever has read what before. Reading on from the tree of an older
/// version would save a fifth of a busy hub's work, but now and then it gives another tree.
fn read<'a>(path: &str, text: &'a [u8], keep: bool) -> Option<Parsed<'a>> {
    let language = language(path).filter(|_| text.len() <= MAX_TEXT)?;
    let key = (std::ptr::from_ref(language) as usize, Hash::of(text));
    let read = READ.get(&key).unwrap_or_else(|| {
        let read = tree(language, text).map(|tree| {
            let starts = std::iter::once(0).chain(text.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i + 1)).collect();
            (tree, starts)
        });
        // What can't be read takes the longest to find out.
        if keep || read.is_none() {
            READ.put(key, read.clone(), read.as_ref().map_or(64, |(tree, starts)| size(tree, starts)));
        }
        read
    });
    read.map(|(tree, starts)| Parsed { language, text, tree, starts })
}

fn tree(language: &Language, text: &[u8]) -> Option<Tree> {
    // Finding a way through broken text can take far longer than reading good text. The parser
    // reports about every hundred steps, and good code needs less than two steps for a byte. Some
    // grammars look through all of the rest at every step, so time counts, too. It's the time of this
    // thread: on a busy computer the same text has to come out the same.
    let mut left = 500 + text.len() / 16;
    let end = thread_time() + Duration::from_millis(300 + text.len() as u64 / 500);
    let mut watch = |_: &tree_sitter::ParseState| {
        left = left.saturating_sub(1);
        if left == 0 || left.is_multiple_of(16) && thread_time() > end { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    };
    PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&language.grammar).ok()?;
        let tree = parser.parse_with_options(&mut |at, _| text.get(at..).unwrap_or_default(), None, Some(ParseOptions::new().progress_callback(&mut watch)));
        // It would keep what it has so far, to go on with it.
        parser.reset();
        tree
    })
}

fn thread_time() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec.try_into().unwrap_or(0), time.tv_nsec.try_into().unwrap_or(0))
}

/// Finds the first index of `needle` inside `haystack`.
pub(crate) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let Some((&first, _)) = needle.split_first() else { return Some(0) };
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        let off = haystack[i..].iter().position(|&b| b == first)?;
        let at = i + off;
        if haystack[at..].starts_with(needle) {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

/// Whether `haystack` contains `word` not touching an ASCII identifier byte on either side.
pub(crate) fn contains_word(haystack: &[u8], word: &[u8]) -> bool {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut at = 0;
    while let Some(off) = find_subslice(&haystack[at..], word) {
        let pos = at + off;
        let before_ok = pos == 0 || !is_ident(haystack[pos - 1]);
        let after_ok = pos + word.len() == haystack.len() || !is_ident(haystack[pos + word.len()]);
        if before_ok && after_ok {
            return true;
        }
        at = pos + 1;
    }
    false
}

/// Calls `emit` with each non-whitespace piece and single-space separator of `bytes`, stopping
/// early if `emit` returns `false`. Walks in small UTF-8-safe windows so capped callers never scan
/// a whole large slice.
pub(crate) fn for_each_flat_piece(bytes: &[u8], mut emit: impl FnMut(&str) -> bool) {
    let mut started = false;
    let mut space = false;
    let mut pos = 0;
    while pos < bytes.len() {
        let mut end = (pos + 1024).min(bytes.len());
        let mut extra = 0;
        while extra < 3 && end < bytes.len() && (bytes[end] & 0xC0) == 0x80 {
            end += 1;
            extra += 1;
        }
        let slice = &bytes[pos..end];
        pos = end;
        for chunk in slice.utf8_chunks() {
            let valid = chunk.valid();
            if !valid.is_empty() {
                let mut words = valid.split_whitespace().peekable();
                if words.peek().is_none() {
                    if started {
                        space = true;
                    }
                } else {
                    if started && valid.starts_with(char::is_whitespace) {
                        space = true;
                    }
                    for word in words {
                        if space && !emit(" ") {
                            return;
                        }
                        if !emit(word) {
                            return;
                        }
                        started = true;
                        space = true;
                    }
                    if !valid.ends_with(char::is_whitespace) {
                        space = false;
                    }
                }
            }
            if !chunk.invalid().is_empty() {
                if space {
                    if !emit(" ") {
                        return;
                    }
                    space = false;
                }
                if !emit("\u{FFFD}") {
                    return;
                }
                started = true;
            }
        }
    }
}

/// Collapses every run of whitespace into a single space, stopping after `cap` characters if set.
pub(crate) fn flat_bytes(bytes: &[u8], cap: Option<usize>) -> String {
    let limit = cap.unwrap_or(usize::MAX);
    if limit == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(bytes.len().min(limit.saturating_mul(2)).min(256));
    let mut count = 0usize;
    for_each_flat_piece(bytes, |piece| {
        if limit == usize::MAX {
            out.push_str(piece);
            return true;
        }
        let left = limit - count;
        if piece.len() <= left {
            out.push_str(piece);
            count += if piece.is_ascii() { piece.len() } else { piece.chars().count() };
            return count < limit;
        }
        for c in piece.chars() {
            if count >= limit {
                return false;
            }
            out.push(c);
            count += 1;
        }
        count < limit
    });
    out
}

/// Converts `bytes` lossily to UTF-8, stopping after `cap` characters if set without scanning the rest.
pub(crate) fn lossy_capped(bytes: &[u8], cap: Option<usize>) -> String {
    let Some(limit) = cap else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    if limit == 0 {
        return String::new();
    }
    // Every character (valid or invalid maximal subpart) is at most 4 bytes.
    let window = &bytes[..bytes.len().min(limit.saturating_mul(4))];
    let mut out = String::with_capacity(window.len().min(256));
    let mut count = 0usize;
    for chunk in window.utf8_chunks() {
        let valid = chunk.valid();
        if !valid.is_empty() {
            let left = limit - count;
            if valid.len() <= left {
                out.push_str(valid);
                count += if valid.is_ascii() { valid.len() } else { valid.chars().count() };
            } else {
                for c in valid.chars() {
                    if count >= limit {
                        return out;
                    }
                    out.push(c);
                    count += 1;
                }
            }
        }
        if !chunk.invalid().is_empty() {
            if count >= limit {
                return out;
            }
            out.push('\u{FFFD}');
            count += 1;
        }
    }
    out
}

impl<'a> Parsed<'a> {
    /// Calls `see` for every node without children, from first to last, with its parent.
    pub fn leaves<'t>(&self, root: Node<'t>, mut see: impl FnMut(Node<'t>, Option<Node<'t>>)) {
        let mut cursor = root.walk();
        let mut above = Vec::with_capacity(32);
        loop {
            let node = cursor.node();
            if !self.language.is_whole(node) && cursor.goto_first_child() {
                above.push(node);
                continue;
            }
            see(node, above.last().copied());
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
                above.pop();
            }
        }
    }

    /// Visits every leaf whose exact bytes are in `wanted`, skipping subtrees with no raw byte
    /// match. Stops early when `see` returns `ControlFlow::Break(())`.
    pub fn leaves_matching<'t, 'k>(
        &'t self,
        wanted: &[&'k [u8]],
        mut see: impl FnMut(Node<'t>, Option<Node<'t>>, &'k [u8]) -> ControlFlow<()>,
    ) {
        if wanted.is_empty() {
            return;
        }
        let has_empty = wanted.iter().any(|w| w.is_empty());
        let (mut min_len, mut max_len) = (usize::MAX, 0usize);
        for &w in wanted {
            min_len = min_len.min(w.len());
            max_len = max_len.max(w.len());
        }
        // Collect raw match start offsets so untouched subtrees skip in O(1).
        const MAX_HITS: usize = 512;
        let hits: Option<Vec<usize>> = if has_empty || wanted.len() > 16 {
            None
        } else {
            let mut all = Vec::new();
            let mut overflowed = false;
            'collect: for &needle in wanted {
                let mut at = 0;
                while let Some(off) = find_subslice(&self.text[at..], needle) {
                    if all.len() >= MAX_HITS {
                        overflowed = true;
                        break 'collect;
                    }
                    let pos = at + off;
                    all.push(pos);
                    at = pos + 1;
                }
            }
            if overflowed {
                None
            } else if all.is_empty() {
                return;
            } else {
                all.sort_unstable();
                all.dedup();
                Some(all)
            }
        };
        let single = (wanted.len() == 1).then(|| wanted[0]);
        let set: Option<HashSet<&'k [u8]>> = (wanted.len() > 1).then(|| wanted.iter().copied().collect());
        let mut cursor = self.tree.root_node().walk();
        let mut above: Vec<Node<'t>> = Vec::with_capacity(32);
        loop {
            let node = cursor.node();
            if let Some(hits) = &hits {
                let i = hits.partition_point(|&h| h < node.start_byte());
                if i >= hits.len() || hits[i] >= node.end_byte() {
                    while !cursor.goto_next_sibling() {
                        if !cursor.goto_parent() {
                            return;
                        }
                        above.pop();
                    }
                    continue;
                }
            }
            if !self.language.is_whole(node) && cursor.goto_first_child() {
                above.push(node);
                continue;
            }
            let text = &self.text[node.byte_range()];
            if text.len() >= min_len && text.len() <= max_len {
                let matched = match single {
                    Some(s) => (text == s).then_some(s),
                    None => set.as_ref().and_then(|s| s.get(text).copied()),
                };
                if let Some(key) = matched && see(node, above.last().copied(), key).is_break() {
                    return;
                }
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
                above.pop();
            }
        }
    }

    /// What can be read inside of something broken still counts.
    pub fn role(&self, node: Node) -> Role {
        if node.is_error() { Role::Space } else { self.language.role(node) }
    }

    /// The line of a place in the text. Lines count from 1.
    pub fn line(&self, at: usize) -> usize {
        self.starts.partition_point(|start| *start <= at)
    }

    pub fn str(&self, range: Range<usize>) -> String {
        String::from_utf8_lossy(&self.text[range]).into_owned()
    }

    /// The text of a node with every run of spaces as one.
    pub fn flat(&self, range: Range<usize>) -> String {
        flat_bytes(&self.text[range], None)
    }

    /// Some grammars count the line break after a comment or a table as part of it.
    pub fn range(&self, node: Node) -> Range<usize> {
        let range = node.byte_range();
        range.start..range.start + self.text[range].trim_ascii_end().len()
    }

    /// What an item is called, if it has a proper name.
    pub fn name(&self, node: Node) -> Option<String> {
        if let Some(name) = self.nameless(node) {
            return Some(name);
        }
        let mut at = node;
        // A few steps down: from `static int *next(int a)` to `next`, from `const a = 1` to `a`.
        for _ in 0..12 {
            let field = ["name", "declarator", "left", "key", "property", "pattern"].iter().find_map(|f| at.child_by_field_name(f));
            let inner = field.or_else(|| {
                let mut cursor = at.walk();
                at.children(&mut cursor).find(|k| {
                    let kind = k.kind();
                    kind.ends_with("declarator") || kind.ends_with("_key") || kind.ends_with("_element")
                        || matches!(kind, "variable_declaration" | "identifier" | "selectors" | "property_name" | "keyframes_name" | "simple_identifier")
                        || at.kind() == "const_element" && kind == "name"
                })
            });
            match inner {
                Some(inner) if inner.child_count() == 0 || matches!(inner.kind(), "qualified_identifier" | "selectors" | "member_expression" | "dotted_key" | "flow_node" | "destructor_name" | "operator_name") => {
                    at = inner;
                    break;
                }
                Some(inner) => at = inner,
                None if at == node && node.child_count() > 0 => return None,
                None => break,
            }
        }
        let section = matches!(self.role(node), Role::Item(Kind::Section));
        let mut name = self.flat(self.range(at));
        if section && name.len() > 1 && name.starts_with(['"', '\'']) {
            name = name[1..name.len() - 1].to_string();
        }
        let proper = !name.is_empty() && name.len() <= 200 && (section || !name.contains([' ', '(', '[', '{', '"', ',']) || name.starts_with("operator"));
        proper.then_some(name)
    }

    /// Things that are what they are without a name: `init`, a `@media` block, a companion.
    fn nameless(&self, node: Node) -> Option<String> {
        let known = match node.kind() {
            "init_declaration" => "init",
            "deinit_declaration" => "deinit",
            "subscript_declaration" => "subscript",
            "secondary_constructor" => "constructor",
            "companion_object" if node.child_by_field_name("name").is_none() => "Companion",
            "media_statement" | "supports_statement" | "at_rule" | "keyframe_block" => {
                let end = self.body(node).map_or(node.end_byte(), |b| b.start_byte());
                return Some(self.flat(node.start_byte()..end));
            }
            // All of them are a `[[package]]`, and the first line says which one: `package serde`.
            "table_array_element" => {
                let mut cursor = node.walk();
                let mut key = None;
                let mut pair = None;
                for k in node.children(&mut cursor) {
                    if key.is_none() && k.kind().ends_with("_key") {
                        key = Some(k);
                    } else if pair.is_none() && k.kind() == "pair" {
                        pair = Some(k);
                    }
                    if key.is_some() && pair.is_some() {
                        break;
                    }
                }
                let key = key?;
                let first = pair.and_then(|pair| {
                    let mut c = pair.walk();
                    pair.children(&mut c).last()
                }).filter(|value| value.kind() == "string");
                let which = first.map(|value| self.flat(value.byte_range())).filter(|value| value.len() <= 100).unwrap_or_default();
                return Some(format!("{} {}", self.flat(key.byte_range()), which.trim_matches(['"', '\''])).trim_end().into());
            }
            _ => return None,
        };
        Some(known.into())
    }

    /// What an item does or holds, as opposed to what others have to know to use it.
    pub fn body<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        if let Some(body) = node.child_by_field_name("body") {
            return Some(body);
        }
        let holds = |n: &Node| self.role(*n) == Role::Members || matches!(n.kind(), "function_body" | "computed_property" | "accessor_list");
        if let Some(body) = node.children(&mut node.walk()).find(holds) {
            return Some(body);
        }
        // `const go = () => {}`, `type X = {…}`, `type X struct {…}`.
        ["value", "type", "right", "declarator"].iter().filter_map(|f| node.child_by_field_name(f)).find_map(|inner| {
            if holds(&inner) {
                return Some(inner);
            }
            if inner.child_count() == 0 {
                return None;
            }
            inner.child_by_field_name("body").or_else(|| inner.children(&mut inner.walk()).find(holds)).or_else(|| if inner.kind().ends_with("declarator") { self.body(inner) } else { None })
        })
    }

    /// What kind of item this is. A variable that holds a function is one, and so is a
    /// declaration in C if it declares one.
    pub fn kind(&self, node: Node, kind: Kind) -> Kind {
        if kind != Kind::Value {
            return kind;
        }
        let mut at = node;
        for _ in 0..8 {
            if at.kind() == "function_declarator" {
                return Kind::Function;
            }
            let value = ["value", "right"].iter().find_map(|f| at.child_by_field_name(f));
            if value.is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "generator_function" | "function")) {
                return Kind::Function;
            }
            match at.child_by_field_name("declarator") {
                Some(inner) => at = inner,
                None => break,
            }
        }
        kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_is_written_is_missed() {
        for (path, text) in [
            ("b.toml", "\"k\" = 1\n'l'.\"m n\" = 2\n[\"o\"]\n"),
            ("a.toml", "a = \"1\\n2\"\nb = '2'\nc = \"\"\"3\\n4\n5\"\"\"\nd = \"\"\n"),
            ("a.json", "{\"a\": \"1\\n2\"}"),
            ("a.yaml", "a: \"1\\n2\"\nb: '2'\nc: d e\nf: |\n  g\n"),
            ("a.css", "a { b: \"1\"; c: url(d.png) }\n@import '2';\n"),
            ("a.py", "a = \"1\" + f'2{b}3'\n"),
            ("a.js", "a = \"1\" + '2' + `3${b}4` + /5/g\n"),
            ("a.ts", "let a: 'b' = '2'\n"),
            ("a.tsx", "let a = <b c=\"1\">2</b>\n"),
            ("a.go", "package a\nvar b = \"1\" + `2` + '3'\n"),
            ("a.rs", "const A: &str = concat!(\"1\", r#\"2\"#, '3', b\"4\");\n"),
            ("a.c", "#include <b.h>\n#define C \"0\"\nchar *a = \"1\" \"2\"; char b = '3';\n"),
            ("a.cpp", "auto a = R\"(1)\"; auto b = \"2\";\n"),
            ("a.java", "class A { String a = \"1\"; char b = '2'; }\n"),
            ("a.cs", "class A { string a = \"1\\n2\" + @\"3\" + $\"4{b}\"; }\n"),
            ("a.kt", "val a = \"1$b\" + \"\"\"2\"\"\"\n"),
            ("a.swift", "let a = \"1\\(b)2\"\n"),
            ("a.rb", "a = \"1#{b}\" + '2' + :c.to_s\n"),
            ("a.php", "<?php $a = \"1\\n$b\" . '2\\'3';\n"),
            ("a.sh", "a=\"1$b\"; c='2'; echo d-e\n"),
        ] {
            let parsed = parse(path, text.as_bytes()).unwrap();
            let mut read = String::new();
            parsed.leaves(parsed.tree.root_node(), |leaf, _| read += &parsed.str(leaf.byte_range()));
            let bare = |text: &str| text.split_whitespace().collect::<String>();
            assert_eq!(bare(&read), bare(text), "{path}");
        }
    }

    #[test]
    fn what_is_kept_is_what_a_fresh_process_reads() {
        const SEED: u64 = 0x5eed_c0de_2027_0001;
        let samples: &[(&str, &str)] = &[
            ("a.rs", "use std::io;\n\npub struct Foo {\n    pub x: i32,\n}\n\nimpl Foo {\n    pub fn get(&self) -> i32 {\n        self.x + 1\n    }\n    pub fn name(&self) -> &'static str {\n        \"café\"\n    }\n}\n"),
            ("a.ts", "import { a } from './a';\n\nexport interface Box {\n  n: number;\n}\n\nexport function add(x: number, y: number): number {\n  const s = 'äöü';\n  return x + y + s.length;\n}\n"),
            ("a.tsx", "import React from 'react';\n\nexport function View({ name }: { name: string }) {\n  return <div title=\"日本語\"><span>{name}</span></div>;\n}\n"),
            ("a.js", "import { run } from './run.js';\n\nexport class Counter {\n  constructor(n) {\n    this.n = n;\n  }\n  inc() {\n    return this.n + 1;\n  }\n}\n"),
            ("a.py", "import os\n\nclass Box:\n    def __init__(self, x):\n        self.x = x\n\n    def greet(self):\n        # 日本語\n        if self.x > 0:\n            return 'café'\n        return 'none'\n"),
            ("a.go", "package main\n\nimport \"fmt\"\n\ntype Box struct {\n\tN int\n}\n\nfunc (b Box) Show() string {\n\treturn fmt.Sprintf(\"%d ä\", b.N)\n}\n"),
            ("a.java", "import java.util.List;\n\npublic class Box {\n    private int n;\n    public int get() {\n        String s = \"café\";\n        return n + s.length();\n    }\n}\n"),
            ("a.c", "#include <stdio.h>\n\nstruct box { int n; };\n\nstatic int add(int a, int b) {\n    const char *s = \"äöü\";\n    return a + b + s[0];\n}\n"),
            ("a.cpp", include_str!("../tests/samples/queue.cpp")),
            ("a.cs", include_str!("../tests/samples/queue.cs")),
            ("a.rb", "require 'json'\n\nclass Box\n  def initialize(n)\n    @n = n\n  end\n  def show\n    \"äöü #{@n}\"\n  end\nend\n"),
            ("a.php", include_str!("../tests/samples/queue.php")),
            ("a.swift", include_str!("../tests/samples/queue.swift")),
            ("a.kt", include_str!("../tests/samples/queue.kt")),
            ("a.sh", "#!/bin/sh\nNAME=\"äöü\"\n\ngreet() {\n    local x=\"$1\"\n    echo \"$NAME $x\"\n}\ngreet \"ok\"\n"),
            ("a.json", "{\n  \"name\": \"café\",\n  \"items\": [1, 2, 3],\n  \"nested\": {\n    \"ok\": true,\n    \"note\": \"日本語\"\n  }\n}\n"),
            ("a.toml", "[package]\nname = \"knujia\"\nversion = \"0.2.0\"\n\n[[bin]]\nname = \"app\"\nlabel = \"äöü\"\n"),
            ("a.yaml", "name: café\nitems:\n  - one\n  - two\nnested:\n  count: 3\n  note: 日本語\n"),
            ("a.css", "@import \"base.css\";\n\n.card {\n  color: #111;\n  content: \"äöü\";\n}\n\n@media (min-width: 600px) {\n  .card { padding: 8px; }\n}\n"),
        ];
        // Verify we cover every language registered in languages.rs.
        let mut langs: Vec<usize> = samples.iter().map(|(p, _)| std::ptr::from_ref(language(p).expect(p)) as usize).collect();
        langs.sort_unstable();
        langs.dedup();
        assert_eq!(langs.len(), samples.len());

        // Everything that anybody can see of a tree.
        let seen = |tree: &Tree| {
            let (mut all, mut cursor) = (vec![], tree.root_node().walk());
            loop {
                let n = cursor.node();
                all.push((cursor.depth(), cursor.field_id(), n.kind_id(), n.is_named(), n.byte_range(), n.is_missing(), n.is_error()));
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        return all;
                    }
                }
            }
        };

        let mut rng = SEED;
        let mut next = || -> usize {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng as usize
        };
        let inserts: &[&str] = &[
            "// äöü 日本語 🦀",
            "    x = 42;",
            "  \"extra\": \"café\",",
            "pub fn added_fn() { let a = 1; }",
            "{{{ broken syntax ( \"unclosed",
            "    /* unclosed comment",
            "    if true:  # broken",
            "key: value",
            "",
        ];
        for (path, src) in samples {
            for case in 0..6 {
                let crlf = case % 3 == 1;
                let no_nl = case % 4 == 2;
                let eol = if crlf { "\r\n" } else { "\n" };
                let mut base_lines: Vec<String> = src.lines().map(|l| format!("{l}{eol}")).collect();
                if matches!(*path, "a.json" | "a.toml" | "a.yaml" | "a.php" | "a.cs" | "a.cpp" | "a.swift" | "a.kt") {
                    for i in 0..12 {
                        let (at, pad) = match *path {
                            "a.json" => (1, format!("  \"k{i}\": {i},")),
                            "a.toml" => (base_lines.len(), format!("k{i} = {i}")),
                            "a.yaml" => (base_lines.len(), format!("k{i}: {i}")),
                            _ => (base_lines.len().saturating_sub(1), format!("// pad {i} café")),
                        };
                        base_lines.insert(at, format!("{pad}{eol}"));
                    }
                } else {
                    // Repeat body lines (skipping any single-allowed header like `package`).
                    let body: Vec<String> = base_lines.iter().skip(1).cloned().collect();
                    base_lines.extend(body.iter().cloned());
                    base_lines.extend(body);
                }
                if no_nl && let Some(last) = base_lines.last_mut() {
                    *last = last.trim_end_matches(['\r', '\n']).into();
                }
                let base_text: String = base_lines.concat();
                let old = parse(path, base_text.as_bytes()).expect(path);
                assert!(!old.tree.root_node().has_error(), "{path} base sample has syntax error:\n{base_text}");

                let mut edited = base_lines.clone();
                let hunks = 1 + (next() % 3);
                for _ in 0..hunks {
                    let op = next() % 5;
                    if op == 0 && edited.len() > 2 {
                        let at = next() % edited.len();
                        edited.remove(at);
                    } else if op == 1 {
                        let at = next() % (edited.len() + 1);
                        let line = format!("{}{eol}", inserts[next() % inserts.len()]);
                        edited.insert(at, line);
                    } else if op == 2 && !edited.is_empty() {
                        let at = next() % edited.len();
                        edited[at] = format!("{}{eol}", inserts[next() % inserts.len()]);
                    } else if op == 3 && edited.len() > 4 {
                        // Repeat a small block of lines inside the file (triggers error-recovery divergence in Kotlin).
                        let len = 1 + (next() % 6).min(edited.len() - 1);
                        let from = next() % (edited.len() - len + 1);
                        let block: Vec<String> = edited[from..from + len].to_vec();
                        let at = next() % (edited.len() + 1);
                        edited.splice(at..at, block);
                    } else if !edited.is_empty() {
                        let at = next() % edited.len();
                        let s = edited[at].trim_end_matches(['\r', '\n']).to_string();
                        edited[at] = format!("{s} /* 🦀 */{eol}");
                    }
                }
                if next().is_multiple_of(3) && let Some(last) = edited.last_mut() {
                    *last = last.trim_end_matches(['\r', '\n']).into();
                }
                let new_text: String = edited.concat();
                // The second one is kept from the first, as long as nothing else has taken its place.
                let fresh = tree(language(path).unwrap(), new_text.as_bytes()).expect(path);
                for _ in 0..2 {
                    let kept = parse(path, new_text.as_bytes()).expect(path);
                    assert_eq!(seen(&kept.tree), seen(&fresh), "seed={SEED:#x} path={path} case={case}\n--- base ---\n{base_text}\n--- new ---\n{new_text}");
                }
            }
        }
    }

    #[test]
    fn a_text_is_kept_until_it_is_forgotten_also_if_it_cannot_be_read() {
        let (good, bad) = ("pub fn kept_and_forgotten() {}\n", "a<".repeat(10_000));
        let kept = |path: &str, text: &str| READ.get(&(std::ptr::from_ref(language(path).unwrap()) as usize, Hash::of(text.as_bytes()))).map(|read| read.is_some());
        // Other tests read, too, and what is kept is the same for all of them.
        let is_kept = (0..100).any(|_| {
            assert!(parse("a.rs", good.as_bytes()).is_some() && parse_once("a.cpp", bad.as_bytes()).is_none());
            (kept("a.rs", good), kept("a.cpp", &bad)) == (Some(true), Some(false))
        });
        assert!(is_kept);
        forget();
        assert_eq!((kept("a.rs", good), kept("a.cpp", &bad)), (None, None));
        assert!(parse_once("a.rs", good.as_bytes()).is_some() && kept("a.rs", good).is_none());
    }

    #[test]
    fn a_tree_takes_room_by_its_nodes_and_not_by_its_text() {
        // 80 KB of text, but more nodes than may be kept of one.
        let json = format!("[1{}]", ",1".repeat(40_000));
        assert!(parse("a.json", json.as_bytes()).is_some());
        assert!(READ.get(&(std::ptr::from_ref(language("a.json").unwrap()) as usize, Hash::of(json.as_bytes()))).is_none());
    }

    #[test]
    fn says_twice_skips_base_when_nothing_is_repeated() {
        use crate::Meaning;
        use knujia_core::merge::Syntax;

        let bad_base = format!("// unique_says_twice_base\n{}", "a<".repeat(10_000));
        let ok = b"int x = 1;\n";
        let start = thread_time();
        assert!(!Meaning.says_twice("a.cpp", [bad_base.as_bytes(), ok, ok], ok));
        let took = thread_time().saturating_sub(start);
        assert!(took < Duration::from_millis(50), "says_twice parsed base unnecessarily ({took:?})");
    }

    #[test]
    fn flat_bytes_and_lossy_capped_match_lossy_string_across_boundaries() {
        let cases: &[&[u8]] = &[
            b"",
            b"   \t\n\x0b\x0c\r  ",
            b"hello   world\n\tfoo",
            b"foo\xffbar",
            b"foo \xff bar",
            b"  \xff  \xff\xff  ",
            "  café\u{2003}日本語\u{00A0}🦀  ".as_bytes(),
            b"\xe0\xa0 \xf0\x90\x80 x",
        ];
        // Also test multi-byte chars and invalid bytes straddling the 1024-byte window boundary.
        let mut long_utf8 = vec![b'a'; 1022];
        long_utf8.extend_from_slice("é\u{2003}🦀".as_bytes());
        long_utf8.extend_from_slice(&vec![b'b'; 1020]);
        long_utf8.extend_from_slice(b"  \xff\x80\x80  end");
        for bytes in cases.iter().copied().chain(std::iter::once(long_utf8.as_slice())) {
            let expected_lossy = String::from_utf8_lossy(bytes);
            let expected_flat = expected_lossy.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(flat_bytes(bytes, None), expected_flat);
            assert_eq!(lossy_capped(bytes, None), expected_lossy);
            for cap in [0, 1, 2, 5, 16, 240, 1025] {
                assert_eq!(flat_bytes(bytes, Some(cap)), expected_flat.chars().take(cap).collect::<String>(), "flat cap={cap}");
                assert_eq!(lossy_capped(bytes, Some(cap)), expected_lossy.chars().take(cap).collect::<String>(), "lossy cap={cap}");
            }
        }
    }

    #[test]
    fn leaves_matching_matches_full_leaf_walk() {
        let mut src = String::from("fn helper() { let s = \"helper\"; }\n");
        for i in 0..30 {
            src.push_str(&format!("fn f_{i}() {{ helper(); other_{i}(); }}\n"));
        }
        let parsed = parse("a.rs", src.as_bytes()).unwrap();
        let sets: &[&[&[u8]]] = &[
            &[],
            &[b"missing_symbol"],
            &[b"helper"],
            &[b"\"helper\""],
            &[b"helper", b"other_15", b"missing"],
            &[b""],
            &[b"("], // triggers overflow or many hits
        ];
        for wanted in sets {
            let mut expected = vec![];
            parsed.leaves(parsed.tree.root_node(), |leaf, above| {
                let text = &parsed.text[leaf.byte_range()];
                if wanted.contains(&text) {
                    expected.push((leaf.id(), above.map(|n| n.id()), text.to_vec()));
                }
            });
            let mut got = vec![];
            parsed.leaves_matching(wanted, |leaf, above, key| {
                got.push((leaf.id(), above.map(|n| n.id()), key.to_vec()));
                ControlFlow::Continue(())
            });
            assert_eq!(got, expected, "wanted={wanted:?}");
        }
    }
}
