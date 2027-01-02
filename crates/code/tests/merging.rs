//! What two agents do to one file, and what has to come out.

use knujia_code::Meaning;
use knujia_core::merge::{FileMerge, Options, Syntax, merge_file};
use knujia_core::objects::{Draft, FileRef, Kind, MemoryStore};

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

/// Lines first and then the meaning, as the hub does it, both ways round. The result if there is one.
#[track_caller]
fn whole(path: &str, versions: [&str; 3]) -> Option<String> {
    let one = |[base, yours, trunk]: [&str; 3]| {
        let mut store = MemoryStore::default();
        let mut draft = Draft::new(&store);
        let [base, yours, trunk] = [base, yours, trunk].map(|text| FileRef { kind: Kind::File, hash: draft.put_blob(text.as_bytes()) });
        let new = draft.new;
        store.keep(new);
        match merge_file(&store, path, Some(base), yours, trunk, &Options { labels: None, syntax: Some(&Meaning) }).unwrap() {
            FileMerge::Text(_, merged) => merged.regions.is_empty().then(|| String::from_utf8(merged.text).unwrap()),
            _ => None,
        }
    };
    let [base, yours, trunk] = versions;
    let result = one(versions);
    assert_eq!(result.is_some(), one([base, trunk, yours]).is_some());
    result
}

#[test]
fn what_both_added_in_different_places_does_not_come_twice() {
    // The same method, and one of them says more about it. There is another one of that name.
    let class = |new: &str| format!("class A {{\n    void see(B b) {{\n        b.see();\n    }}\n{new}\n    class C {{\n        int c;\n    }}\n}}\n");
    let new = |note: &str| class(&format!("\n{note}    void see(Object o) {{\n        if (o instanceof B)\n            see((B) o);\n    }}\n"));
    assert_eq!(whole("A.java", [&class(""), &new(""), &new("    @Restricted\n")]), None);
    // The same import. The lines only collide at the end of the imports.
    let file = |a: &str, b: &str| format!("import a.A;\n{a}import b.B;\nimport c.C;\n{b}\nclass X {{}}\n");
    let versions = [file("", ""), file("import n.N;\n", "import d.D;\n"), file("", "import e.E;\nimport n.N;\n")];
    let merged = whole("X.java", versions.each_ref().map(String::as_str));
    assert!(merged.as_ref().is_none_or(|text| text.matches("n.N").count() == 1), "{merged:?}");
}

#[test]
fn what_both_added_in_different_places_is_not_there_twice_however_a_collision_is_settled() {
    // They disagree about the first line, so somebody is asked anyway, but not about this.
    let new = "fn new() {\n    one();\n    two();\n}\n\n";
    let file = |first: u8, above: &str, below: &str| format!("const A: u8 = {first};\n\n{above}fn a() {{\n    1;\n}}\n\nfn b() {{\n    2;\n}}\n\n{below}fn c() {{\n    3;\n}}\n");
    let versions = [file(1, "", ""), file(2, new, ""), file(3, "", new)];
    for [yours, trunk] in [[1, 2], [2, 1]] {
        let texts = [0, yours, trunk].map(|n| versions[n].as_bytes());
        let mut store = MemoryStore::default();
        let mut draft = Draft::new(&store);
        let [base, yours, trunk] = texts.map(|text| FileRef { kind: Kind::File, hash: draft.put_blob(text) });
        let objects = draft.new;
        store.keep(objects);
        let Ok(FileMerge::Text(_, merged)) = merge_file(&store, "a.rs", Some(base), yours, trunk, &Options { labels: None, syntax: Some(&Meaning) }) else { panic!() };
        let text = String::from_utf8(merged.text).unwrap();
        assert!(!merged.regions.is_empty());
        for other in [["<<<<<<<", "|||||||"], ["=======", ">>>>>>>"]] {
            // Settled one way: without what the other one wrote.
            let mut skip = false;
            let settled = text.lines().filter(|line| {
                skip = line.starts_with(other[0]) || skip && !line.starts_with(other[1]);
                !skip
            });
            assert!(settled.filter(|line| line.starts_with("fn new()")).count() < 2, "{text}");
        }
    }
}

