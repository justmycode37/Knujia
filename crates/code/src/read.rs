//! Reading code closely: which names it uses, where it is broken, whether it keeps a promise.

use crate::languages::Role;
use crate::outline::items;
use crate::tree::{MAX_DEPTH, Parsed, children, leaves, parse};
use crate::{Broken, Kind, Use};
use tree_sitter::Node;

pub fn uses(path: &str, text: &[u8]) -> Vec<Use> {
    let Some(parsed) = parse(path, text) else { return vec![] };
    let mut out: Vec<Use> = vec![];
    let mut seen_on_line = 0;
    leaves(parsed.tree.root_node(), |leaf, above| {
        let kind = leaf.kind();
        let named = kind.ends_with("identifier") || matches!(kind, "constant" | "name") || kind == "word" && above.is_some_and(|a| a.kind() == "command_name");
        if !leaf.is_named() || !named {
            return;
        }
        // Where something gets its name, it isn't used.
        let defines = above.is_some_and(|a| {
            let is = |fields: &[&str]| fields.iter().any(|f| a.child_by_field_name(f) == Some(leaf));
            if a.kind().contains("parameter") {
                return !is(&["type", "value", "default_value"]) && !a.kind().contains("type");
            }
            (matches!(parsed.role(a), Role::Item(_)) || a.kind().ends_with("declarator")) && is(&["name", "declarator", "pattern", "left"])
        });
        let name = parsed.str(leaf.byte_range());
        if defines || matches!(name.as_str(), "self" | "this" | "cls" | "super" | "") {
            return;
        }
        let line = parsed.line(leaf.start_byte());
        if out.last().is_none_or(|last| last.line != line) {
            seen_on_line = out.len();
        }
        if !out[seen_on_line..].iter().take(200).any(|u| u.name == name) {
            out.push(Use { name, line });
        }
    });
    out
}

pub fn broken(path: &str, text: &[u8]) -> Option<Broken> {
    let parsed = parse(path, text)?;
    let root = parsed.tree.root_node();
    // Whoever hasn't run the preprocessor can't say whether C is right. Every other header would be
    // reported.
    if !root.has_error() || parsed.language.preprocessed {
        return None;
    }
    // The parser often notices only at the end of the file that something wasn't closed. Brackets
    // together with indentation tell more.
    unbalanced(&parsed).or_else(|| {
        let mut node = root;
        let mut found = root;
        for _ in 0..MAX_DEPTH {
            let kids = children(node);
            let Some(bad) = kids.into_iter().find(|k| k.is_missing() || k.has_error()) else { break };
            (node, found) = (bad, if bad.is_missing() || bad.is_error() { bad } else { found });
            if bad.is_missing() {
                break;
            }
        }
        let what = if found.is_missing() {
            format!("missing {}", if found.is_named() { found.kind().replace('_', " ") } else { format!("\"{}\"", found.kind()) })
        } else {
            let text = parsed.str(parsed.range(found));
            let first = text.lines().next().unwrap_or_default().trim();
            format!("can't read \"{}\"", first.chars().take(60).collect::<String>())
        };
        Some(Broken { line: parsed.line(found.start_byte()), what })
    })
}

/// The first bracket that nothing closes, or that nothing opened.
fn unbalanced(parsed: &Parsed) -> Option<Broken> {
    let text = parsed.text;
    let indent = |at: usize| {
        let start = text[..at].iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1);
        text[start..at].iter().take_while(|c| matches!(c, b' ' | b'\t')).count()
    };
    let first_on_line = |at: usize| text[..at].iter().rev().find(|c| !matches!(c, b' ' | b'\t')).is_none_or(|c| *c == b'\n');
    let mut open: Vec<(u8, usize)> = vec![];
    let mut suspect: Option<(u8, usize)> = None;
    let mut wrong: Option<Broken> = None;
    let never_closed = |(bracket, at): (u8, usize)| Broken { line: parsed.line(at), what: format!("\"{}\" is never closed", bracket as char) };
    leaves(parsed.tree.root_node(), |leaf, _| {
        let at = leaf.start_byte();
        let bracket = match &text[leaf.byte_range()] {
            [c @ (b'(' | b'[' | b'{')] | [b'$' | b'#', c @ b'{'] | [b'#', c @ b'['] => *c,
            [c @ (b')' | b']' | b'}')] => *c,
            _ => return,
        };
        if wrong.is_some() || leaf.is_missing() {
            return;
        }
        let opened = match bracket { b')' => b'(', b']' => b'[', b'}' => b'{', _ => { open.push((bracket, at)); return } };
        match open.pop() {
            Some((b, from)) if b == opened => {
                // It closes something, but it seems to belong to a bracket further out.
                if suspect.is_none() && first_on_line(at) && indent(at) < indent(from) {
                    suspect = Some((b, from));
                }
            }
            Some(other) => wrong = Some(never_closed(other)),
            None => wrong = Some(Broken { line: parsed.line(at), what: format!("nothing opens this \"{}\"", bracket as char) }),
        }
    });
    wrong.or_else(|| open.first().map(|first| never_closed(suspect.unwrap_or(*first))))
}

