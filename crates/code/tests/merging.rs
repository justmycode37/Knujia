//! What two agents do to one file, and what has to come out.

use knujia_code::Meaning;
use knujia_core::merge::Syntax;

fn merge(path: &str, base: &str, yours: &str, trunk: &str) -> Option<String> {
    let text = |text: Option<Vec<u8>>| text.map(|t| String::from_utf8(t).unwrap());
    text(Meaning.merge(path, base.as_bytes(), yours.as_bytes(), trunk.as_bytes()))
}

#[track_caller]
fn becomes(path: &str, [base, yours, trunk, result]: [&str; 4]) {
    assert_eq!(merge(path, base, yours, trunk).as_deref().unwrap_or("(conflict)"), result);
}

#[track_caller]
fn conflicts(path: &str, [base, yours, trunk]: [&str; 3]) {
    assert_eq!(merge(path, base, yours, trunk), None);
}

#[test]
fn both_add_a_function_at_the_end() {
    becomes("a.rs", [
        "fn a() {\n    1;\n}\n",
        "fn a() {\n    1;\n}\n\n/// Yours.\nfn b() {\n    2;\n}\n",
        "fn a() {\n    1;\n}\n\n#[test]\nfn c() {\n    2;\n}\n",
        "fn a() {\n    1;\n}\n\n#[test]\nfn c() {\n    2;\n}\n\n/// Yours.\nfn b() {\n    2;\n}\n",
    ]);
}

#[test]
fn both_add_an_import() {
    becomes("a.rs", ["use a::b;\n\nfn x() {}\n", "use a::b;\nuse a::c;\n\nfn x() {}\n", "use a::b;\nuse a::d;\n\nfn x() {}\n", "use a::b;\nuse a::d;\nuse a::c;\n\nfn x() {}\n"]);
    becomes("a.py", ["import a\n\nx = 1\n", "import a\nimport b\n\nx = 1\n", "import a\nimport c\n\nx = 1\n", "import a\nimport c\nimport b\n\nx = 1\n"]);
}

#[test]
fn both_add_a_name_to_the_same_import() {
    becomes("a.rs", ["use a::{b, c};\n", "use a::{b, c, d};\n", "use a::{b, c, e};\n", "use a::{b, c, e, d};\n"]);
    becomes("a.ts", ["import { a } from 'x';\n", "import { a, b } from 'x';\n", "import { c, a } from 'x';\n", "import { c, a, b } from 'x';\n"]);
    becomes("a.py", ["from a import b\n", "from a import b, c\n", "from a import b, d\n", "from a import b, d, c\n"]);
}

#[test]
fn the_same_new_import_is_there_once() {
    becomes("a.ts", [
        "const x = 1;\n",
        "import { a, b } from 'x';\nconst x = 1;\nconst y = 2;\n",
        "import { b, c } from 'x';\nconst x = 1;\nconst z = 2;\n",
        "import { b, c, a } from 'x';\nconst x = 1;\nconst z = 2;\nconst y = 2;\n",
    ]);
    becomes("a.rs", ["fn a() {}\n", "use x::Y;\n\nfn a() {}\nfn b() {}\n", "use x::Y;\n\nfn a() {}\nfn c() {}\n", "use x::Y;\n\nfn a() {}\nfn c() {}\nfn b() {}\n"]);
}

