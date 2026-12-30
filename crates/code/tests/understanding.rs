//! What Knujia says about code in every language.

use knujia_code::{broken, changes, holds, outline, uses};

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
        assert_eq!(broken(file, &text), None, "{file}");
        out += &format!("{file}\n");
        for s in outline(file, &text) {
            let about = if s.about.is_empty() { String::new() } else { format!("  ({})", s.about) };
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
    let list: Vec<String> = changes(path, before.as_bytes(), after.as_bytes()).iter().map(|c| c.to_string()).collect();
    assert_eq!(list, want);
}

#[test]
fn changes_are_told_in_few_words() {
    told(
        "a.rs",
        "struct Queue { max: u8 }\nimpl Queue {\n    fn next(&self) -> u8 { 1 }\n    fn same(&self) { 1; }\n}\nfn parse() {}\nfn land() { 1; }\nfn open() {}\n",
        "impl Queue {\n    fn same(&self) {\n        1; // still\n    }\n    fn next(&self, wait: u64) -> u8 { 1 }\n}\nstruct Queue { max: u16 }\nfn land() { 2; }\nfn retry(times: u8) {}\npub fn open() {}\n",
        &["Queue::next(&self, wait: u64) -> u8, was next(&self) -> u8", "Queue::max: u16, was max: u8", "land(): body", "new: retry(times: u8)", "open(): pub fn open(), was fn open()", "parse() is gone"],
    );
    told("a.ts", "export const go = (a: string) => a;\n", "export const go = (a: string, b = 1) => a;\nclass A { x() {} }\n", &["go = (a: string, b = 1), was go = (a: string)", "new: A"]);
    told("a.py", "def a():\n    return 1\n", "def a():\n    # why\n    return 2\n", &["a(): body"]);
    told("a.json", "{\"a\": 1, \"b\": {\"c\": 1}}", "{\n  \"a\": 1,\n  \"b\": {\"c\": 2}\n}", &["b::c: 2, was c: 1"]);
    told("a.md", "# A\n\none\n\n## B\n", "# A\n\ntwo\n\n## C\n", &["A: body", "new: C", "B is gone"]);
    told("a.xyz", "a", "b", &[]);
}

#[test]
fn of_two_things_with_one_name_the_right_one_changed() {
    let code = |a: u8, b: u8| format!("impl A for X {{ fn go(&self) {{ {a} }} }}\nimpl B for X {{ fn go(&self) {{ {b} }} }}\n");
    let list = changes("a.rs", code(1, 2).as_bytes(), code(1, 3).as_bytes());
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
fn what_is_broken_is_named_with_its_line() {
    let find = |path: &str, text: &str| broken(path, text.as_bytes()).map(|b| format!("{}: {}", b.line, b.what)).unwrap_or_default();
    assert_eq!(find("a.rs", "fn a() {\n    if x {\n        1;\n}\n\nfn b() {}\n"), "2: \"{\" is never closed");
    assert_eq!(find("a.ts", "const a = [1, 2;\n"), "1: \"[\" is never closed");
    assert_eq!(find("a.py", "def a(:\n    pass\n"), "1: \"(\" is never closed");
    assert_eq!(find("a.json", "{\"a\": 1,}\n"), "1: can't read \",\"");
    assert_eq!(find("a.go", "package a\n\nfunc a() {\n}\n}\n"), "5: nothing opens this \"}\"");
    assert_eq!(find("a.rs", "fn a() {}\n"), "");
    assert_eq!(find("a.xyz", "((("), "");
}

#[test]
fn a_promise_is_kept_however_it_is_formatted() {
    let text = "impl Queue {\n    /// fn old(&self)\n    pub fn next(\n        &self,\n        wait: u64,\n    ) -> Option<Job> {\n        None\n    }\n}\n";
    let has = |promised: &str| holds("a.rs", text.as_bytes(), promised);
    assert!(has("pub fn next(&self, wait: u64) -> Option<Job>"));
    assert!(has("pub fn next(&self, wait: u64) -> Option<Job>;"));
    assert!(has("pub fn next(&self, wait: u64) -> Option<Job> { todo!() }"));
    assert!(has("impl Queue {\n    pub fn next(&self, wait: u64) -> Option<Job> { … }\n}"));
    assert!(!has("pub fn next(&self) -> Option<Job>"));
    assert!(!has("pub fn next(&self, wait: u64)"));
    assert!(!has("fn old(&self)"));
    assert!(!has(""));
    assert!(holds("a.ts", b"export interface A {\n  x: string;\n  y: number\n}\n", "interface A { x: string; y: number; }"));
    assert!(holds("a.py", b"async def go(a, *, b=1):\n    pass\n", "async def go(a, *, b=1): ..."));
    assert!(holds("notes.txt", b"GET  /api/x", "GET /api/x"));
}
