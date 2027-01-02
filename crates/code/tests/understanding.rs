//! What Knujia says about code in every language.

use knujia_code::{Colour, at, became, breaks, changes, colours, outline, uses};
use knujia_core::time::worked;

fn sample(file: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/samples/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// `KNUJIA_WRITE=1` writes down what comes out now. Read it before you believe it.
#[test]
fn every_language_has_an_outline() {
    let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|f| f.starts_with("queue.")).collect();
    files.sort();
    let mut out = String::new();
    for file in &files {
        let text = sample(file);
        assert!(!breaks(file, b"", &text), "{file}");
        out += &format!("{file}\n");
        for s in outline(file, &text) {
            let about = if s.about.is_empty() { String::new() } else { format!("  ({})", s.about) } + if s.public { "" } else { "  private" };
            out += &format!("  {}-{} {:?} {} = {}{about}\n", s.lines.start(), s.lines.end(), s.kind, s.name, s.signature);
        }
    }
    let known = format!("{dir}/outlines.txt");
    if std::env::var("KNUJIA_WRITE").is_ok() {
        std::fs::write(&known, &out).unwrap();
    }
    assert_eq!(out, std::fs::read_to_string(known).unwrap());
}

/// What has a colour, with the first letter of it: `w:fn n:next`.
fn coloured(path: &str, text: &str) -> String {
    let letter = |colour| match colour { Colour::Comment => 'c', Colour::Value => 'v', Colour::Word => 'w', Colour::Name => 'n' };
    colours(path, text.as_bytes()).into_iter().map(|(at, colour)| format!("{}:{}", letter(colour), &text[at])).collect::<Vec<_>>().join(" ")
}

#[test]
fn code_has_colours_in_every_language() {
    assert_eq!(coloured("a.rs", "/// Next.\npub fn next(a: &str) -> u8 {\n    // One.\n    go(\"a \\n b\", 12)\n}\n"), "c:/// Next. w:pub fn n:next c:// One. v:\"a \\n b\" v:12".replace("c:/// Next.", "c:/// Next.\n"));
    assert_eq!(coloured("a.ts", "export const a = `x ${next(1)} y`;"), "w:export const n:a v:`x  v:1 v: y`");
    assert_eq!(coloured("a.py", "def go():\n    return 'a'  # why\n"), "w:def n:go w:return v:'a' c:# why");
    assert_eq!(coloured("a.ts", "let a: string;"), "w:let n:a w:string");
    assert_eq!(coloured("a.yaml", "on: push # x\na: 'b'\n"), "c:# x v:'b'");
    assert_eq!(coloured("a.txt", "def go():"), "");
    let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
    for file in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|f| f.starts_with("queue.") && f != "queue.md") {
        let text = sample(&file);
        let all = colours(&file, &text);
        assert!(all.windows(2).all(|two| two[0].0.end <= two[1].0.start), "{file}: they stand in their order");
        let has = |colour| all.iter().any(|(_, other)| *other == colour);
        assert!(has(Colour::Value) || has(Colour::Comment), "{file}: {all:?}");
    }
}

#[track_caller]
fn told(path: &str, before: &str, after: &str, want: &[&str]) {
    let list: Vec<String> = changes(&outline(path, before.as_bytes()), &outline(path, after.as_bytes())).iter().map(|c| c.to_string()).collect();
    assert_eq!(list, want);
}