#[test]
fn one_name_is_not_defined_twice_in_one_place() {
    // Each side has it at another place and on one line. What is the same may be there once.
    let cases = [
        ("a.rs", "fn a() {\n    1;\n}\n", "fn n() {}\n", "fn n() -> u8 { 1 }\n"),
        ("a.py", "def a():\n    return 1\n", "def n(): pass\n", "def n(): return 1\n"),
        ("a.ts", "function a() {\n  one();\n}\n", "export function n() {}\n", "function n() { return 1 }\n"),
        ("a.go", "func a() {\n\tone()\n}\n", "func n() {}\n", "func n() int { return 1 }\n"),
        ("a.c", "int a(void) {\n    return 1;\n}\n", "void n(void) {}\n", "int n(void) { return 1; }\n"),
        ("a.rb", "def a\n  1\nend\n", "class N; end\n", "class N; X = 1; end\n"),
    ];
    for (path, a, one, other) in cases {
        let b = a.replacen('a', "b", 1).replacen(" a", " b", 1).replace("def b\n", "def bb\n");
        let base = format!("{a}\n{b}");
        assert!(whole(path, [&base, &format!("{one}\n{base}"), &format!("{base}\n")]).is_some(), "{path}");
        let merged = |other: &str| whole(path, [&base, &format!("{one}\n{base}"), &format!("{base}\n{other}")]);
        assert_eq!(merged(other), None, "{path}");
        assert!(merged(one).is_none_or(|text| text.matches(one).count() == 1), "{path}");
    }
    // The same name in two places is two things.
    let rust = |one: &str, two: &str| format!("struct A;\nstruct B;\n\nimpl A {{\n    fn a() {{}}\n{one}}}\n\nimpl B {{\n    fn b() {{}}\n{two}}}\n");
    let new = "    fn new() {}\n";
    assert_eq!(whole("a.rs", [&rust("", ""), &rust(new, ""), &rust("", new)]), Some(rust(new, new)));
}

#[test]
fn what_is_new_does_not_come_before_the_comment_at_the_top() {
    let file = |about: &str, new: &str, uses: &str| format!("//! What people see.\n//!\n//! {about}\n\n{new}{uses}use crate::c;\nuse crate::d;\n\nconst A: u8 = 1;\n");
    let old = "use crate::a;\nuse crate::b::{self, B};\n";
    let new = "pub mod about;\npub mod pace;\n\n";
    let (before, after) = ("Nothing in here ever holds a path, code, a log or an id as text.", "Nothing in here ever holds a path.");
    let merged = whole("a.rs", [&file(before, "", old), &file(before, new, old), &file(after, "", "")]);
    assert!(merged.as_ref().is_none_or(|text| *text == file(after, new, "")), "{}", merged.unwrap());
}

#[test]
fn a_new_import_stays_below_what_has_to_be_at_the_top() {
    // What is at the top, what trunk makes of it, and what follows. You add `new` before the rest.
    let cases = [
        // An empty line comes between the license and the package.
        ("A.java", "/* License */\npackage a;\n\n", "/* License */\n\npackage a;\n\n", "import a.New;\n", "import a.Old;\n\nclass A {\n}\n"),
        ("a.py", "\"\"\"What it is for.\"\"\"\n", "\"\"\"What it's for.\"\"\"\n", "from . import new\n", "__all__ = [\"a\"]\n"),
        ("a.py", "# coding: utf-8\n\"\"\"What it is for.\"\"\"\nfrom __future__ import division\n", "\"\"\"What it is for.\"\"\"\n", "import new\n", "import old\n\nold.a()\n"),
        ("a.py", "import a\npath(1)\n", "import a\npath(2)\npath(3)\n", "import new\n", "import old\n\nold.a()\n"),
        ("a.py", "", "# mypy: allow-untyped-defs\n", "import new\n", "import old\n\nold.a()\n"),
        ("a.rs", "#![no_std]\nuse a::A;\n", "#![no_std]\n", "use b::B;\n", "use c::C;\n\nfn a() {}\n"),
    ];
    for (path, top, now, new, rest) in cases {
        let also = if path == "a.py" { "import io\nimport re\n" } else { "" };
        let versions = [format!("{top}{rest}"), format!("{top}{new}{rest}"), format!("{now}{also}{rest}")];
        for [yours, trunk] in [[1, 2], [2, 1]] {
            let merged = whole(path, [&versions[0], &versions[yours], &versions[trunk]]);
            assert!(merged.as_ref().is_none_or(|text| text.starts_with(now)), "{path}:\n{}", merged.unwrap());
        }
    }
}

