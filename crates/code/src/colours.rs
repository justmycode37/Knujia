//! What the parts of a text are, for people who read it: a comment, a word of the language, a string.

use crate::languages::{COMMENT, ITEM, NUMBER, SKIP, VALUE_ANY, WHOLE_ALWAYS, WHOLE_STRING, WORD};
use crate::tree::parse;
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

#[inline(always)]
fn push_colour(all: &mut Vec<(Range<usize>, Colour)>, before: &mut usize, whole: tree_sitter::Node, end: usize, colour: Colour) {
    let nothing_between = all.last().is_some_and(|(last, _)| last.end >= *before);
    *before = end;
    // What belongs together is one part, with what no leaf stands for: spaces, or the inside of a string.
    match all.last_mut() {
        Some((last, same)) if *same == colour && nothing_between => last.end = end.max(last.end),
        _ => {
            let start = whole.start_byte();
            if start < end {
                all.push((start..end, colour));
            }
        }
    }
}

/// The parts that have a colour, from first to last. An unknown language has none.
pub fn colours(path: &str, text: &[u8]) -> Vec<(Range<usize>, Colour)> {
    let Some(parsed) = parse(path, text) else { return vec![] };
    let lang = parsed.language;
    let mut all: Vec<(Range<usize>, Colour)> = Vec::with_capacity((text.len() / 24).min(32_768));
    let mut before = 0usize;
    let mut cursor = parsed.tree.root_node().walk();
    let mut above: Vec<(tree_sitter::Node<'_>, u16)> = Vec::with_capacity(32);
    let mut parent_flags = 0u16;

    loop {
        let node = cursor.node();
        let flags = lang.flags(node.kind_id());

        if (flags & (WHOLE_ALWAYS | WHOLE_STRING | COMMENT)) == 0 {
            if cursor.goto_first_child() {
                above.push((node, parent_flags));
                parent_flags = flags;
                continue;
            }
        } else if (flags & WHOLE_ALWAYS) != 0 || ((flags & WHOLE_STRING) != 0 && lang.is_whole_string(node)) {
            // Single whole literal leaf; do not descend.
        } else if (flags & COMMENT) != 0 && node.descendant_count() == node.child_count() as usize + 1 {
            // Either a leaf comment or a flat comment whose children are all leaves.
            let whole = if (parent_flags & COMMENT) != 0 && node.child_count() == 0 {
                above.last().map_or(node, |(p, _)| *p)
            } else {
                node
            };
            push_colour(&mut all, &mut before, whole, whole.end_byte(), Colour::Comment);
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return all;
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

        let both = flags | parent_flags;
        if ((both & (COMMENT | VALUE_ANY)) | (flags & (WORD | NUMBER)) | (parent_flags & ITEM)) == 0 {
            before = node.end_byte();
        } else if (both & COMMENT) != 0 {
            // Some languages have only the `//` of a comment as a leaf.
            let whole = if (parent_flags & COMMENT) != 0 { above.last().map_or(node, |(p, _)| *p) } else { node };
            push_colour(&mut all, &mut before, whole, whole.end_byte(), Colour::Comment);
        } else if (both & SKIP) != 0 {
            // Code inside of a string, as in `${next()}`, and what YAML says without quotes.
            before = node.end_byte();
        } else {
            let colour = if (parent_flags & ITEM) != 0
                && let Some(f_name) = lang.f_name
                && cursor.field_id() == Some(f_name)
                && above.last().is_some_and(|(p, _)| p.child_by_field_id(f_name.get()) == Some(node))
            {
                Some(Colour::Name)
            } else if (flags & WORD) != 0 {
                Some(Colour::Word)
            } else if (both & VALUE_ANY) != 0 || (flags & NUMBER) != 0 {
                Some(Colour::Value)
            } else {
                None
            };
            let end = node.end_byte();
            if let Some(colour) = colour {
                push_colour(&mut all, &mut before, node, end, colour);
            } else {
                before = end;
            }
        }

        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return all;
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

    /// Verbatim reference copy of the original `colours` implementation for differential testing.
    fn colours_reference(path: &str, text: &[u8]) -> Vec<(Range<usize>, Colour)> {
        let Some(parsed) = parse(path, text) else { return vec![] };
        let mut all: Vec<(Range<usize>, Colour)> = vec![];
        let mut before = 0;
        parsed.leaves(parsed.tree.root_node(), |node, parent| {
            let whole = parent.filter(|p| p.kind().contains("comment")).unwrap_or(node);
            let range = whole.byte_range();
            let nothing_between = all.last().is_some_and(|(last, _)| last.end >= before);
            before = range.end;
            let is = |what: &[&str]| [Some(node), parent].into_iter().flatten().any(|n| what.iter().any(|w| n.kind().contains(w)));
            let is_word = || !node.is_named() && node.kind().starts_with(|c: char| c.is_ascii_alphabetic());
            let is_name = || parent.is_some_and(|p| matches!(parsed.role(p), Role::Item(_)) && p.child_by_field_name("name") == Some(node));
            let is_num = |kind: &str| ["integer", "float", "number", "int_literal", "decimal"].iter().any(|word| kind.contains(word)) && !kind.contains("type");
            let colour = match () {
                () if is(&["comment"]) => Colour::Comment,
                () if is(&["interpolation", "substitution", "expansion", "plain_scalar"]) => return,
                () if is_name() => Colour::Name,
                () if is_word() => Colour::Word,
                () if is(&["string", "heredoc", "char_literal", "character_literal", "rune_literal", "scalar"]) || is_num(node.kind()) => Colour::Value,
                () => return,
            };
            match all.last_mut() {
                Some((last, same)) if *same == colour && nothing_between => last.end = range.end.max(last.end),
                _ if !range.is_empty() => all.push((range, colour)),
                _ => {}
            }
        });
        all
    }

    fn all_language_cases() -> Vec<(String, Vec<u8>)> {
        let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
        let mut cases: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("queue.") && n != "queue.md"))
            .map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), std::fs::read(&p).unwrap()))
            .collect();
        cases.sort_by(|a, b| a.0.cmp(&b.0));

        // Rich edge-case snippets covering all 19 languages: nested/doc comments, interpolations,
        // numbers vs number types, escape sequences, heredocs, raw strings, scalars, ERROR/MISSING nodes,
        // CRLF, invalid UTF-8.
        let extra: &[(&str, &[u8])] = &[
            ("edge.rs", b"//! Crate doc\n/// Fn doc\npub fn /* c */ calc(x: i32, y: f64) -> usize {\n    /* outer /* nested */ outer */\n    let s = \"a\\nb\";\n    let r = r#\"raw\"#;\n    let c = 'z';\n    // empty comment follows:\n    //\n    42 + 3.14 as usize\n}\nstruct S { f: u8 }\nfn broken(x: { let s = \"unclosed;\n"),
            ("edge.ts", b"/** JSDoc */\nexport const f = (a: number, b: string = \"hi\\n\") => `pre ${a + 1} mid ${b} post`;\nconst u: unique symbol = Symbol();\nconst v: unique /* c */ symbol = Symbol();\ninterface I { n: number; }\nenum E { A = 1 }\n// trailing\nexport function broken( { const x = `unclosed ${;\n"),
            ("edge.tsx", b"export const App = ({ name }: { name: string }) => <div data-n={123} title=\"a\\nb\">{/* jsx comment */}{name}</div>;\nconst bad = <div x={;\n"),
            ("edge.js", b"/* block */ function go(a = 1) { return `x ${a + 2} y` + 'a\\nb' + \"\"; }\nclass C { m() { return 0xff; } }\nfunction broken( { return [;\n"),
            ("edge.py", b"# comment\ndef go(x: int = 1, y = \"a\\nb\"):\n    \"\"\"doc\"\"\"\n    if x is not None and x not in y:\n        return f\"val={x + 1}\" + r'raw' + 3.5\nclass C:\n    pass\ndef broken(:\n    x = f\"{unclosed\n"),
            ("edge.go", b"package main\n/* block */ // line\nfunc go(a int) string {\n    r := 'x'\n    s := `raw` + \"a\\nb\"\n    return s\n}\nfunc broken( { a := [\n"),
            ("edge.java", b"/** doc */ class A { int n = 1; double d = 2.5; char c = 'x'; String s = \"a\\nb\"; void go(int x) {} }\nclass Broken { void f( { }\n"),
            ("edge.c", b"/* c */ // line\n#include <stdio.h>\nint *fn(int a, char c) { char *s = \"a\\nb\"; return 0; }\nint broken( { char *s = \"unclosed\n"),
            ("edge.cpp", b"/* c */ namespace n { class C { public: int f(int x = 1) { auto s = R\"(raw)\"; return x + 2; } }; }\nnamespace bad { template<typename T\n"),
            ("edge.cs", b"/// <summary>doc</summary>\nclass A { int x = 1; string s = $\"hi {x} \\n\"; char c = 'a'; void M(int p = 2) {} }\nclass Bad { void M( { }\n"),
            ("edge.rb", b"# comment\nclass A\n  def go(x = 1)\n    s = <<~EOF\n      heredoc #{x}\n    EOF\n    \"a #{x} b\" + 'c' + 42\n  end\nend\ndef broken(\n"),
            ("edge.php", b"<?php\n/** doc */ // line\nclass A { public function go(int $x = 1): string { $s = \"hi $x\\n\"; return $s . 'a' . 3.14; } }\nfunction bad( { $x = [\n"),
            ("edge.swift", b"/* outer /* inner */ outer */\n// line\nstruct A { let s = \"hi \\(x) \\n\"; func go(a b: Int = 1) -> Double { return 2.5 } }\nfunc broken( { let x = [\n"),
            ("edge.kt", b"/* outer /* inner */ outer */\n// line\nclass A { fun go(x: Int = 1): String = \"hi $x ${x + 1} \\n\" }\nfun broken( { val x = [\n"),
            ("edge.sh", b"#!/bin/sh\n# comment\ngo() { local x=\"hi $1 $(echo 1)\"; cat <<EOF\nbody $x\nEOF\necho 'lit' 42; }\ngo \"unclosed $(\n"),
            ("edge.json", b"{\"a\": \"hi\\n\", \"b\": 123, \"c\": true, \"d\": [\"\", 1.5]}\n"),
            ("edge.toml", b"# comment\n[pkg]\nname = \"hi\\n\"\n\"quoted\" = 'lit'\nn = 42\nf = 3.14\n[broken = \n"),
            ("edge.yaml", b"# comment\nplain: unquoted value\nsingle: 'a'\ndouble: \"a\\nb\"\nblock: |\n  line1\n  line2\nnum: 42\nbroken: [1, 2\n"),
            ("edge.css", b"/* comment */\n@import \"a.css\";\n.box { color: #fff; width: 12px; content: \"hi\\n\"; }\n.broken { color:\n"),
            ("invalid_utf8.rs", b"// bad \xff\xfe comment\npub fn f() { let s = \"\xff\xfe\"; let n = 1; }\n"),
            ("crlf.rs", b"/// Doc\r\npub fn f() -> u8 {\r\n    // c\r\n    1\r\n}\r\n"),
        ];
        cases.extend(extra.iter().map(|(p, b)| ((*p).to_string(), b.to_vec())));
        cases
    }

    #[test]
    fn colours_matches_reference_across_all_19_languages_and_malformed_inputs() {
        let cases = all_language_cases();
        // Verify all 19 registered languages are tested.
        let mut langs: Vec<usize> = cases.iter().filter_map(|(p, _)| crate::languages::language(p)).map(|l| std::ptr::from_ref(l) as usize).collect();
        langs.sort_unstable();
        langs.dedup();
        assert_eq!(langs.len(), 19, "expected all 19 languages covered");

        for (path, text) in &cases {
            assert_eq!(colours(path, text), colours_reference(path, text), "{path}");
        }

        // Seeded random mutations across all 19 samples to stress ERROR/MISSING/partial tokens.
        const SEED: u64 = 0xC010_05ED_2027_0001;
        const NASTY: &[&[u8]] = &[b"{", b"}", b"(", b")", b"\"", b"'", b"`", b"/*", b"*/", b"//", b"#", b"\n", b"${", b"\\", b"\xff\xfe", b"fn ", b"string"];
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
                assert_eq!(colours(path, &mutated), colours_reference(path, &mutated), "seed={SEED:#x} path={path} round={round}");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_colours_and_read() {
        use std::hint::black_box;
        use std::time::Instant;

        fn median_us(runs: usize, mut f: impl FnMut()) -> u128 {
            let mut times = Vec::with_capacity(runs);
            for _ in 0..runs {
                let t0 = Instant::now();
                f();
                times.push(t0.elapsed().as_micros());
            }
            times.sort_unstable();
            times[times.len() / 2]
        }

        fn report(name: &str, us: u128) {
            println!("{name:<42} {:>9.3} ms ({us:>7} us)", us as f64 / 1000.0);
        }

        // Helper: verify a fixture fits inside READ's 8 MiB single-entry cache cap so warm runs
        // truly isolate the walk (colours / uses / read) rather than re-parsing from scratch.
        fn check_cached<'a>(path: &str, text: &'a [u8]) -> crate::tree::Parsed<'a> {
            let parsed = parse(path, text).expect(path);
            let lines = text.iter().filter(|&&b| b == b'\n').count() + 1;
            let est = parsed.tree.root_node().descendant_count() * 128 + lines * size_of::<usize>();
            assert!(est <= (8 << 20), "{path} too large for READ cache: est={est} bytes (nodes={})", parsed.tree.root_node().descendant_count());
            parsed
        }

        // 1. ~500 KB realistic Rust code (fits READ's 8 MiB single-entry cache cap so warm runs isolate walk).
        let mut rust_500kb = String::with_capacity(520_000);
        rust_500kb.push_str("use std::collections::{HashMap, HashSet};\nuse std::io::{self, Write};\n\n");
        let mut idx = 0usize;
        while rust_500kb.len() < 500_000 {
            rust_500kb.push_str(&format!(
                "/// Processes batch record {idx:04} with deterministic validation, structured logging, and retry metadata across distributed storage shards.\n\
                 /// Keeps payload boundaries aligned across worker shards and preserves ordering guarantees for downstream consumers and audit trails.\n\
                 pub struct WorkerBatch_{idx:04} {{\n\
                     pub description_label_text: &'static str,\n\
                     pub retry_budget_limit: usize,\n\
                 }}\n\
                 impl WorkerBatch_{idx:04} {{\n\
                     // Validate incoming payload headers and emit diagnostic trace string for record {idx:04} before dispatching to worker queue.\n\
                     pub fn process_record_{idx:04}(&self, input_value: usize, fallback_tag: &str) -> usize {{\n\
                         let banner = \"worker_batch_payload_header_record_{idx:04}_with_embedded_escape_\\n_and_descriptive_text_padding_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz\";\n\
                         let computed = input_value.wrapping_add(self.retry_budget_limit) ^ {idx};\n\
                         dispatch_worker_event(banner, fallback_tag, computed)\n\
                     }}\n\
                 }}\n\n"
            ));
            idx += 1;
        }
        assert!(rust_500kb.len() >= 500_000 && rust_500kb.len() <= crate::MAX_TEXT, "rust len={}", rust_500kb.len());

        // 2. ~500 KB realistic TypeScript code with strings, comments, template literals.
        let mut ts_500kb = String::with_capacity(520_000);
        ts_500kb.push_str("import { dispatchEvent, formatMetric, type WorkerConfig } from './runtime';\n\n");
        let mut ts_idx = 0usize;
        while ts_500kb.len() < 500_000 {
            ts_500kb.push_str(&format!(
                "/**\n * Handles scheduled pipeline stage {ts_idx:04} with structured telemetry, schema checks, retry accounting, and template formatting across shards.\n * Ensures deterministic output snapshots across concurrent browser and server workers without drift, reordering, or dropped audit events.\n */\n\
                 export interface StageReport_{ts_idx:04} {{\n\
                     readonly stageLabel: string;\n\
                     readonly elapsedMillis: number;\n\
                 }}\n\
                 // Execute stage {ts_idx:04} and return formatted status message with embedded template expressions, trace headers, and metric tags.\n\
                 export function runStage_{ts_idx:04}(config: WorkerConfig, attempt: number = {ts_idx}): StageReport_{ts_idx:04} {{\n\
                     const prefix = \"pipeline_stage_descriptor_{ts_idx:04}_with_escape_\\n_and_metadata_padding_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz\";\n\
                     const summary = `stage=${{prefix}} attempt=${{attempt + 1}} mode=${{formatMetric(config.name)}}`;\n\
                     return {{ stageLabel: summary, elapsedMillis: attempt * 10 + 42 }};\n\
                 }}\n\n"
            ));
            ts_idx += 1;
        }
        assert!(ts_500kb.len() >= 500_000 && ts_500kb.len() <= crate::MAX_TEXT, "ts len={}", ts_500kb.len());

        // 3. ~200 KB minified single-line JS with ~20,000 identifiers (~500 distinct names repeated).
        let mut min_js = String::with_capacity(210_000);
        min_js.push_str("var r=[");
        for i in 0..20_000usize {
            if i > 0 {
                min_js.push(',');
            }
            min_js.push_str(&format!("ident_{:03}", i % 500));
        }
        min_js.push_str("];");
        assert!(min_js.len() >= 195_000 && min_js.len() <= 220_000, "min_js len={}", min_js.len());

        // 4. String-heavy JS file for `is_whole_100k_strings`: 5,000 string literals (plain, empty,
        // escaped, multi-escape), called 20x per iteration = 100,000 `Language::is_whole` calls.
        let mut strings_js = String::with_capacity(140_000);
        strings_js.push_str("const arr = [\n");
        for i in 0..5_000usize {
            let lit = match i % 20 {
                0 => "\"\"".to_string(),
                1 => format!("\"row_{i}\\nend\""),
                2 => "\"\\n\\t\\r\"".to_string(),
                _ => format!("\"plain_string_literal_{i:05}\""),
            };
            strings_js.push_str(&lit);
            strings_js.push_str(",\n");
        }
        strings_js.push_str("];\n");

        let runs = 5;
        println!("\n=== colours / read / languages warm benchmarks (median of {runs} runs) ===");

        // Clear READ before each fixture so no prior large tree evicts the active benchmark tree.
        crate::forget();
        let _ = check_cached("bench.rs", rust_500kb.as_bytes());
        black_box(colours("bench.rs", rust_500kb.as_bytes()));
        report("colours_500kb_rust_warm", median_us(runs, || {
            let out = colours("bench.rs", rust_500kb.as_bytes());
            black_box(out.len());
        }));

        black_box(crate::uses("bench.rs", rust_500kb.as_bytes()));
        report("uses_500kb_rust_warm", median_us(runs, || {
            let out = crate::uses("bench.rs", rust_500kb.as_bytes());
            black_box(out.len());
        }));

        black_box(crate::read("bench.rs", rust_500kb.as_bytes()));
        report("read_500kb_rust_warm", median_us(runs, || {
            let out = crate::read("bench.rs", rust_500kb.as_bytes());
            black_box(out.uses.len());
        }));

        crate::forget();
        let _ = check_cached("bench.ts", ts_500kb.as_bytes());
        black_box(colours("bench.ts", ts_500kb.as_bytes()));
        report("colours_500kb_ts_warm", median_us(runs, || {
            let out = colours("bench.ts", ts_500kb.as_bytes());
            black_box(out.len());
        }));

        crate::forget();
        let _ = check_cached("min.js", min_js.as_bytes());
        black_box(crate::uses("min.js", min_js.as_bytes()));
        report("uses_minified_single_line_js_warm", median_us(runs, || {
            let out = crate::uses("min.js", min_js.as_bytes());
            black_box(out.len());
        }));

        crate::forget();
        let strings_parsed = check_cached("strings.js", strings_js.as_bytes());
        let mut string_nodes = Vec::with_capacity(5_000);
        {
            let mut cursor = strings_parsed.tree.root_node().walk();
            loop {
                let n = cursor.node();
                if n.is_named() && n.kind() == "string" {
                    string_nodes.push(n);
                } else if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break;
                    }
                }
                if cursor.node() == strings_parsed.tree.root_node() {
                    break;
                }
            }
        }
        assert_eq!(string_nodes.len(), 5_000);

        let lang = strings_parsed.language;
        report("is_whole_100k_strings", median_us(runs, || {
            let mut whole = 0usize;
            for _ in 0..20 {
                for &n in &string_nodes {
                    whole += usize::from(lang.is_whole(n));
                }
            }
            black_box(whole);
        }));
    }
}
