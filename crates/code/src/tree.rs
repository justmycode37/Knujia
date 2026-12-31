//! Syntax trees, and the few questions the rest of the crate has about their nodes.

use crate::Kind;
use crate::languages::{Language, Role, language};
use std::cell::RefCell;
use std::ops::{ControlFlow, Range};
use std::time::Duration;
use tree_sitter::{Node, ParseOptions, Parser, Tree};

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// Over this, a file is data or generated, and nobody wants to hear about its functions.
const MAX_TEXT: usize = 1 << 20;
/// How deep anything here looks into nested code. No person or agent writes such code.
pub const MAX_DEPTH: usize = 200;

pub struct Parsed<'a> {
    pub language: &'static Language,
    pub text: &'a [u8],
    pub tree: Tree,
    /// Where each line begins.
    starts: Vec<usize>,
}

/// `None` if the language isn't known, or the text is too long or too strange to be read in time.
pub fn parse<'a>(path: &str, text: &'a [u8]) -> Option<Parsed<'a>> {
    let language = language(path).filter(|_| text.len() <= MAX_TEXT)?;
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
    let tree = PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&language.grammar).ok()?;
        parser.parse_with_options(&mut |at, _| text.get(at..).unwrap_or_default(), None, Some(ParseOptions::new().progress_callback(&mut watch)))
    })?;
    let starts = std::iter::once(0).chain(text.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i + 1)).collect();
    Some(Parsed { language, text, tree, starts })
}

fn thread_time() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec.try_into().unwrap_or(0), time.tv_nsec.try_into().unwrap_or(0))
}

pub fn children(node: Node) -> Vec<Node> {
    node.children(&mut node.walk()).collect()
}

/// Some grammars have only the quotes of a string as its children, so what is in it would be missed.
fn is_whole(node: Node) -> bool {
    match node.kind() {
        "double_quote_scalar" | "single_quote_scalar" | "block_scalar" | "raw_string_literal" => true,
        "string" => node.children(&mut node.walk()).all(|kid| !kid.is_named() || kid.kind() == "escape_sequence"),
        _ => false,
    }
}

/// Calls `see` for every node without children, from first to last, with its parent.
pub fn leaves<'t>(root: Node<'t>, mut see: impl FnMut(Node<'t>, Option<Node<'t>>)) {
    let mut cursor = root.walk();
    let mut above = vec![];
    loop {
        let node = cursor.node();
        if !is_whole(node) && cursor.goto_first_child() {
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

impl<'a> Parsed<'a> {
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
        self.str(range).split_whitespace().collect::<Vec<_>>().join(" ")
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
            let kids = children(at);
            let field = ["name", "declarator", "left", "key", "property", "pattern"].iter().find_map(|f| at.child_by_field_name(f));
            let inner = field.or_else(|| {
                kids.iter().copied().find(|k| {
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
                let kids = children(node);
                let key = kids.iter().find(|k| k.kind().ends_with("_key"))?;
                let first = kids.iter().find(|k| k.kind() == "pair").and_then(|pair| children(*pair).pop()).filter(|value| value.kind() == "string");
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
        if let Some(body) = children(node).into_iter().find(holds) {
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
            inner.child_by_field_name("body").or_else(|| children(inner).into_iter().find(holds)).or_else(|| if inner.kind().ends_with("declarator") { self.body(inner) } else { None })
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
            ("a.toml", "a = \"1\"\nb = '2'\nc = \"\"\"3\n4\"\"\"\nd = \"\"\n"),
            ("a.json", "{\"a\": \"1\"}"),
            ("a.yaml", "a: \"1\"\nb: '2'\nc: d e\nf: |\n  g\n"),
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
            ("a.cs", "class A { string a = \"1\" + @\"2\" + $\"3{b}\"; }\n"),
            ("a.kt", "val a = \"1$b\" + \"\"\"2\"\"\"\n"),
            ("a.swift", "let a = \"1\\(b)2\"\n"),
            ("a.rb", "a = \"1#{b}\" + '2' + :c.to_s\n"),
            ("a.php", "<?php $a = \"1$b\" . '2';\n"),
            ("a.sh", "a=\"1$b\"; c='2'; echo d-e\n"),
        ] {
            let parsed = parse(path, text.as_bytes()).unwrap();
            let mut read = String::new();
            leaves(parsed.tree.root_node(), |leaf, _| read += &parsed.str(leaf.byte_range()));
            let bare = |text: &str| text.split_whitespace().collect::<String>();
            assert_eq!(bare(&read), bare(text), "{path}");
        }
    }
}