#[test]
fn both_add_a_variant_a_field_or_an_entry() {
    becomes("a.rs", ["enum E { A }\n", "enum E { A, B }\n", "enum E { A, C(u8) }\n", "enum E { A, C(u8), B }\n"]);
    becomes("a.rs", ["enum E {\n    A,\n}\n", "enum E {\n    A,\n    /// B.\n    B,\n}\n", "enum E {\n    A,\n    C, // why\n}\n", "enum E {\n    A,\n    C, // why\n    /// B.\n    B,\n}\n"]);
    becomes("a.go", ["package a\n\ntype A struct {\n\tx int\n}\n", "package a\n\ntype A struct {\n\tx int\n\ty int\n}\n", "package a\n\ntype A struct {\n\tx int\n\tz int\n}\n", "package a\n\ntype A struct {\n\tx int\n\tz int\n\ty int\n}\n"]);
    becomes("a.json", ["{\n  \"a\": 1\n}\n", "{\n  \"a\": 1,\n  \"b\": 2\n}\n", "{\n  \"a\": 1,\n  \"c\": 3\n}\n", "{\n  \"a\": 1,\n  \"c\": 3,\n  \"b\": 2\n}\n"]);
    becomes("a.py", ["X = {\n    'a': 1\n}\n", "X = {\n    'a': 1,\n    'b': 2\n}\n", "X = {\n    'a': 1,\n    'c': 3\n}\n", "X = {\n    'a': 1,\n    'c': 3,\n    'b': 2\n}\n"]);
    becomes("a.yaml", ["a:\n  x: 1\n", "a:\n  x: 1\n  y: 2\n", "a:\n  x: 1\n  z: 3\n", "a:\n  x: 1\n  z: 3\n  y: 2\n"]);
    becomes("a.toml", ["[a]\nx = 1\n", "[a]\nx = 1\ny = 2\n", "[a]\nx = 1\nz = 3\n", "[a]\nx = 1\nz = 3\ny = 2\n"]);
}

#[test]
fn both_add_an_element_to_a_list() {
    becomes("a.js", ["const x = [1, 2];\n", "const x = [1, 2, 3];\n", "const x = [1, 2, 4];\n", "const x = [1, 2, 4, 3];\n"]);
    becomes("a.js", ["const x = [\n  1,\n];\n", "const x = [\n  1,\n  2,\n];\n", "const x = [\n  1,\n  3,\n];\n", "const x = [\n  1,\n  3,\n  2,\n];\n"]);
}

#[test]
fn both_add_a_case_of_a_match() {
    becomes("a.rs", [
        "fn f() {\n    match x {\n        E::A => 1,\n        _ => 0,\n    }\n}\n",
        "fn f() {\n    match x {\n        E::A => 1,\n        E::B => 2,\n        _ => 0,\n    }\n}\n",
        "fn f() {\n    match x {\n        E::A => 1,\n        E::C => 3,\n        _ => 0,\n    }\n}\n",
        "fn f() {\n    match x {\n        E::A => 1,\n        E::C => 3,\n        E::B => 2,\n        _ => 0,\n    }\n}\n",
    ]);
}

#[test]
fn a_change_follows_a_function_that_moved() {
    let a = "def a():\n    one()\n    two()\n";
    let b = "def b():\n    three()\n";
    becomes("a.py", [&format!("{a}\n{b}"), &format!("{b}\n{a}"), &format!("{}\n{b}", a.replace("two", "2")), &format!("{b}\n{}", a.replace("two", "2"))]);
}

#[test]
fn different_parts_of_one_function_combine() {
    becomes("a.rs", [
        "fn a(x: u8) {\n    one();\n    two();\n    three();\n}\n",
        "fn a(x: u8, y: u8) {\n    one();\n    two();\n    three();\n}\n",
        "fn a(x: u8) {\n    1;\n    two();\n    three();\n}\n",
        "fn a(x: u8, y: u8) {\n    1;\n    two();\n    three();\n}\n",
    ]);
    becomes("a.ts", [
        "class A {\n  a() {\n    if (x) {\n      one();\n    }\n    two();\n  }\n}\n",
        "class A {\n  a() {\n    if (x) {\n      1;\n    }\n    two();\n  }\n}\n",
        "class A {\n  a() {\n    if (x) {\n      one();\n    }\n    2;\n  }\n}\n",
        "class A {\n  a() {\n    if (x) {\n      1;\n    }\n    2;\n  }\n}\n",
    ]);
}

#[test]
fn one_renames_and_the_other_changes_the_body() {
    becomes("a.rs", ["fn a() {\n    1;\n}\n", "fn b() {\n    1;\n}\n", "fn a() {\n    2;\n}\n", "fn b() {\n    2;\n}\n"]);
}