/// The words and signs of a code, so that formatting doesn't matter. Commas and semicolons before a
/// closing bracket or at the end are formatting, too.
fn words(text: &str, out: &mut Vec<String>) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let in_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        if c.is_whitespace() {
            continue;
        }
        if matches!(c, ')' | ']' | '}') && out.last().is_some_and(|last| matches!(last.as_str(), "," | ";")) {
            out.pop();
        }
        let mut word = String::from(c);
        while in_word(c) && let Some(next) = chars.next_if(|next| in_word(*next)) {
            word.push(next);
        }
        out.push(word);
    }
}

pub fn holds(path: &str, text: &[u8], promised: &str) -> bool {
    let bare = |text: &str| {
        let mut out = vec![];
        words(text, &mut out);
        out
    };
    let parsed = parse(path, text);
    let mut code = text.to_vec();
    if let Some(parsed) = &parsed {
        let comment = |n: Node| parsed.role(n) == Role::Comment;
        leaves(parsed.tree.root_node(), |leaf, above| {
            if comment(leaf) || above.is_some_and(comment) {
                code[leaf.byte_range()].fill(b' ');
            }
        });
    }
    let have = bare(&String::from_utf8_lossy(&code));
    // What a body is there for is to be written later: `{}`, `{ … }`, `;`, `: ...`.
    let mut want = bare(promised);
    while want.last().is_some_and(|w| matches!(w.as_str(), ";" | "," | "{" | "." | "…" | ":")) || want.ends_with(&["{".into(), "}".into()]) {
        want.pop();
    }
    if want.is_empty() || contains(&have, &want) {
        return !want.is_empty();
    }
    // With a body in the promise, or several things in it: each has to be there with its signature.
    let promised = promised.replace('…', "");
    let (Some(parsed), Some(promise)) = (&parsed, parse(path, promised.as_bytes())) else { return false };
    let there = items(parsed);
    let wanted = items(&promise);
    !promise.tree.root_node().has_error()
        && !wanted.is_empty()
        && wanted.iter().all(|w| {
            let same = |s: &crate::Symbol| s.kind == w.symbol.kind && bare(&s.signature) == bare(&w.symbol.signature);
            // A value is all there is to it. A function can have any body.
            there.iter().any(|t| same(&t.symbol) && (t.symbol.name == w.symbol.name || w.symbol.kind == Kind::Function && t.symbol.name.ends_with(&format!("::{}", w.symbol.name))))
        })
}

/// Whether the words appear in this order, side by side.
fn contains(have: &[String], want: &[String]) -> bool {
    // Knuth, Morris and Pratt: linear, whatever the texts are.
    let mut back = vec![0; want.len()];
    for i in 1..want.len() {
        let mut k = back[i - 1];
        while k > 0 && want[k] != want[i] {
            k = back[k - 1];
        }
        back[i] = if want[k] == want[i] { k + 1 } else { 0 };
    }
    let mut k = 0;
    for (i, word) in have.iter().enumerate() {
        while k > 0 && want[k] != *word {
            k = back[k - 1];
        }
        k = if want[k] == *word { k + 1 } else { 0 };
        if k == want.len() {
            // Something that returns nothing isn't kept by something that returns a value.
            if have.get(i + 1).is_none_or(|next| next != "-" || have.get(i + 2).is_none_or(|next| next != ">")) {
                return true;
            }
            k = back[k - 1];
        }
    }
    false
}