#[test]
fn a_comment_about_the_file_does_not_go_down_with_an_import() {
    let file = |future: &str, new: &str| format!("# mypy: allow-untyped-defs\n{future}{new}import pytest\n\npytest.a()\n");
    let future = "from __future__ import annotations\n\n";
    let merged = whole("a.py", [&file(future, ""), &file("", ""), &file(future, "import new\n")]).unwrap();
    assert_eq!(merged.replace("\n\n", "\n"), file("", "import new\n").replace("\n\n", "\n"));
}

#[test]
fn a_public_method_does_not_become_private_because_its_neighbour_did() {
    let [new, old] = ["new", "old"].map(|name| format!("  def {name}\n    {name}er\n  end\n\n"));
    let class = |public: &str, private: &str| format!("class A\n  def a\n    1\n  end\n\n{public}  private\n\n{private}  def b\n    2\n  end\nend\n");
    for [yours, trunk] in [[class("", &old), class(&(old.clone() + &new), "")], [class(&(old.clone() + &new), ""), class("", &old)]] {
        let merged = whole("a.rb", [&class(&old, ""), &yours, &trunk]);
        assert!(merged.as_ref().is_none_or(|text| *text == class(&new, &old)), "{}", merged.unwrap());
    }
}

#[test]
fn the_last_name_of_a_list_has_a_comma_only_if_it_had_one() {
    becomes("a.py", ["from a import b, c, d\n", "from a import b, new, c, d\n", "from a import b\n", "from a import b, new\n"]);
    becomes("a.py", ["x = [a, b, c]\n", "x = [a, c]\n", "x = [a, b]\n", "x = [a]\n"]);
    // One thing in brackets is only a tuple with a comma.
    becomes("a.py", ["x = (a, b, c)\n", "x = (a, c)\n", "x = (a, b)\n", "x = (a,)\n"]);
}

#[test]
fn a_new_use_of_what_the_other_side_did_away_with_is_a_conflict() {
    // The definition, something after it, and the use.
    let cases = [
        ("a.ts", "function old() {\n  return 1;\n}\n", "function a() {\n  return 2;\n}\n", "function b() {\n  return old();\n}\n"),
        ("a.rs", "const OLD: u8 = 1;\n", "fn a() -> u8 {\n    2\n}\n", "fn b() -> u8 {\n    OLD\n}\n"),
        ("a.py", "class Old:\n    pass\n", "def a():\n    return 2\n", "def b():\n    return Old()\n"),
        ("a.go", "type Old struct{}\n", "func a() int {\n\treturn 2\n}\n", "func b() Old {\n\treturn Old{}\n}\n"),
        ("A.java", "class Old {\n}\n", "class A {\n    int a;\n}\n", "class B extends Old {\n}\n"),
        ("a.c", "static int old(void) {\n    return 1;\n}\n", "int a(void) {\n    return 2;\n}\n", "int b(void) {\n    return old();\n}\n"),
    ];
    for (path, old, a, new) in cases {
        let [base, without, with] = [format!("{old}\n{a}"), a.to_string(), format!("{old}\n{a}\n{new}")];
        assert_eq!(whole(path, [&base, &without, &with]), None, "{path}");
        assert!(whole(path, [&base, &format!("\n{base}"), &with]).is_some(), "{path}");
    }
    // Something else that only has the same name isn't a use of it.
    let file = |old: &str, new: &str| format!("<?php\n\n{old}function a()\n{{\n    return 2;\n}}\n{new}");
    let old = "class Old\n{\n    function read()\n    {\n    }\n}\n\n";
    let new = "\nfunction b()\n{\n    return new class {\n        function read()\n        {\n        }\n    };\n}\n";
    assert_eq!(whole("a.php", [&file(old, ""), &file("", ""), &file(old, new)]), Some(file("", new)));
}

#[test]
fn an_import_that_one_side_still_needs_is_not_missing() {
    let file = |imports: &str, a: &str, b: &str| format!("{imports}\n\ndef a():\n{a}\n\ndef b():\n    return 1\n{b}");
    let base = file("import os\nimport sys", "    return os.path.join(1)\n", "");
    let yours = file("import sys\nimport pathlib", "    return pathlib.Path(1)\n", "\n\ndef yours():\n    pass\n");
    let trunk = file("import os\nimport sys\nimport re", "    return os.path.join(1)\n", "\n\ndef trunk():\n    return os.getcwd()\n");
    assert_eq!(whole("a.py", [&base, &yours, &trunk]), None);
    // `self.os` isn't what was imported.
    let trunk = trunk.replace("os.getcwd", "self.os");
    assert!(whole("a.py", [&base, &yours, &trunk]).is_some());
}

