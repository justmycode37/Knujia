//! Which names a file uses.

use crate::Use;
use crate::languages::Role;
use crate::tree::{leaves, parse};

/// Which names a file uses that something else could define: calls, types and imports. In its order,
/// each name once per line.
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