#[test]
fn changes_are_told_in_few_words() {
    told(
        "a.rs",
        "struct Queue { max: u8 }\nimpl Queue {\n    fn next(&self) -> u8 { 1 }\n    fn same(&self) { 1; }\n}\nfn parse() {}\nfn land() { 1; }\nfn open() {}\n",
        "impl Queue {\n    fn same(&self) {\n        1; // still\n    }\n    fn next(&self, wait: u64) -> u8 { 1 }\n}\nstruct Queue { max: u16 }\nfn land() { 2; }\nfn retry(times: u8) {}\npub fn open() {}\n",
        &["Queue::next() takes wait: u64 too", "Queue::max: u16, was max: u8", "land(): body", "new: retry(times: u8)", "open(): pub fn open(), was fn open()", "parse() is gone"],
    );
    told("a.ts", "export const go = (a: string) => a;\n", "export const go = (a: string, b = 1) => a;\nclass A { x() {} }\n", &["go() takes b = 1 too", "new: A"]);
    told("a.rs", "fn a(x: [u8; 2], f: &dyn Fn(u8, u8) -> u8) {}\n", "fn a(f: &dyn Fn(u8, u8) -> u8) {}\n", &["a() takes no x: [u8; 2] any more"]);
    // Where a new one comes before others, or takes the place of one, that has to be seen.
    told("a.rs", "fn a(x: u8) {}\n", "fn a(y: u8, x: u8) {}\n", &["a(y: u8, x: u8), was a(x: u8)"]);
    told("a.rs", "fn a(x: u8) {}\n", "fn a(y: u8) {}\n", &["a(y: u8), was a(x: u8)"]);
    told("a.py", "def a():\n    return 1\n", "def a():\n    # why\n    return 2\n", &["a(): body"]);
    told("a.json", "{\"a\": 1, \"b\": {\"c\": 1}}", "{\n  \"a\": 1,\n  \"b\": {\"c\": 2}\n}", &["b::c: 2, was c: 1"]);
    told("a.md", "# A\n\none\n\n## B\n", "# A\n\ntwo\n\n## C\n", &["A: body", "new: C", "B is gone"]);
    told("a.xyz", "a", "b", &[]);
    // Every entry of a lock file is a `[[package]]`: what matters is which.
    let package = |name: &str, version: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n\n");
    told("Cargo.lock", &package("syn", "1.0"), &(package("serde", "1.0") + &package("syn", "2.0")), &["new: package serde", "package syn::version = \"2.0\", was version = \"1.0\""]);
    told("ci.yml", "jobs:\n  test:\n    run: |\n      a\n", "jobs:\n  test:\n    run: |\n      b\n", &["jobs::test: body"]);
}

#[test]
fn of_two_things_with_one_name_the_right_one_changed() {
    let code = |a: u8, b: u8| format!("impl A for X {{ fn go(&self) {{ {a} }} }}\nimpl B for X {{ fn go(&self) {{ {b} }} }}\n");
    let list = changes(&outline("a.rs", code(1, 2).as_bytes()), &outline("a.rs", code(1, 3).as_bytes()));
    assert_eq!((list.len(), list[0].lines.clone()), (1, 2..=2));
}

#[test]
fn uses_are_calls_types_and_imports_but_not_definitions() {
    let names = |path: &str, text: &str| -> Vec<String> { uses(path, text.as_bytes()).into_iter().map(|u| format!("{} {}", u.line, u.name)).collect() };
    assert_eq!(names("a.rs", "use a::Queue;\nfn go(x: Job) {\n    x.next(retry());\n    say!(next); // later()\n}\n"), ["1 a", "1 Queue", "2 Job", "3 x", "3 next", "3 retry", "4 say", "4 next"]);
    assert_eq!(names("a.py", "from a import b\ndef go(x):\n    return b.c(\"d\")\n"), ["1 a", "1 b", "3 b", "3 c"]);
    assert_eq!(names("a.sh", "go() { stop now; }\n"), ["1 stop"]);
}

#[test]
fn a_symbol_is_found_again_wherever_it_went() {
    let old = outline("a.rs", b"/// Goes on.\npub fn next(wait: u64) -> u8 {\n    // Later.\n    wait as u8\n}\n\nfn other() {}\n");
    let find = |text: &str| became(&old[0], &outline("b.rs", text.as_bytes())).map(|s| s.name.clone());
    // Changed, but with its name. In another type or formatting. With another name. Twice.
    assert_eq!(find("fn a() {}\nfn next() {}\n").as_deref(), Some("next"));
    assert_eq!(find("fn x() {}\n\npub fn after(\n    wait: u64,\n) -> u8 { wait as u8 }\n").as_deref(), Some("after"));
    assert_eq!(find("pub fn a(wait: u64) -> u8 { wait as u8 }\npub fn b(wait: u64) -> u8 { wait as u8 }\n"), None);
    assert_eq!(find("fn x() {}\n"), None);
    // Two empty functions have nothing in common but that.
    assert_eq!(became(&old[1], &outline("b.rs", b"fn x() {}\n")), None);
    assert_eq!(old[0].usage, outline("a.rs", b"pub fn next( /* ms */ wait: u64 ) -> u8 { 0 }\n")[0].usage);
}

#[test]
fn the_innermost_symbol_is_the_one_at_a_line() {
    let symbols = outline("a.py", b"class A:\n    x = 1\n\n    def b(self):\n        pass\n\ny = 2\n");
    let names: Vec<&str> = (1..=8).map(|line| at(&symbols, line).map_or("", |s| s.name.as_str())).collect();
    assert_eq!(names, ["A", "A::x", "A", "A::b", "A::b", "", "y", ""]);
}