#[test]
fn a_dependency_is_not_there_in_two_versions() {
    let list = |new: &str| format!("dependencies:\n  - meson-python\n{new}  - wxpython\n");
    conflicts("env.yml", [&list(""), &list("  - python\n"), &list("  - python>=3.10\n")]);
    becomes("env.yml", [&list(""), &list("  - python\n"), &list("  - rust>=1.9\n"), &list("  - rust>=1.9\n  - python\n")]);
}

#[test]
fn what_git_would_say_twice_without_a_word_is_there_once() {
    // Both add the same function in different places, so no lines collide.
    let file = |a: &str, b: &str| format!("fn one() {{\n    a();\n}}\n{a}\nfn two() {{\n    b();\n}}\n\nfn six() {{\n    c();\n}}\n{b}");
    let new = "\nfn new() {\n    d();\n}\n";
    let merged = whole("a.rs", [&file("", ""), &file(new, ""), &file("", new)]);
    assert!(merged.as_ref().is_none_or(|text| text.matches("new").count() == 1), "{merged:?}");
    // Entries of the same name are something else, and so are lines that many have.
    let entry = |name: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\n\n");
    let lock = |names: &[&str]| names.iter().map(|name| entry(name)).collect::<String>();
    let [y, t] = [["b", "c", "m", "x"].as_slice(), &["b", "m", "x", "z"]].map(lock);
    assert_eq!(whole("Cargo.lock", [&lock(&["b", "m", "x"]), &y, &t]), Some(lock(&["b", "c", "m", "x", "z"])));
}

#[test]
fn two_new_packages_at_one_place_are_both_in_the_lock_file() {
    let entry = |name: &str, version: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\ndependencies = [\n \"colorama\",\n]\n\n");
    let lock = |new: &str| format!("version = 3\n\n{new}{}", entry("click", "8.4.2"));
    let (a, b) = (entry("aaa", "1.0"), entry("aab", "1.0"));
    let both = whole("uv.lock", [&lock(""), &lock(&a), &lock(&b)]).unwrap();
    assert!([lock(&format!("{a}{b}")), lock(&format!("{b}{a}"))].contains(&both), "{both}");
    // Far from each other, nothing collides.
    let far = whole("uv.lock", [&lock(""), &lock(&a), &(lock("") + &b)]);
    assert_eq!(far, Some(lock(&a) + &b));
    // One package in two versions is for them to decide.
    assert_eq!(whole("uv.lock", [&lock(""), &lock(&a), &lock(&entry("aaa", "2.0"))]), None);
}

#[test]
fn what_an_import_of_everything_brought_is_not_missing() {
    let file = |imports: &str, more: &str| format!("{imports}\nclass X {{\n    void a() {{\n        assertNull(x);\n    }}\n{more}}}\n");
    let base = file("import static t.Assert.*;\nimport a.A;\n", "");
    let yours = file("import a.A;\nimport static t.Assert.assertNull;\nimport b.B;\n", "");
    let trunk = file("import static t.Assert.*;\nimport a.A;\nimport c.C;\n", "\n    void b() {\n        assertThat(y);\n    }\n");
    assert_eq!(whole("X.java", [&base, &yours, &trunk]), None);
}

#[test]
fn what_is_right_on_both_sides_and_broken_together_is_a_conflict() {
    let lines = |names: &str| names.split(' ').map(|name| format!("        {name}();\n")).collect::<String>();
    let base = format!("fn f(a: bool) {{\n    if a {{\n{}    }}\n}}\n", lines("one two three four five six seven"));
    let yours = format!("fn f(a: bool) {{\n{}}}\n", lines("one two three four five six seven"));
    let trunk = base.replace("four();\n", "four();\n    } else {\n        other();\n");
    assert_eq!(whole("a.rs", [&base, &yours, &trunk]), None);
    // One puts a comment around a comment of the other, which ends it.
    let base = "one();\ntwo();\nthree();\nfour();\nfive();\nsix();\n";
    let yours = base.replace("two();", "/*\ntwo();").replace("five();", "five();\n*/");
    assert_eq!(whole("a.js", [base, &yours, &base.replace("three();", "three(); /* two */")]), None);
}

