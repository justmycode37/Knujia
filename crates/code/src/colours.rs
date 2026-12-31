//! What the parts of a text are, for people who read it: a comment, a word of the language, a string.

use crate::languages::Role;
use crate::tree::{leaves, parse};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Comment,
    /// A string, or a number.
    Value,
    /// A word that belongs to the language: `fn`, `return`.
    Word,
    /// The name of something, where it is made.
    Name,
}

/// The parts that have a colour, from first to last. An unknown language has none.
pub fn colours(path: &str, text: &[u8]) -> Vec<(Range<usize>, Colour)> {
    let Some(parsed) = parse(path, text) else { return vec![] };
    let mut all: Vec<(Range<usize>, Colour)> = vec![];
    let mut before = 0;
    leaves(parsed.tree.root_node(), |node, parent| {
        // Some languages have only the `//` of a comment as a leaf.
        let whole = parent.filter(|p| p.kind().contains("comment")).unwrap_or(node);
        let range = whole.byte_range();
        let nothing_between = all.last().is_some_and(|(last, _)| last.end >= before);
        before = range.end;
        let is = |what: &[&str]| [Some(node), parent].into_iter().flatten().any(|n| what.iter().any(|w| n.kind().contains(w)));
        let is_word = || !node.is_named() && node.kind().starts_with(|c: char| c.is_ascii_alphabetic());
        let is_name = || parent.is_some_and(|p| matches!(parsed.role(p), Role::Item(_)) && p.child_by_field_name("name") == Some(node));
        let colour = match () {
            () if is(&["comment"]) => Colour::Comment,
            // Code inside of a string, as in `${next()}`, and what YAML says without quotes.
            () if is(&["interpolation", "substitution", "expansion", "plain_scalar"]) => return,
            () if is_name() => Colour::Name,
            () if is_word() => Colour::Word,
            () if is(&["string", "heredoc", "char_literal", "character_literal", "rune_literal", "scalar"]) || is_number(node.kind()) => Colour::Value,
            () => return,
        };
        // What belongs together is one part, with what no leaf stands for: spaces, or the inside of a string.
        match all.last_mut() {
            Some((last, same)) if *same == colour && nothing_between => last.end = range.end.max(last.end),
            _ if !range.is_empty() => all.push((range, colour)),
            _ => {}
        }
    });
    all
}

fn is_number(kind: &str) -> bool {
    ["integer", "float", "number", "int_literal", "decimal"].iter().any(|word| kind.contains(word)) && !kind.contains("type")
}