#[test]
fn half_an_edit_is_noticed() {
    let all = ["a.rs: fn a() {\n    if x {\n        1;\n}\n", "a.ts: const a = [1, 2;\n", "a.py: def a(:\n    pass\n", "a.json: {\"a\": 1,}\n", "a.go: package a\n\nfunc a() {\n}\n}\n", "a.rs: fn a() {}\n", "a.xyz: ((("];
    assert_eq!(all.map(|file| file.split_once(": ").is_some_and(|(path, text)| breaks(path, b"", text.as_bytes()))), [true, true, true, true, true, false, false]);
}

#[test]
fn what_could_not_be_read_before_is_not_held_against_a_change() {
    // Right in Rust, but the grammar thinks that `str` can only be a type.
    let odd = "fn a() {\n    x(str![[1]]);\n}\n";
    assert!(!breaks("a.rs", odd.as_bytes(), format!("{odd}fn b() {{}}\n").as_bytes()));
}

#[test]
fn what_is_exported_somewhere_else_in_a_script_is_public() {
    let public = |text: &str| -> Vec<String> { outline("a.js", text.as_bytes()).into_iter().filter(|s| s.public).map(|s| s.name).collect() };
    assert_eq!(public("function a() {}\nfunction b() {}\nconst c = 1;\nexport { a };\nexport default c;\n"), ["a", "c"]);
    // Nothing says what this script is for.
    assert_eq!(public("function a() {}\nmodule.exports = { a };\n"), ["a"]);
}

#[test]
fn reading_once_gives_the_same_outline_uses_and_errors() {
    let dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(&dir).unwrap().map(Result::unwrap) {
        let name = entry.file_name().into_string().unwrap();
        if !name.starts_with("queue.") {
            continue;
        }
        let text = sample(&name);
        let parsed = knujia_code::read(&name, &text);
        assert_eq!(parsed.outline, outline(&name, &text), "{name}");
        assert_eq!(parsed.broken, breaks(&name, b"", &text), "{name}");
        let mut expected: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
        for u in uses(&name, &text) {
            let lines = expected.entry(u.name).or_default();
            if lines.last() != Some(&u.line) {
                lines.push(u.line);
            }
        }
        assert_eq!(parsed.uses, expected, "{name}");
    }
    assert!(knujia_code::read("a.rs", b"fn a() {\n").broken);
    assert!(!knujia_code::read("a.md", b"# Hi\n").broken);
    assert_eq!(knujia_code::read("a.md", b"# Hi\n").outline, outline("a.md", b"# Hi\n"));
}

#[test]
fn will_read_matches_what_read_and_outline_parse() {
    let limit = knujia_code::MAX_TEXT as u64;
    for path in ["a.rs", "a.py", "a.ts", "a.md", "README.MDX"] {
        assert!(knujia_code::will_read(path, 0), "{path}");
        assert!(knujia_code::will_read(path, limit), "{path}");
        assert!(!knujia_code::will_read(path, limit + 1), "{path}");
    }
    for path in ["a.bin", "a.png", "a.txt", "Makefile", ""] {
        assert!(!knujia_code::will_read(path, 10), "{path}");
    }
    let big_md = "# Heading\n".repeat(knujia_code::MAX_TEXT / 10 + 1);
    assert!(big_md.len() > knujia_code::MAX_TEXT);
    assert!(outline("a.md", big_md.as_bytes()).is_empty());
    assert!(knujia_code::read("a.md", big_md.as_bytes()).outline.is_empty());
}