#[test]
fn a_comment_that_both_added_is_not_there_twice() {
    let file = |more: &str| format!("fn f() {{\n    one();\n{more}    two();\n}}\n");
    conflicts("a.rs", [&file(""), &file("    // Why.\n\n"), &file("    // Why.\n\n    // Now this.\n    three();\n")]);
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
    becomes("a.rs", ["use a::b;\n\nfn x() {}\n", "use a::b;\nuse a::c;\n\nfn x() {}\n", "use a::b;\nuse a::d;\n\nfn x() {}\n", "use a::b;\nuse a::c;\nuse a::d;\n\nfn x() {}\n"]);
    becomes("a.py", ["import a\n\nx = 1\n", "import a\nimport b\n\nx = 1\n", "import a\nimport c\n\nx = 1\n", "import a\nimport b\nimport c\n\nx = 1\n"]);
}

#[test]
fn one_name_from_two_places_is_a_conflict() {
    conflicts("a.rs", ["use a::A;\n", "use a::A;\nuse x::Foo;\n", "use a::A;\nuse y::Foo;\n"]);
    conflicts("a.rs", ["use a::A;\n", "use a::A;\nuse x::Foo;\n", "use a::A;\nuse x::{Bar, Foo};\n"]);
    conflicts("a.rs", ["use ty::{self, Ty};\n", "use ty::{self, Foo as _, Ty};\n", "use ty::{self, Ty, Foo};\n"]);
    conflicts("a.py", ["import a\n", "import a\nfrom x import foo\n", "import a\nfrom y import foo\n"]);
    conflicts("a.ts", ["import { a } from 'a';\n", "import { a } from 'a';\nimport { foo } from 'x';\n", "import { a } from 'a';\nimport { foo } from 'y';\n"]);
}

#[test]
fn both_add_a_name_to_the_same_import() {
    becomes("a.rs", ["use a::{b, c};\n", "use a::{b, c, d};\n", "use a::{b, c, e};\n", "use a::{b, c, d, e};\n"]);
    becomes("a.ts", ["import { a } from 'x';\n", "import { a, b } from 'x';\n", "import { c, a } from 'x';\n", "import { c, a, b } from 'x';\n"]);
    becomes("a.py", ["from a import b\n", "from a import b, c\n", "from a import b, d\n", "from a import b, c, d\n"]);
}

