//! What Knujia says about code in every language.

use knujia_code::{at, became, breaks, changes, outline, uses};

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
