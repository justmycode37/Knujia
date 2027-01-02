//! Which names a file uses.

use crate::Use;
use crate::languages::{
    COMMAND_NAME, DECLARATOR, ITEM, Language, PARAM, PARAM_NON_TYPE, USED_LEAF, WHOLE_ALWAYS, WHOLE_STRING, WORD_LEAF,
};
use crate::tree::{Parsed, parse};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU16;
use tree_sitter::Node;

#[inline]
fn has_any_field<const N: usize>(parent: Node, leaf: Node, fields: [Option<NonZeroU16>; N]) -> bool {
    fields.into_iter().flatten().any(|f| parent.child_by_field_id(f.get()) == Some(leaf))
}

/// Whether `leaf` is the defining site of a parameter, item, or declarator (`above_flags` must have
/// `PARAM_NON_TYPE | ITEM | DECLARATOR`).
#[inline]
fn is_definition(lang: &Language, leaf: Node, above_flags: u16, above: Node, cursor_field: Option<Option<NonZeroU16>>) -> bool {
    if (above_flags & PARAM) != 0 {
        if (above_flags & PARAM_NON_TYPE) == 0 {
            return false;
        }
        if let Some(None) = cursor_field {
            return true;
        }
        return !has_any_field(above, leaf, [lang.f_type, lang.f_value, lang.f_default_value]);
    }
    match cursor_field {
        Some(None) => false,
        Some(Some(fid)) => {
            (Some(fid) == lang.f_name
                || Some(fid) == lang.f_declarator
                || Some(fid) == lang.f_pattern
                || Some(fid) == lang.f_left)
                && above.child_by_field_id(fid.get()) == Some(leaf)
        }
        None => has_any_field(above, leaf, [lang.f_name, lang.f_declarator, lang.f_pattern, lang.f_left]),
    }
}

/// Records one leaf's use into `out`, keyed by bare name with sorted unique line numbers.
pub(crate) fn collect(parsed: &Parsed, leaf: Node, above: Option<Node>, out: &mut HashMap<String, Vec<usize>>) {
    let lang = parsed.language;
    let lf = lang.flags(leaf.kind_id());
    if (lf & (USED_LEAF | WORD_LEAF)) == 0 {
        return;
    }
    let above_flags = above.map_or(0, |a| lang.flags(a.kind_id()));
    if (lf & USED_LEAF) == 0 && (above_flags & COMMAND_NAME) == 0 {
        return;
    }
    let bytes = &parsed.text[leaf.byte_range()];
    if matches!(bytes, b"self" | b"this" | b"cls" | b"super" | b"") {
        return;
    }
    if (above_flags & (PARAM_NON_TYPE | ITEM | DECLARATOR)) != 0
        && let Some(a) = above
        && is_definition(lang, leaf, above_flags, a, None)
    {
        return;
    }
    let name = String::from_utf8_lossy(bytes);
    let line = leaf.start_position().row + 1;
    let lines = if let Some(lines) = out.get_mut(&*name) { lines } else { out.entry(name.into_owned()).or_default() };
    if lines.last() != Some(&line) {
        lines.push(line);
    }
}