#[test]
fn changes_matches_linear_pairing_on_random_outlines_and_stays_fast() {
    use knujia_code::{Change, Kind, Symbol, SymbolChange};
    use std::collections::HashMap;

    // Exact linear-search reference pairing to guard the hash-table implementation against drift.
    let reference = |old: &[Symbol], new: &[Symbol]| -> Vec<SymbolChange> {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        old.iter().enumerate().for_each(|(i, s)| by_name.entry(&s.name).or_default().push(i));
        let mut pairs: Vec<Option<usize>> = vec![None; new.len()];
        let same = [
            |a: &Symbol, b: &Symbol| a.usage == b.usage && a.inside == b.inside,
            |a: &Symbol, b: &Symbol| a.usage == b.usage,
            |_: &Symbol, _: &Symbol| true,
        ];
        for same in same {
            for (n, symbol) in new.iter().enumerate().filter(|(n, _)| pairs[*n].is_none()).collect::<Vec<_>>() {
                if let Some(free) = by_name.get_mut(symbol.name.as_str())
                    && let Some(at) = free.iter().position(|o| same(&old[*o], symbol))
                {
                    pairs[n] = Some(free.remove(at));
                }
            }
        }
        let mut out = vec![];
        let mut report = |s: &Symbol, public, change| out.push(SymbolChange { name: s.name.clone(), kind: s.kind, public, change, lines: s.lines.clone() });
        for (n, symbol) in new.iter().enumerate() {
            match pairs[n].map(|o| &old[o]) {
                None => report(symbol, symbol.public, Change::Added { signature: symbol.signature.clone() }),
                Some(o) if o.usage != symbol.usage => {
                    let (before, after) = (o.signature.clone(), symbol.signature.clone());
                    report(symbol, o.public || symbol.public, if before == after { Change::Body } else { Change::Signature { before, after } });
                }
                Some(o) if o.inside != symbol.inside => report(symbol, symbol.public, Change::Body),
                Some(_) => {}
            }
        }
        let mut kept = vec![false; old.len()];
        pairs.iter().flatten().for_each(|o| kept[*o] = true);
        for (o, symbol) in old.iter().enumerate() {
            if !kept[o] {
                report(symbol, symbol.public, Change::Removed);
            }
        }
        out
    };

    let seed: u64 = 0x5EED_0027;
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        state >> 32
    };
    let names = ["a", "b", "c", "d"];
    let make = |next: &mut dyn FnMut() -> u64| -> Vec<Symbol> {
        let len = (next() % 20) as usize;
        (0..len)
            .map(|i| {
                let name = names[(next() % names.len() as u64) as usize].to_string();
                let usage = next() % 4;
                let inside = next() % 4;
                Symbol { name, kind: Kind::Function, lines: (i + 1)..=(i + 1), signature: format!("fn s({usage})"), about: String::new(), public: next().is_multiple_of(2), usage, inside }
            })
            .collect()
    };
    for case in 0..2_000 {
        let old = make(&mut next);
        let new = make(&mut next);
        assert_eq!(changes(&old, &new), reference(&old, &new), "seed {seed:#x} case {case}");
    }

    // 15,000 same-name symbols with changed signatures must stay linear, not quadratic.
    let sym = |i: usize, tag: &str| Symbol {
        name: "a".into(),
        kind: Kind::Function,
        lines: (i + 1)..=(i + 1),
        signature: format!("fn a({tag}{i}: u8)"),
        about: String::new(),
        public: true,
        usage: (i as u64) ^ if tag == "b" { 1 } else { 1 << 40 },
        inside: i as u64,
    };
    let old: Vec<Symbol> = (0..15_000).map(|i| sym(i, "b")).collect();
    let new: Vec<Symbol> = (0..15_000).map(|i| sym(i, "c")).collect();
    let before = worked();
    let diff = changes(&old, &new);
    assert_eq!(diff.len(), 15_000);
    assert!((worked() - before).as_secs() < 5);
}

#[test]
fn large_section_and_value_outlines_truncate_cleanly_and_keep_visibility() {
    // Large TOML table: line 1 only in signature.
    let mut toml = String::from("[dependencies]\n");
    for i in 0..500 {
        toml.push_str(&format!("dep_{i:04} = \"1.0.{i}\"\n"));
    }
    let syms = outline("Cargo.toml", toml.as_bytes());
    assert_eq!(syms[0].name, "dependencies");
    assert_eq!(syms[0].signature, "[dependencies]");
    assert_eq!(syms.len(), 501);

    // Large Rust const value: signature truncated to 240 chars, public preserved.
    let mut rs = String::from("pub const DATA: &[u32] = &[\n");
    for i in 0..200 {
        rs.push_str(&format!("    {i},\n"));
    }
    rs.push_str("];\n");
    let file = knujia_code::read("a.rs", rs.as_bytes());
    assert_eq!(file.outline.len(), 1);
    assert_eq!(file.outline[0].name, "DATA");
    assert!(file.outline[0].public);
    assert_eq!(file.outline[0].signature.chars().count(), 240);
    assert!(file.outline[0].signature.ends_with('…'));

    // Value shorter than 240 chars after stripping many trailing delimiters is not truncated.
    let yaml_short = format!("key: val{}\n", ";".repeat(500));
    let syms = outline("a.yaml", yaml_short.as_bytes());
    assert_eq!(syms.len(), 1);
    assert_eq!(syms[0].signature, "key: val");

    // Trailing delimiters followed by a non-delimiter at the end are NOT stripped.
    let yaml_kept = format!("key: {}end_token\n", ";".repeat(300));
    let syms = outline("a.yaml", yaml_kept.as_bytes());
    assert_eq!(syms.len(), 1);
    assert_eq!(syms[0].signature.chars().count(), 240);
    assert!(syms[0].signature.starts_with("key: ;;;;;"));
    assert!(syms[0].signature.ends_with('…'));
}