#[test]
fn what_is_not_certain_is_a_conflict() {
    // The same line, twice.
    conflicts("a.rs", ["fn a() { x(1, 2) }\n", "fn a() { x(3, 2) }\n", "fn a() { x(1, 4) }\n"]);
    // Two statements in one place: which comes first?
    conflicts("a.rs", ["fn a() {\n    1;\n}\n", "fn a() {\n    1;\n    2;\n}\n", "fn a() {\n    1;\n    3;\n}\n"]);
    // Two functions with one name.
    conflicts("a.rs", ["fn a() {}\n", "fn a() {}\nfn b() { 1 }\n", "fn a() {}\nfn b() { 2 }\n"]);
    // Gone and changed.
    conflicts("a.rs", ["fn a() {\n    1\n}\nfn b() {}\n", "fn b() {}\n", "fn a() {\n    2\n}\nfn b() {}\n"]);
    // Renamed in two ways.
    conflicts("a.rs", ["fn a() { 1 }\n", "fn b() { 1 }\n", "fn c() { 1 }\n"]);
    // One element became two different things, or something else and nothing.
    conflicts("a.js", ["x = [1, 2];\n", "x = [1, 3];\n", "x = [1, 4];\n"]);
    conflicts("a.js", ["x = [1, 2];\n", "x = [1, 3];\n", "x = [1];\n"]);
    // Two parameters: every call depends on their order.
    conflicts("a.rs", ["fn a(x: u8) {}\n", "fn a(x: u8, y: u8) {}\n", "fn a(x: u8, z: u8) {}\n"]);
    // Inside a line that a list is on.
    conflicts("a.js", ["f(a, [1]);\n", "f(b, [1]);\n", "f(c, [1, 2]);\n"]);
    // Can't be read.
    conflicts("a.rs", ["fn a() {\n", "fn a() {\n1\n", "fn a() {\n2\n"]);
}

#[test]
fn a_name_is_not_imported_twice() {
    conflicts("a.rs", ["use x::y;\n\nfn a() {}\n", "use x::y;\nuse a::b;\n\nfn a() {}\n", "use x::y;\nuse a::{b, c};\n\nfn a() {}\n"]);
    conflicts("a.java", ["import x.Y;\n\nclass A {}\n", "import x.Y;\nimport a.B;\n\nclass A {}\n", "import x.Y;\nimport c.B;\n\nclass A {}\n"]);
}

#[test]
fn two_versions_of_one_new_element_are_a_conflict() {
    conflicts("a.yaml", ["repos:\n  - repo: a\n", "repos:\n  - repo: a\n  - repo: mypy\n    rev: 1\n", "repos:\n  - repo: a\n  - repo: mypy\n    rev: 2\n"]);
    conflicts("a.rs", [
        "fn a() {\n    x = [\n        new(one::One),\n    ];\n}\n",
        "fn a() {\n    x = [\n        new(one::One),\n        new(two::Two(1)),\n    ];\n}\n",
        "fn a() {\n    x = [\n        new(two::Two),\n        new(one::One),\n    ];\n}\n",
    ]);
}

#[test]
fn what_both_wrote_in_different_places_is_not_there_twice() {
    // One put `may` in the place of `max`, the other behind it.
    conflicts("a.rs", ["all! { a, max, z }\n", "all! { a, may, z }\n", "all! { a, max, may, z }\n"]);
    conflicts("a.rs", ["fn a() {\n    1;\n    2;\n}\n", "fn a() {\n    x();\n    1;\n    2;\n}\n", "fn a() {\n    1;\n    2;\n    x();\n}\n"]);
}

#[test]
fn a_comment_stays_in_order_and_merges_by_lines() {
    let text = "//! One.\n//! Two.\n//! Three.\n//! Four.\n//! Five.\n\nfn a() {}\n";
    let (yours, trunk) = (text.replace("One", "1").replace("{}", "{ 1 }"), text.replace("Five", "5") + "fn b() {}\n");
    becomes("a.rs", [text, &yours, &trunk, &(yours.replace("Five", "5") + "fn b() {}\n")]);
    conflicts("a.rs", [text, &text.replace("Two", "2"), &text.replace("Two", "Zwei")]);
}