/// Which names a file uses that something else could define: calls, types and imports. In its order,
/// each name once per line.
pub fn uses(path: &str, text: &[u8]) -> Vec<Use> {
    let Some(parsed) = parse(path, text) else { return vec![] };
    let lang = parsed.language;
    let mut out: Vec<Use> = Vec::with_capacity((text.len() / 64).min(8_192));
    let mut cur_line = 0usize;
    let mut seen_on_line = 0usize;
    let mut seen_set: HashSet<Cow<'_, str>> = HashSet::new();

    let mut cursor = parsed.tree.root_node().walk();
    let mut above: Vec<(Node<'_>, u16)> = Vec::with_capacity(32);
    let mut parent_flags = 0u16;

    loop {
        let node = cursor.node();
        let flags = lang.flags(node.kind_id());

        if (flags & (WHOLE_ALWAYS | WHOLE_STRING)) == 0 {
            if cursor.goto_first_child() {
                above.push((node, parent_flags));
                parent_flags = flags;
                continue;
            }
        } else if (flags & WHOLE_ALWAYS) != 0 || lang.is_whole_string(node) {
            // Whole literals never match USED_LEAF or WORD_LEAF; skip entire subtree.
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return out;
                }
                if let Some((_, prev_flags)) = above.pop() {
                    parent_flags = prev_flags;
                }
            }
            continue;
        } else if cursor.goto_first_child() {
            above.push((node, parent_flags));
            parent_flags = flags;
            continue;
        }

        if (flags & (USED_LEAF | WORD_LEAF)) != 0
            && ((flags & USED_LEAF) != 0 || (parent_flags & COMMAND_NAME) != 0)
        {
            let bytes = &parsed.text[node.byte_range()];
            if !matches!(bytes, b"self" | b"this" | b"cls" | b"super" | b"")
                && ((parent_flags & (PARAM_NON_TYPE | ITEM | DECLARATOR)) == 0
                    || !above.last().is_some_and(|(a, _)| is_definition(lang, node, parent_flags, *a, Some(cursor.field_id()))))
            {
                let name = String::from_utf8_lossy(bytes);
                let line = node.start_position().row + 1;
                if line != cur_line {
                    cur_line = line;
                    seen_on_line = out.len();
                    if !seen_set.is_empty() {
                        seen_set.clear();
                    }
                }
                if !seen_set.is_empty() {
                    if !seen_set.contains(&*name) {
                        seen_set.insert(name.clone());
                        out.push(Use { name: name.into_owned(), line });
                    }
                } else if !out[seen_on_line..].iter().any(|u| u.name == *name) {
                    out.push(Use { name: name.into_owned(), line });
                    if out.len() - seen_on_line > 16 {
                        seen_set.reserve(32);
                        for u in &out[seen_on_line..] {
                            seen_set.insert(Cow::Owned(u.name.clone()));
                        }
                    }
                }
            }
        }

        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
            if let Some((_, prev_flags)) = above.pop() {
                parent_flags = prev_flags;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::Role;

    /// Verbatim reference copy of original `used_name` for differential testing.
    fn used_name_ref<'a>(parsed: &'a Parsed<'a>, leaf: Node, above: Option<Node>) -> Option<Cow<'a, str>> {
        let kind = leaf.kind();
        let named = kind.ends_with("identifier") || matches!(kind, "constant" | "name") || kind == "word" && above.is_some_and(|a| a.kind() == "command_name");
        if !leaf.is_named() || !named {
            return None;
        }
        let bytes = &parsed.text[leaf.byte_range()];
        if matches!(bytes, b"self" | b"this" | b"cls" | b"super" | b"") {
            return None;
        }
        let defines = above.is_some_and(|a| {
            let is = |fields: &[&str]| fields.iter().any(|f| a.child_by_field_name(f) == Some(leaf));
            if a.kind().contains("parameter") {
                return !is(&["type", "value", "default_value"]) && !a.kind().contains("type");
            }
            (matches!(parsed.role(a), Role::Item(_)) || a.kind().ends_with("declarator")) && is(&["name", "declarator", "pattern", "left"])
        });
        (!defines).then(|| String::from_utf8_lossy(bytes))
    }

    fn uses_reference(path: &str, text: &[u8]) -> Vec<Use> {
        let Some(parsed) = parse(path, text) else { return vec![] };
        let mut out: Vec<Use> = vec![];
        let mut seen_on_line = 0;
        parsed.leaves(parsed.tree.root_node(), |leaf, above| {
            let Some(name) = used_name_ref(&parsed, leaf, above) else { return };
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

    fn collect_reference(path: &str, text: &[u8]) -> HashMap<String, Vec<usize>> {
        let Some(parsed) = parse(path, text) else { return HashMap::new() };
        let mut out: HashMap<String, Vec<usize>> = HashMap::new();
        parsed.leaves(parsed.tree.root_node(), |leaf, above| {
            let Some(name) = used_name_ref(&parsed, leaf, above) else { return };
            let line = parsed.line(leaf.start_byte());
            let lines = if let Some(lines) = out.get_mut(&*name) { lines } else { out.entry(name.into_owned()).or_default() };
            if lines.last() != Some(&line) {
                lines.push(line);
            }
        });
        out
    }

    fn collect_actual(path: &str, text: &[u8]) -> HashMap<String, Vec<usize>> {
        let Some(parsed) = parse(path, text) else { return HashMap::new() };
        let mut out: HashMap<String, Vec<usize>> = HashMap::new();
        parsed.leaves(parsed.tree.root_node(), |leaf, above| {
            collect(&parsed, leaf, above, &mut out);
        });
        out
    }

    #[test]
    fn uses_and_collect_match_reference_across_all_19_languages_and_malformed_inputs() {
        let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
        let mut cases: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("queue.") && n != "queue.md"))
            .map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), std::fs::read(&p).unwrap()))
            .collect();
        cases.sort_by(|a, b| a.0.cmp(&b.0));

        // Rich parameter/declarator/item/command/type-parameter/UTF-8/line-ending cases for all 19 languages.
        let extra: &[(&str, &[u8])] = &[
            ("e.rs", b"use a::B;\npub struct Foo<T: Trait> { x: T }\nimpl<T> Foo<T> {\n    pub fn go(&self, a: Bar, b: Baz) -> Qux {\n        let c = self.x + super::helper(a, b, a);\n        c\n    }\n}\nfn broken(a: { x(y, z\n"),
            ("e.ts", b"import { Foo } from './foo';\nexport function go<T extends Base>(a: TypeA, b: TypeB = defaultVal): Ret {\n    const [x, y] = pair(a, b, this.v);\n    return x + y + Foo;\n}\nfunction bad(a: { x(\n"),
            ("e.tsx", b"export function View<T>({ item = fallback }: Props<T>) { return <Widget val={item} />; }\n"),
            ("e.js", b"function go(a = defA, { b } = defB) { const c = a + b + this.x; return helper(c, c); }\n"),
            ("e.py", b"from pkg import mod\nclass C:\n    def go(self, a: TypeA = defA, b: TypeB = defB) -> Ret:\n        x = cls.make(a, b, mod.run(a))\n        return super().go(x)\n"),
            ("e.go", b"package p\nimport \"fmt\"\nfunc (r *Recv) Go(a TypeA, b TypeB) Ret { x := fmt.Sprint(a, b); return x }\n"),
            ("e.java", b"class A<T extends Bound> { Ret go(TypeA a, TypeB b) { int c = helper(a, b, this.f); return c; } }\n"),
            ("e.c", b"int *go(TypeA *a, TypeB b) { int *p = helper(a, b); return p; }\nint kr(a, b) int a; int b; { return a + b; }\n"),
            ("e.cpp", b"template<typename T = DefT> Ret go(TypeA a = defA, TypeB &b = defB) { auto x = helper(a, b); return x; }\n"),
            ("e.cs", b"class A<T> { Ret Go(TypeA a = defA, TypeB b = defB) { var x = Helper(a, b, this.P); return x; } }\n"),
            ("e.rb", b"class A\n  def go(a = def_a, b: def_b)\n    x = helper(a, b, ConstVal)\n  end\nend\n"),
            ("e.php", b"<?php\nfunction go(TypeA $a = defA, TypeB $b = defB): Ret { return helper($a, $b, CONST_X); }\n"),
            ("e.swift", b"struct A<T: Proto> {\n    func go(ext a: TypeA = defA, _ b: TypeB) -> Ret {\n        let f = { (x: ElemType) in helper(x, a, b) }\n        return f(a)\n    }\n}\n"),
            ("e.kt", b"class A<T : Bound> { fun go(a: TypeA = defA, b: TypeB): Ret = helper(a, b, this.x) }\n"),
            ("e.sh", b"go() { local x=\"$1\"; cmd_one arg1; cmd_two \"$x\" | cmd_three; }\ngo foo\n"),
            ("e.json", b"{\"a\": 1, \"b\": [2, 3]}\n"),
            ("e.toml", b"[pkg]\nname = \"a\"\n"),
            ("e.yaml", b"a: 1\nb: [c, d]\n"),
            ("e.css", b".a { color: var(--x); }\n"),
            // Invalid UTF-8 including truncated lead byte before '\n' (tests row == parsed.line!).
            ("bad_utf8.rs", b"fn f(a: T) { foo(\"\xff\");\xc3\nbar(a); baz(\"\xfe\"); }\n"),
            // CRLF, bare CR, and >300 consecutive blank lines (tests subtree padding_rows > 255).
            ("lines.rs", &[b"fn f() {\r\n    a();\r    b();\n".as_slice(), &vec![b'\n'; 320], b"    c();\n}\n".as_slice()].concat()),
        ];
        cases.extend(extra.iter().map(|(p, b)| ((*p).to_string(), b.to_vec())));

        let mut langs: Vec<usize> = cases.iter().filter_map(|(p, _)| crate::languages::language(p)).map(|l| std::ptr::from_ref(l) as usize).collect();
        langs.sort_unstable();
        langs.dedup();
        assert_eq!(langs.len(), 19, "expected all 19 languages covered");

        for (path, text) in &cases {
            // Also verify tree-sitter start_position().row + 1 matches parsed.line(start_byte()) on every leaf.
            let parsed = parse(path, text).unwrap();
            parsed.leaves(parsed.tree.root_node(), |leaf, _| {
                assert_eq!(leaf.start_position().row + 1, parsed.line(leaf.start_byte()), "{path}: row mismatch at byte {}", leaf.start_byte());
            });
            assert_eq!(uses(path, text), uses_reference(path, text), "uses mismatch: {path}");
            assert_eq!(collect_actual(path, text), collect_reference(path, text), "collect mismatch: {path}");
        }

        // Seeded random mutations across all 19 samples.
        const SEED: u64 = 0x5EED_EAD0_2027_0002;
        const NASTY: &[&[u8]] = &[b"{", b"}", b"(", b")", b"\"", b"'", b"`", b"/*", b"*/", b"//", b"#", b"\n", b"\r\n", b"\xc3\n", b"\xff\xfe", b"foo", b"=", b":"];
        let mut rng = SEED;
        let mut next = |max: usize| -> usize {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng as usize) % max
        };
        for (path, text) in cases.iter().take(19) {
            for round in 0..8 {
                let mut mutated = text.clone();
                for _ in 0..1 + next(5) {
                    let at = next(mutated.len() + 1);
                    let end = at + next((mutated.len() - at).min(24) + 1);
                    mutated.splice(at..end, NASTY[next(NASTY.len())].iter().copied());
                }
                assert_eq!(uses(path, &mutated), uses_reference(path, &mutated), "seed={SEED:#x} path={path} round={round}");
                assert_eq!(collect_actual(path, &mutated), collect_reference(path, &mutated), "seed={SEED:#x} path={path} round={round}");
            }
        }
    }

    #[test]
    fn uses_deduplicates_on_lines_up_to_and_past_16_names() {
        // 30 distinct names each repeated twice on one line (crosses the 16-item linear->HashSet threshold).
        let mut js = String::from("var r = [");
        for i in 0..60usize {
            if i > 0 {
                js.push(',');
            }
            js.push_str(&format!("n{}", i % 30));
        }
        js.push_str("];\nvar s = [n0, n1, n0];\n");
        let got = uses("a.js", js.as_bytes());
        assert_eq!(got, uses_reference("a.js", js.as_bytes()));
        assert_eq!(got.len(), 32); // 30 unique on line 1 + 2 unique on line 2

        // 500 distinct names repeated twice on one line (past the old 200-cap): each name appears once per line.
        let mut big = String::from("var r = [");
        for i in 0..1000usize {
            if i > 0 {
                big.push(',');
            }
            big.push_str(&format!("sym_{:03}", i % 500));
        }
        big.push_str("];\n");
        let got_big = uses("big.js", big.as_bytes());
        assert_eq!(got_big.len(), 500);
        for (i, u) in got_big.iter().enumerate() {
            assert_eq!(u.name, format!("sym_{i:03}"));
            assert_eq!(u.line, 1);
        }
    }
}