#[test]
fn the_same_new_import_is_there_once() {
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
fn what_is_not_certain_is_a_conflict() {
    // The same line, twice.
    // A new name on one side and a new body on the other, and two imports from one place.
    conflicts("a.rs", ["fn a() {\n    1;\n}\n", "fn b() {\n    1;\n}\n", "fn a() {\n    2;\n}\n"]);
    conflicts("a.ts", ["const x = 1;\n", "import { a, b } from 'x';\nconst x = 1;\n", "import { b, c } from 'x';\nconst x = 1;\n"]);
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
fn a_new_call_of_a_function_with_another_signature_is_a_conflict() {
    let file = |parameter: &str, extra: &str, other: &str| format!("fn f({parameter}) {{}}\n\nfn a() {{\n    f(1);\n{extra}}}\n{other}");
    let [base, trunk] = [file("n: i32", "", ""), file("n: &str", "", "\nfn c() {}\n")];
    conflicts("a.rs", [&base, &file("n: i32", "    f(2);\n", "\nfn b() {}\n"), &trunk]);
    conflicts("a.rs", [&base, &trunk, &file("n: i32", "    f(2);\n", "\nfn b() {}\n")]);
    becomes("a.rs", [&base, &file("n: i32", "    g(2);\n", "\nfn b() {}\n"), &trunk, &file("n: &str", "    g(2);\n", "\nfn c() {}\n\nfn b() {}\n")]);
}

#[test]
fn an_element_does_not_join_a_list_that_became_another() {
    let go = |list: &str| format!("package a\n\nfunc a() {{\n\tequal(t, {list}, got)\n}}\n");
    let [base, yours, trunk] = ["[]L{f(1, 3)}", "[]L{f(1, 3), f(1, 4)}", "[]T{{l: f(1, 3)}}"].map(go);
    conflicts("a.go", [&base, &yours, &trunk]);
    conflicts("a.go", [&base, &trunk, &yours]);
}

#[test]
fn what_one_side_did_to_all_of_them_is_missing_on_a_new_one() {
    let class = |mark: &str, more: &str| format!("class T {{\n{}{more}}}\n", ["one", "two", "six"].map(|name| format!("{mark}    void {name}() {{\n        go();\n    }}\n\n")).concat());
    let [base, yours, trunk] = [class("", ""), class("    @Test\n", "    @Test\n    void ten() {}\n"), class("", "    void testNew() {}\n")];
    conflicts("T.java", [&base, &yours, &trunk]);
    conflicts("T.java", [&base, &trunk, &yours]);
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
fn what_stands_behind_a_comment_does_not_become_a_part_of_it() {
    conflicts("a.js", ["x = [\n  1, 2\n];\n", "x = [\n  1, 4, 2\n];\n", "x = [\n  1, 3, // why\n  2\n];\n"]);
}

#[test]
fn a_new_first_element_has_a_space_before_it_if_another_comes_first() {
    becomes("a.rs", ["use a::{m};\n", "use a::{x, m};\n", "use a::{y, m};\n", "use a::{x, y, m};\n"]);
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
fn a_change_does_not_go_to_a_new_function_with_the_name_of_the_old_one() {
    let long = |name: &str, first: &str| format!("fn {name}() {{\n    {first};\n    two();\n    three();\n    four();\n}}\n");
    conflicts("a.rs", [&long("a", "one()"), &(long("b", "one()") + "\nfn a() {\n    one();\n    b();\n}\n"), &long("a", "one(1)")]);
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

#[test]
fn imports_that_were_in_order_stay_in_order() {
    let java = |add: &str| format!("package a;\n\nimport a.A;\n{add}import z.Z;\n\nclass B {{ A a; Z z; }}\n");
    let merged = whole("a/B.java", [&java(""), &java("import m.M;\nimport p.P;\n"), &java("import b.B;\nimport n.N;\n")]).unwrap();
    assert_eq!(merged, java("import b.B;\nimport m.M;\nimport n.N;\nimport p.P;\n"));
    let rust = |names: &str| format!("use a::{{{names}}};\n\nfn f() {{}}\n");
    assert_eq!(whole("a.rs", [&rust("A, Z"), &rust("A, C, Z"), &rust("A, B, Z")]).unwrap(), rust("A, B, C, Z"));
    // Whoever had them in no order gets none.
    let merged = whole("a/B.java", [&java(""), &java("import p.P;\nimport m.M;\n"), &java("import b.B;\n")]).unwrap();
    assert_eq!(merged, java("import b.B;\nimport p.P;\nimport m.M;\n"));
}

#[test]
fn what_one_side_deleted_does_not_come_back_where_the_other_moved_it() {
    let file = |lines: &str| format!("fn f() {{\n{}}}\n", lines.split(' ').map(|line| format!("    {line}();\n")).collect::<String>());
    let versions = [file("allow_admin a b c d e f"), file("a b c d e f"), file("a b c d e allow_admin f")];
    for (path, note) in [("a.rs", "by meaning"), ("a.txt", "by lines")] {
        assert_eq!(whole(path, versions.each_ref().map(String::as_str)), None, "{note}");
    }
    let [one, two, gone] = ["one", "two", "allow_admin"].map(|name| format!("fn {name}() {{\n    let {name} = 1;\n    go_{name}({name});\n}}\n\n"));
    // A function has a name, so it is clear that it was only moved and that it can go.
    let left = format!("{one}{two}");
    for versions in [[format!("{gone}{left}"), left.clone(), format!("{left}{gone}")], [format!("{left}{gone}"), left.clone(), format!("{gone}{left}")]] {
        assert_eq!(whole("a.rs", versions.each_ref().map(String::as_str)).as_ref(), Some(&left));
    }
}

#[test]
fn a_merge_does_not_depend_on_what_was_read_before() {
    // For C# this could be many things, and trying them all takes each side just over the limit, but not the
    // base. Reading on from the tree of the base took less, so a side could be read as long as that was there.
    let file = |tag: &str, top: usize, bottom: usize, new: &str| {
        format!("class {tag} {{ void F() {{\n{}}} }}\n{new}", "f((a<b,c>(d<e,f>(g<h,i>(j)))));\n".repeat(top + 215 + bottom))
    };
    let merged = |tag: &str, before: fn(&str)| {
        let versions = [file(tag, 0, 0, ""), file(tag, 60, 0, "class B { }\n"), file(tag, 0, 60, "class C { }\n")];
        versions.iter().for_each(|text| before(text));
        merge("A.cs", &versions[0], &versions[1], &versions[2]).map(|text| text.replace(tag, ""))
    };
    assert!(merged("X", |_| {}) == merged("Y", |text| drop(knujia_code::outline("A.cs", text.as_bytes()))));
}

#[test]
fn large_list_elements_merge_deduplicate_and_preserve_duplicates() {
    let entry = |id: &str, pad: &str| {
        format!("    {{\"id\": \"{id}\", \"desc\": \"{pad}payload_padding_that_is_certainly_longer_than_one_hundred_and_twenty_eight_bytes_0123456789_0123456789_0123456789\"}}")
    };
    let a = entry("a", "");
    let b = entry("b", "");
    let c = entry("c", "");
    // Both add distinct >128-byte elements.
    let base = format!("[\n{a}\n]\n");
    let yours = format!("[\n{a},\n{b}\n]\n");
    let trunk = format!("[\n{a},\n{c}\n]\n");
    let merged = merge("a.json", &base, &yours, &trunk).unwrap();
    assert!(merged.contains("\"id\": \"b\"") && merged.contains("\"id\": \"c\""), "{merged}");

    // Both add the exact same >128-byte element: appears only once.
    let merged_same = merge("a.json", &base, &yours, &yours).unwrap();
    assert_eq!(merged_same.matches("\"id\": \"b\"").count(), 1, "{merged_same}");

    // Duplicate identical >128-byte elements in base keep their places.
    let dup_base = format!("[\n{a},\n{a}\n]\n");
    let dup_yours = format!("[\n{b},\n{a},\n{a}\n]\n");
    let dup_trunk = format!("[\n{a},\n{a},\n{c}\n]\n");
    let dup_merged = merge("a.json", &dup_base, &dup_yours, &dup_trunk).unwrap();
    assert_eq!(dup_merged.matches("\"id\": \"a\"").count(), 2, "{dup_merged}");
    assert_eq!(dup_merged.matches("\"id\": \"b\"").count(), 1, "{dup_merged}");
    assert_eq!(dup_merged.matches("\"id\": \"c\"").count(), 1, "{dup_merged}");

    // Same element formatted differently across 128-byte raw boundary (normalized < 128 bytes).
    let compact = "    {\"id\": \"same\", \"tags\": [1, 2, 3, 4]}";
    let spaced = format!("    {{\n{}\"id\": \"same\",\n{}\"tags\": [1, 2, 3, 4]\n    }}", " ".repeat(60), " ".repeat(60));
    assert!(compact.len() < 128 && spaced.len() > 128);
    let m = merge("a.json", &base, &format!("[\n{a},\n{compact}\n]\n"), &format!("[\n{a},\n{spaced}\n]\n"));
    // Either deduplicated or conflicted, never duplicated twice.
    assert!(m.as_ref().is_none_or(|t| t.matches("\"id\": \"same\"").count() == 1), "{m:?}");
}

#[test]
fn comment_only_signature_change_does_not_block_new_call_and_dual_deletions_are_checked() {
    // Comment-only change in function header leaves usage hash identical, so a new call merges cleanly.
    let base = "fn f(n: i32) {}\n\nfn a() {\n    f(1);\n}\n";
    let yours = "fn f(/* count */ n: i32) {}\n\nfn a() {\n    f(1);\n}\n\nfn c() {}\n";
    let trunk = "fn f(n: i32) {}\n\nfn a() {\n    f(1);\n    f(2);\n}\n\nfn b() {}\n";
    assert!(merge("a.rs", base, yours, trunk).is_some());

    // Both sides delete different functions; trunk adds a new call to the one yours deleted -> conflict.
    let base = "fn gone_y() {}\n\nfn gone_t() {}\n\nfn keep() {}\n";
    let yours = "fn gone_t() {}\n\nfn keep() {}\n";
    let trunk = "fn gone_y() {}\n\nfn keep() {\n    gone_y();\n}\n";
    assert_eq!(whole("a.rs", [base, yours, trunk]), None);

    // Both sides delete different unused functions -> merges cleanly.
    let trunk_ok = "fn gone_y() {}\n\nfn keep() {\n    1;\n}\n";
    assert!(whole("a.rs", [base, yours, trunk_ok]).is_some());
}