#[test]
fn a_new_first_element_has_a_space_before_it_if_another_comes_first() {
    becomes("a.rs", ["use a::{m};\n", "use a::{x, m};\n", "use a::{y, m};\n", "use a::{y, x, m};\n"]);
}

#[test]
fn a_separator_only_comes_where_one_is_needed() {
    // The grammar believes that something is missing behind the macro.
    becomes("a.c", [
        "API int CHECKED one(int a);\n\nint x;\n",
        "API int CHECKED one(int a);\n\nint x;\nint y;\n",
        "API int CHECKED one(int b);\n\nint x;\n",
        "API int CHECKED one(int b);\n\nint x;\nint y;\n",
    ]);
    becomes("a.c", [
        "int a[] = {\n\t1,\n#ifdef X\n\t2,\n#endif\n\t3,\n};\n",
        "int a[] = {\n\t1,\n#ifdef X\n\t2,\n#endif\n\t3,\n\t4,\n};\n",
        "int a[] = {\n\t0,\n\t1,\n#ifdef X\n\t2,\n#endif\n\t3,\n};\n",
        "int a[] = {\n\t0,\n\t1,\n#ifdef X\n\t2,\n#endif\n\t3,\n\t4,\n};\n",
    ]);
}

#[test]
fn equal_elements_of_a_list_keep_their_places() {
    becomes("a.js", ["x = [a, '', b, '', c, d];\n", "x = [z, '', a, '', b, '', c, d];\n", "x = [a, '', b, '', c, d, e];\n", "x = [z, '', a, '', b, '', c, d, e];\n"]);
}

#[test]
fn a_change_does_not_follow_a_name_to_another_function() {
    let old = "fn a() {\n    first();\n    second();\n}\n";
    let new = "fn a() {\n    other();\n}\n";
    conflicts("a.rs", [old, &format!("{new}\n{}", old.replace("a()", "old_a()")), &old.replace("second", "2")]);
}

/// Small random numbers, the same in every run.
struct Random(u64);

impl Random {
    fn next(&mut self, max: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % max
    }
}

/// How a language writes an import, a function and a type.
struct Style {
    path: &'static str,
    import: fn(&str) -> String,
    function: fn(&str, &[String]) -> String,
    fields: fn(&str, &[String]) -> String,
}

fn join(lines: &[String], indent: &str, end: &str) -> String {
    lines.iter().map(|l| format!("{indent}{l}{end}\n")).collect()
}

const STYLES: &[Style] = &[
    Style {
        path: "a.rs",
        import: |n| format!("use {n}::x;"),
        function: |n, body| format!("/// About {n}.\nfn {n}() {{\n{}}}", join(body, "    ", "();")),
        fields: |n, body| format!("struct {n} {{\n{}}}", join(body, "    ", ": u8,")),
    },
    Style {
        path: "a.ts",
        import: |n| format!("import {n} from '{n}';"),
        function: |n, body| format!("// About {n}.\nexport function {n}() {{\n{}}}", join(body, "  ", "();")),
        fields: |n, body| format!("interface {n} {{\n{}}}", join(body, "  ", ": string;")),
    },
    Style {
        path: "a.py",
        import: |n| format!("import {n}"),
        function: |n, body| format!("# About {n}.\n@x\ndef {n}():\n    '''Doc {n}.'''\n{}", join(body, "    ", "()")).trim_end().into(),
        fields: |n, body| format!("class {n}:\n    '''Doc {n}.'''\n{}", join(body, "    ", " = 1")).trim_end().into(),
    },
    Style {
        path: "a.go",
        import: |n| format!("import \"{n}\""),
        function: |n, body| format!("// About {n}.\nfunc {n}() {{\n{}}}", join(body, "\t", "()")),
        fields: |n, body| format!("type {n} struct {{\n{}}}", join(body, "\t", " int")),
    },
];

#[derive(Clone)]
struct Model {
    imports: Vec<String>,
    /// Name, whether it is a function, and what is in it.
    items: Vec<(String, bool, Vec<String>)>,
}

