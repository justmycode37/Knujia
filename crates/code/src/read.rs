//! Which names a file uses.

use crate::Use;
use crate::languages::Role;
use crate::tree::{Parsed, leaves, parse};
use std::borrow::Cow;
use std::collections::HashMap;
use tree_sitter::Node;

/// The bare name at `leaf` if it is a reference to something defined elsewhere.
fn used_name<'a>(parsed: &'a Parsed<'a>, leaf: Node, above: Option<Node>) -> Option<Cow<'a, str>> {
    let kind = leaf.kind();
    let named = kind.ends_with("identifier") || matches!(kind, "constant" | "name") || kind == "word" && above.is_some_and(|a| a.kind() == "command_name");
    if !leaf.is_named() || !named {
        return None;
    }
    let bytes = &parsed.text[leaf.byte_range()];
    if matches!(bytes, b"self" | b"this" | b"cls" | b"super" | b"") {
        return None;
    }
    // Where something gets its name, it isn't used.
    let defines = above.is_some_and(|a| {
        let is = |fields: &[&str]| fields.iter().any(|f| a.child_by_field_name(f) == Some(leaf));
        if a.kind().contains("parameter") {
            return !is(&["type", "value", "default_value"]) && !a.kind().contains("type");
        }
        (matches!(parsed.role(a), Role::Item(_)) || a.kind().ends_with("declarator")) && is(&["name", "declarator", "pattern", "left"])
    });
    (!defines).then(|| String::from_utf8_lossy(bytes))
}

/// Records one leaf's use into `out`, keyed by bare name with sorted unique line numbers.
pub(crate) fn collect(parsed: &Parsed, leaf: Node, above: Option<Node>, out: &mut HashMap<String, Vec<usize>>) {
    let Some(name) = used_name(parsed, leaf, above) else { return };
    let line = parsed.line(leaf.start_byte());
    let lines = if let Some(lines) = out.get_mut(&*name) { lines } else { out.entry(name.into_owned()).or_default() };
    if lines.last() != Some(&line) {
        lines.push(line);
    }
}

/// Which names a file uses that something else could define: calls, types and imports. In its order,
/// each name once per line.
pub fn uses(path: &str, text: &[u8]) -> Vec<Use> {
    let Some(parsed) = parse(path, text) else { return vec![] };
    let mut out: Vec<Use> = vec![];
    let mut seen_on_line = 0;
    leaves(parsed.tree.root_node(), |leaf, above| {
        let Some(name) = used_name(&parsed, leaf, above) else { return };
        let line = parsed.line(leaf.start_byte());
        if out.last().is_none_or(|last| last.line != line) {
            seen_on_line = out.len();
        }
        if !out[seen_on_line..].iter().take(200).any(|u| u.name == *name) {
            out.push(Use { name: name.into_owned(), line });
        }
    });
    out
}