impl Model {
    fn write(&self, style: &Style) -> String {
        let imports: String = self.imports.iter().map(|n| (style.import)(n) + "\n").collect();
        let items: String = self.items.iter().map(|(n, f, body)| format!("\n{}\n", if *f { (style.function)(n, body) } else { (style.fields)(n, body) })).collect();
        format!("{}{imports}{items}", if style.path == "a.go" { "package a\n" } else { "" })
    }

    fn edit(&mut self, random: &mut Random, tag: &str) {
        for n in 0..1 + random.next(4) {
            let name = format!("{tag}{n}");
            let at = random.next(self.items.len());
            match random.next(7) {
                0 => self.items.insert(random.next(self.items.len() + 1), (format!("f{name}"), true, vec![format!("in_{name}")])),
                1 => self.items.insert(random.next(self.items.len() + 1), (format!("T{name}"), false, vec![format!("in_{name}")])),
                2 => self.imports.insert(random.next(self.imports.len() + 1), format!("i{name}")),
                3 if self.items.len() > 3 => _ = self.items.remove(at),
                4 if random.next(3) == 0 => self.items.swap(at, 0),
                _ => {
                    let body = &mut self.items[at].2;
                    let line = random.next(body.len());
                    if random.next(2) == 0 { body[line] = format!("new_{name}") } else { body.insert(line, format!("new_{name}")) }
                }
            }
        }
    }
}

/// Every line has a word of its own here, so it can be said exactly which lines the result has.
#[test]
fn a_merge_has_what_both_added_and_nothing_that_one_removed() {
    let (mut merged, mut all) = (0, 0);
    let rounds = std::env::var("KNUJIA_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(200u64);
    for seed in 1..rounds {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let style = &STYLES[seed as usize % STYLES.len()];
        let mut item = |n: usize| {
            let function = n % 3 != 2;
            (format!("{}{n}", if function { 'f' } else { 'T' }), function, (0..1 + random.next(4)).map(|l| format!("line_{n}_{l}")).collect())
        };
        let base = Model { imports: vec!["i0".into(), "i1".into()], items: (0..5).map(&mut item).collect() };
        let (mut yours, mut trunk) = (base.clone(), base.clone());
        yours.edit(&mut random, "y");
        trunk.edit(&mut random, "t");
        let [b, y, t] = [&base, &yours, &trunk].map(|m| m.write(style));
        let show = |out: &str| format!("seed {seed}\n--- base\n{b}\n--- yours\n{y}\n--- trunk\n{t}\n--- result\n{out}");
        let result = merge(style.path, &b, &y, &t);
        let mirrored = merge(style.path, &b, &t, &y);
        assert_eq!(result.is_some(), mirrored.is_some(), "it doesn't matter who is who. {}", show(&format!("{result:?}\n{mirrored:?}")));
        all += 1;
        let Some(out) = result else { continue };
        merged += 1;
        let words = |text: &str| -> Vec<String> {
            let mut lines: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| l.len() > 1).collect();
            lines.sort();
            lines
        };
        let [wb, wy, wt, wo] = [&b, &y, &t, &out].map(|text| words(text));
        let mut want: Vec<String> = wb.iter().filter(|l| wy.contains(l) && wt.contains(l)).cloned().collect();
        want.extend(wy.iter().chain(&wt).filter(|l| !wb.contains(l)).cloned());
        want.sort();
        assert_eq!(wo.iter().filter(|l| *l != "@x").collect::<Vec<_>>(), want.iter().filter(|l| *l != "@x").collect::<Vec<_>>(), "{}", show(&out));
        assert_eq!(words(&mirrored.unwrap()), wo, "{}", show(&out));
        assert!(!out.contains("\n\n\n") && out.ends_with('\n') && !out.starts_with('\n'), "it looks as if somebody wrote it. {}", show(&out));
    }
    println!("{merged} of {all} merged");
    assert!(merged * 10 > all * 7, "only {merged} of {all} could be merged");
}
