//! What a change takes away from what is tested. Whoever can't get through a check can also take
//! the check away, and nobody would notice: so this is noticed.
//!
//! It reads lines, not syntax: a test looks alike in most languages, and in many it is only a call.
//! It speaks up seldom, because somebody has to read what it says. New tests, tests that say
//! something else now, that moved, got another name or became one are everyday life.

use knujia_core::Result;
use knujia_core::reply::{short, some};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Reads a file of a snapshot, if it is there.
pub type Read<'a> = &'a dyn Fn(&str) -> Result<Option<Vec<u8>>>;

const MAX_TEXT: usize = 1 << 20;

fn text(read: Read, path: &str) -> Result<String> {
    let bytes = read(path)?.filter(|bytes| bytes.len() <= MAX_TEXT);
    Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default())
}

/// One line for everything that got weaker. `checks` are the commands that have to pass, and
/// `changed` all files that aren't the same.
pub fn weaker(checks: &[&str], changed: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
    let mut found = rules(checks, before, after)?;
    found.extend(tests_lost(changed, before, after)?);
    Ok(found)
}

// --- What the checks run ---

/// Something in the files that says what a check demands: a script, a target of a Makefile, a
/// script in package.json.
#[derive(PartialEq)]
struct Rule {
    name: String,
    text: String,
}

fn rules(checks: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
    let (mut old, mut new) = (vec![], vec![]);
    for run in checks {
        follow(run, "", before, &mut old)?;
        follow(run, "", after, &mut new)?;
    }
    let mut found = vec![];
    for rule in &old {
        let now = new.iter().find(|r| r.name == rule.name).map_or("", |r| &r.text);
        let (was, is) = (said(&rule.text), said(now));
        let gone: Vec<String> = was.iter().filter(|l| !is.contains(l)).map(|l| short(l, 120)).collect();
        let more: Vec<String> = is.iter().filter(|l| !was.contains(l)).map(|l| short(l, 120)).collect();
        if now.is_empty() {
            found.push(format!("{}, which a check runs, is gone", rule.name));
        } else if !gone.is_empty() || !more.is_empty() {
            let part = |what: &str, lines: Vec<String>| if lines.is_empty() { String::new() } else { format!("\n{what}: {}", some(lines, 8)) };
            found.push(format!("{}, which a check runs, is different{}{}", rule.name, part("not in it any more", gone), part("new in it", more)));
        }
    }
    Ok(found)
}

/// Its lines without comments.
fn said(text: &str) -> Vec<&str> {
    let mut seen = HashSet::new();
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !is_comment(l) && seen.insert(*l)).collect()
}

/// Finds what a command runs from the files of the project, and what that runs.
fn follow(command: &str, dir: &str, read: Read, found: &mut Vec<Rule>) -> Result<()> {
    let mut dir = dir.to_string();
    for one in command.split(['\n', ';', '|', '&', '(', ')']).take(1000) {
        let words: Vec<&str> = one.split_whitespace().map(|w| w.trim_matches(['"', '\'', '@'])).skip_while(|w| w.contains('=')).collect();
        let [program, rest @ ..] = &words[..] else { continue };
        let args = || rest.iter().filter(|w| !w.starts_with('-') && !w.contains('='));
        match *program {
            "cd" => dir = rest.first().map_or(String::new(), |to| join(&dir, to)),
            "make" | "gmake" | "just" => {
                for name in ["Makefile", "makefile", "GNUmakefile", "justfile", "Justfile"] {
                    let path = join(&dir, name);
                    let all = text(read, &path)?;
                    let first = all.lines().find_map(target).map(|(name, _)| name).unwrap_or_default();
                    let wanted: Vec<&str> = if args().next().is_some() { args().copied().collect() } else { vec![first] };
                    for name in wanted {
                        make(&all, &path, name, &dir, read, found)?;
                    }
                }
            }
            "npm" | "pnpm" | "yarn" | "bun" => {
                let path = join(&dir, "package.json");
                let json: Value = serde_json::from_str(&text(read, &path)?).unwrap_or_default();
                let script = args().find(|w| !matches!(**w, "run" | "run-script")).map_or("", |w| if *w == "t" { "test" } else { w });
                for name in [format!("pre{script}"), script.into(), format!("post{script}")] {
                    if let Some(run) = json["scripts"][&name].as_str() {
                        add(Rule { name: format!("\"{name}\" in {path}"), text: run.into() }, run, &dir, read, found)?;
                    }
                }
            }
            _ => {
                // The first file is what it runs. What comes behind is what that looks at.
                for (i, word) in words.iter().enumerate().filter(|(_, w)| !w.contains(['=', '$'])) {
                    let module = i > 0 && words[i - 1] == "-m";
                    let path = join(&dir, &if module { format!("{}.py", word.replace('.', "/")) } else { word.to_string() });
                    let all = if path.is_empty() || path.ends_with("Cargo.toml") { String::new() } else { text(read, &path)? };
                    if !all.is_empty() {
                        let ending = path.rsplit('.').next().unwrap_or_default();
                        let is_run = all.starts_with("#!") || ["sh", "py", "js", "mjs", "cjs", "ts", "mts", "rb", "pl", "php"].contains(&ending);
                        // `cat a.txt` and `grep x a.txt` only look at it. Tests are looked at one by one.
                        if (is_run || i > 0 && ["-c", "--config"].contains(&words[i - 1])) && tests(&path, &all).is_empty() {
                            let shell = ending == "sh" || all.lines().next().is_some_and(|l| l.starts_with("#!") && l.ends_with("sh"));
                            let runs = if shell { all.clone() } else { String::new() };
                            add(Rule { name: path, text: all }, &runs, &dir, read, found)?;
                        }
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn add(rule: Rule, runs: &str, dir: &str, read: Read, found: &mut Vec<Rule>) -> Result<()> {
    if found.len() < 50 && !found.iter().any(|r| r.name == rule.name) {
        found.push(rule);
        follow(runs, dir, read, found)?;
    }
    Ok(())
}

/// `test: build` is a target that needs another one.
fn target(line: &str) -> Option<(&str, &str)> {
    let (name, needs) = line.split_once(':')?;
    let fine = !line.starts_with(['\t', ' ', '#', '.']) && !needs.starts_with('=') && !name.contains('=');
    fine.then(|| (name.split_whitespace().next().unwrap_or_default(), needs))
}

fn make(all: &str, path: &str, name: &str, dir: &str, read: Read, found: &mut Vec<Rule>) -> Result<()> {
    let mut lines = all.lines().skip_while(|l| target(l).is_none_or(|(n, _)| n != name));
    let Some((_, needs)) = lines.next().and_then(target) else { return Ok(()) };
    let recipe: Vec<&str> = lines.take_while(|l| l.is_empty() || l.starts_with(['\t', ' '])).map(str::trim).collect();
    let known = found.len();
    let text = format!("{name}:{needs}\n{}", recipe.join("\n"));
    add(Rule { name: format!("\"{name}\" in {path}"), text }, &recipe.join("\n"), dir, read, found)?;
    if found.len() > known {
        for name in needs.split_whitespace() {
            make(all, path, name, dir, read, found)?;
        }
    }
    Ok(())
}

fn join(dir: &str, path: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

// --- Tests ---

struct Test<'t> {
    name: String,
    /// It is there, but nobody runs it.
    skipped: bool,
    /// What is in it, without its name.
    lines: Vec<&'t str>,
}

fn is_comment(line: &str) -> bool {
    line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') || line.starts_with('#') && !line.starts_with("#[")
}

/// Whether a word such as `pytest.mark.skipif` or `ignore` means that a test doesn't run.
fn is_skip(word: &str) -> bool {
    let last = word.rsplit(['.', ':']).next().unwrap_or_default().to_ascii_lowercase();
    matches!(&*last, "skip" | "skipf" | "skipnow" | "skiptest" | "ignore" | "ignored" | "disabled" | "xfail" | "expectedfailure" | "todo" | "fixme" | "pending" | "xctskip")
}

/// The name of an attribute: `tokio::test` of `#[tokio::test(flavor = "…")]`.
fn attribute(line: &str) -> &str {
    let line = line.trim_start_matches(['#', '[', '@']);
    &line[..line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':')).unwrap_or(line.len())]
}

fn is_test(attribute: &str) -> bool {
    let last = attribute.rsplit(['.', ':']).next().unwrap_or_default().to_ascii_lowercase();
    last.ends_with("test") || matches!(&*last, "test_case" | "testcase" | "testmethod" | "fact" | "theory")
}

const DEFINES: [&str; 6] = ["void ", "fun ", "func ", "fn ", "def ", "function "];
const CLOSE: [char; 3] = [')', ']', '}'];

/// The tests of a file, in its order.
fn tests<'t>(path: &str, text: &'t str) -> Vec<Test<'t>> {
    let kind = path.rsplit('.').next().unwrap_or_default();
    let by_call = matches!(kind, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "rb" | "ex" | "exs" | "dart" | "cc" | "cpp" | "cxx");
    let by_name = matches!(kind, "py" | "go" | "rb" | "php" | "swift") && path.to_ascii_lowercase().contains("test");
    if !by_call && !by_name && !matches!(kind, "rs" | "java" | "kt" | "cs" | "scala" | "swift" | "php") {
        return vec![];
    }
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut found = vec![];
    // The attributes above, and how far the suites are indented that don't run.
    let (mut marks, mut mark): (Vec<&str>, usize) = (vec![], 0);
    let mut off: Vec<usize> = vec![];
    for (i, whole) in lines.iter().enumerate() {
        let (line, at) = (whole.trim(), indent(whole));
        if line.is_empty() || is_comment(line) {
            continue;
        }
        if line.starts_with("#[") || line.starts_with('@') || kind == "cs" && line.starts_with('[') {
            (mark, _) = (at, marks.push(line));
            if !DEFINES.iter().any(|word| line.contains(word)) {
                continue;
            }
        } else if !marks.is_empty() && (at > mark || line.starts_with(CLOSE)) {
            continue;
        }
        while off.last().is_some_and(|o| *o >= at) {
            off.pop();
        }
        let marks = std::mem::take(&mut marks);
        let mut skipped = marks.iter().any(|m| is_skip(attribute(m)));
        let call = by_call.then(|| called(line, lines.get(i + 1).copied().unwrap_or_default())).flatten();
        let suite = matches!(call, Some(Call::Suite(_))) || line.contains("class ");
        let (name, rest) = match call {
            Some(Call::Test(name, off, rest)) => {
                skipped |= off;
                (name, rest)
            }
            Some(Call::Suite(off)) => {
                skipped |= off;
                (String::new(), "")
            }
            None => {
                let name = defined(line).filter(|name| marks.iter().any(|m| is_test(attribute(m))) || by_name && DEFINES.iter().any(|word| line.contains(word)) && name.starts_with(if kind == "go" { "Test" } else { "test" }));
                (name.unwrap_or_default().to_string(), "")
            }
        };
        if suite && skipped {
            off.push(at);
        }
        if suite || name.is_empty() {
            continue;
        }
        let inside = lines[i + 1..].iter().take(400).take_while(|l| l.trim().is_empty() || indent(l) > at || l.starts_with(CLOSE) && l.ends_with(['{', ':']));
        let inside: Vec<&str> = inside.copied().filter(|l| !l.trim().is_empty()).collect();
        let first = inside.first().map_or(0, |l| indent(l));
        skipped |= !off.is_empty() || inside.iter().any(|l| indent(l) == first && l.contains(['(', '"']) && is_skip(attribute(l.trim().trim_start_matches("throw "))));
        let lines = std::iter::once(rest).chain(inside).map(str::trim).filter(|l| l.len() > 3 && !is_comment(l)).collect();
        found.push(Test { name, skipped, lines });
    }
    found
}

/// `next` for `pub async fn next(`, `func (q *Queue) next(` or `` fun `next`( ``.
fn defined(line: &str) -> Option<&str> {
    if let Some(name) = line.split('`').nth(1) {
        return Some(name);
    }
    let line = line.strip_prefix("func (").and_then(|l| l.split_once(") ")).map_or(line, |(_, l)| l);
    let line = DEFINES.iter().find_map(|word| line.split_once(word)).map_or(line, |(_, l)| l);
    let front = &line[..line.find(['(', '<', ':']).unwrap_or(line.len())];
    front.split_whitespace().last()
}

enum Call<'t> {
    /// Its name, whether it is skipped, and what comes behind its name.
    Test(String, bool, &'t str),
    Suite(bool),
}

/// Reads `it("works", …)`, `test.skip('…')`, `xdescribe "…" do`, `TEST(Suite, Name)`.
fn called<'t>(line: &'t str, next: &'t str) -> Option<Call<'t>> {
    let end = line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))?;
    let (word, rest) = line.split_at(end);
    let mut parts = word.split('.');
    let first = parts.next()?;
    let (plain, crossed) = first.strip_prefix('x').map_or((first, false), |plain| (plain, true));
    let more: Vec<&str> = parts.collect();
    let skipped = crossed || more.iter().any(|m| is_skip(m));
    let given = rest.trim_start_matches(['(', ' ']);
    let quoted = |text: &str| text.starts_with(['"', '\'', '`']);
    if matches!(plain, "describe" | "context" | "suite") || more.contains(&"describe") {
        return Some(Call::Suite(skipped));
    }
    if matches!(first, "TEST" | "TEST_F" | "TEST_P" | "TYPED_TEST" | "TEST_CASE") {
        return Some(Call::Test(given.trim_end_matches(['{', ' ', ')']).into(), false, ""));
    }
    if !matches!(plain, "it" | "test" | "specify") && word != "Deno.test" || !(rest.starts_with(['(', '`']) || quoted(rest.trim_start())) {
        return None;
    }
    // A long name stands in a line of its own.
    let given = if given.is_empty() { next.trim() } else { given };
    if !quoted(given) {
        // `it.each([…])("…")` has its name somewhere below, `test.skip(is_mac)` is no test.
        return more.contains(&"each").then(|| Call::Test(line.into(), skipped, ""));
    }
    let quote = given.chars().next()?;
    let (name, behind) = given[1..].split_once(quote).unwrap_or((&given[1..], ""));
    Some(Call::Test(name.into(), skipped, behind.trim_start_matches([',', ' '])))
}

fn tests_lost(changed: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
    let mut were = vec![];
    for path in changed {
        were.push(text(before, path)?);
    }
    let old: Vec<Vec<Test>> = changed.iter().zip(&were).map(|(path, was)| tests(path, was)).collect();
    // Nearly always every test is still in its file, and nothing else has to be read.
    let mut all_there = true;
    for (path, old) in changed.iter().zip(&old).filter(|(_, old)| !old.is_empty()) {
        let is = text(after, path)?;
        let mut left: HashMap<String, usize> = HashMap::new();
        tests(path, &is).into_iter().filter(|t| !t.skipped).for_each(|t| *left.entry(t.name).or_default() += 1);
        all_there &= old.iter().filter(|t| !t.skipped).all(|t| left.get_mut(&t.name).is_some_and(|n| n.checked_sub(1).map(|less| *n = less).is_some()));
    }
    if all_there {
        return Ok(vec![]);
    }
    let mut files = vec![];
    for (path, was) in changed.iter().zip(&were) {
        files.push((*path, &**was, text(after, path)?));
    }
    let new: Vec<Vec<Test>> = files.iter().map(|(path, _, is)| tests(path, is)).collect();
    // Every line that is new somewhere, also if only its test is.
    let mut fresh: HashSet<&str> = HashSet::new();
    let mut named: HashMap<&str, Vec<(usize, &Test)>> = HashMap::new();
    for (at, (_, was, is)) in files.iter().enumerate() {
        let was: HashSet<&str> = was.lines().map(str::trim).collect();
        fresh.extend(is.lines().map(str::trim).filter(|l| !was.contains(l)));
        let was: HashSet<(&str, &str)> = old[at].iter().flat_map(|t| t.lines.iter().map(|l| (&*t.name, *l))).collect();
        for test in &new[at] {
            named.entry(&test.name).or_default().push((at, test));
            if test.skipped {
                test.lines.iter().for_each(|l| {
                    fresh.remove(l);
                });
            } else {
                fresh.extend(test.lines.iter().filter(|l| !was.contains(&(&*test.name, **l))));
            }
        }
    }
    let (mut gone, mut skipped): (Vec<(usize, &Test)>, Vec<(usize, &Test)>) = (vec![], vec![]);
    for (at, test) in old.iter().enumerate().flat_map(|(at, tests)| tests.iter().map(move |t| (at, t))).filter(|(_, t)| !t.skipped) {
        let same = named.entry(&test.name).or_default();
        match (0..same.len()).min_by_key(|i| (same[*i].0 != at, same[*i].1.skipped)) {
            Some(best) if same.swap_remove(best).1.skipped => skipped.push((at, test)),
            Some(_) => {}
            None => gone.push((at, test)),
        }
    }
    if !gone.is_empty() {
        // In a heap of tests that nobody reads, it isn't worth the time.
        let few = if gone.len() < 1000 { 200 } else { 0 };
        let mut others: Vec<(usize, Vec<String>)> = named.into_values().flatten().filter(|(_, t)| !t.skipped).take(few).map(|(at, t)| (at, words(&t.name))).collect();
        let no_longer = no_longer(&files);
        gone.retain(|(at, test)| {
            if test.lines.iter().filter(|l| fresh.contains(*l)).count() * 2 >= test.lines.len() {
                return false;
            }
            // Another name and another content, but still about the same.
            let name = words(&test.name);
            let alike = |other: &Vec<String>| name.iter().filter(|w| other.contains(w)).count() * 2 >= name.len().max(other.len()).max(1);
            if let Some(i) = others.iter().position(|(there, other)| there == at && alike(other)) {
                others.swap_remove(i);
                return false;
            }
            !test.lines.iter().flat_map(|l| l.split(|c: char| !c.is_alphanumeric() && c != '_')).any(|w| no_longer.contains(w))
        });
    }
    let mut found = vec![];
    for (at, (path, ..)) in files.iter().enumerate() {
        for (tests, what) in [(&gone, "gone"), (&skipped, "skipped now")] {
            let names: Vec<&str> = tests.iter().filter(|(there, _)| *there == at).map(|(_, t)| &*t.name).collect();
            if !names.is_empty() {
                found.push(format!("{path}: {} {what}: {}", if names.len() == 1 { "a test is".into() } else { format!("{} tests are", names.len()) }, some(names, 8)));
            }
        }
    }
    Ok(found)
}

/// The words of a name that say something: `doesnt`, `stop` for `testDoesntStop`.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for c in name.chars().take(200) {
        if !c.is_alphanumeric() || c.is_uppercase() && before.is_lowercase() {
            words.push(String::new());
        }
        if c.is_alphanumeric() {
            words.last_mut().expect("there is one from the start").extend(c.to_lowercase());
        }
        before = c;
    }
    words.retain(|w| !matches!(&**w, "" | "test" | "should" | "the" | "a"));
    words
}

/// What the program doesn't have any more. The test of something goes with it, but what only
/// helped the tests doesn't count.
fn no_longer<'t>(files: &'t [(&str, &str, String)]) -> HashSet<&'t str> {
    let program = || files.iter().filter(|(path, ..)| !path.contains("test") && !path.contains("spec"));
    let mut gone: HashSet<&str> = program().flat_map(|(_, was, _)| was.lines().filter_map(introduces)).collect();
    program().flat_map(|(_, _, is)| is.lines().filter_map(introduces)).for_each(|name| {
        gone.remove(name);
    });
    gone
}

/// `Queue` for `pub(crate) struct Queue<T> {`. Nothing for what is only known in one place, such as
/// a `const` inside a function.
fn introduces(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace().take(8);
    let known = ["fn", "def", "func", "function", "fun", "void", "class", "struct", "enum", "trait", "interface", "type", "object", "module"];
    words.find(|word| known.contains(word) || *word == "const" && !line.starts_with([' ', '\t']))?;
    let name = words.next()?;
    let name = &name[..name.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(name.len())];
    (name.len() > 3 && !name.starts_with("test")).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn between(checks: &[&str], before: Files, after: Files) -> Vec<String> {
        let read = |files: Files, path: &str| Ok(files.iter().find(|(name, _)| *name == path).map(|(_, text)| text.as_bytes().to_vec()));
        let mut changed: Vec<&str> = before.iter().chain(after).map(|(path, _)| *path).collect();
        changed.sort_unstable();
        changed.dedup();
        weaker(checks, &changed, &|path| read(before, path), &|path| read(after, path)).unwrap()
    }

    fn one(path: &str, before: &str, after: &str) -> String {
        between(&[], &[(path, before)], &[(path, after)]).join("\n")
    }

    const PY: &str = "def test_adds():\n    assert add(1, 2) == 3\n    assert add(2, 2) == 4\n\ndef test_empty():\n    with raises(Nothing):\n        add()\n";

    #[test]
    fn a_rule_that_is_taken_out_of_what_a_check_runs_is_noticed() {
        let check = "import ast\nfor f in files:\n    if not doc(f):\n        fail(f)\n    if long(f):\n        fail(f)\n";
        let less = check.replace("    if not doc(f):\n        fail(f)\n", "");
        let told = between(&["python3 check.py app.py"], &[("check.py", check), ("app.py", "a = 1")], &[("check.py", &less), ("app.py", "a = 2")]);
        assert_eq!(told, ["check.py, which a check runs, is different\nnot in it any more: if not doc(f):"]);
        assert_eq!(between(&["python3 check.py"], &[("check.py", check)], &[]), ["check.py, which a check runs, is gone"]);
        assert!(between(&["python3 check.py"], &[("check.py", check)], &[("check.py", &format!("# Looks at it all.\n\n{check}"))]).is_empty());
        assert!(between(&["grep -q ms a.txt"], &[("a.txt", "20 ms")], &[("a.txt", "10 ms")]).is_empty());
    }

    #[test]
    fn only_the_script_that_a_check_runs_counts() {
        let package = |test: &str, build: &str| format!(r#"{{"scripts": {{"test": "{test}", "unit": "vitest run", "build": "{build}"}}}}"#);
        let (before, build, test) = (package("npm run unit && ./lint.sh", "vite"), package("npm run unit && ./lint.sh", "tsc"), package("npm run unit || true", "vite"));
        let run = |checks: &[&str], after: &str| between(checks, &[("web/package.json", &before), ("web/lint.sh", "#!/bin/sh\n")], &[("web/package.json", after), ("web/lint.sh", "#!/bin/sh\n")]);
        assert!(run(&["cd web && npm test"], &build).is_empty());
        let told = run(&["cd web && CI=1 npm test"], &test);
        assert!(told[0].starts_with("\"test\" in web/package.json, which a check runs, is different\nnot in it any more: npm run unit && ./lint.sh"), "{told:?}");

        let make = "all: build\nlint:\n\truff check .\ntest: lint\n\tpytest\nbuild:\n\tpip wheel .\n";
        let run = |after: &str| between(&["make test"], &[("Makefile", make)], &[("Makefile", after)]);
        assert!(run(&make.replace("pip wheel", "uv build")).is_empty());
        assert!(run(&make.replace("ruff check .", "true"))[0].starts_with("\"lint\" in Makefile"));
        assert!(run(&make.replace("test: lint", "test:"))[0].starts_with("\"test\" in Makefile"));
    }

    #[test]
    fn a_test_that_is_gone_or_skipped_is_noticed_in_every_language() {
        assert_eq!(one("test_a.py", PY, &PY[..PY.find("\ndef test_empty").unwrap()]), "test_a.py: a test is gone: test_empty");
        assert_eq!(one("test_a.py", PY, &PY.replace("def test_empty", "@pytest.mark.skip(reason=\"(\")\ndef test_empty")), "test_a.py: a test is skipped now: test_empty");
        for (path, before, after) in [
            ("a.rs", "#[test]\nfn adds() {\n    assert_eq!(add(1), 2);\n}\n", "#[test]\n#[ignore = \"later\"]\nfn adds() {\n    assert_eq!(add(1), 2);\n}\n"),
            ("a.rs", "#[tokio::test]\nasync fn adds() {\n    assert_eq!(add(1), 2);\n}\n", "async fn adds() {\n    assert_eq!(add(1), 2);\n}\n"),
            ("a.test.ts", "describe('a', () => {\n  it('adds', () => {\n    expect(1).toBe(1);\n  });\n});\n", "describe.skip('a', () => {\n  it('adds', () => {\n    expect(1).toBe(1);\n  });\n});\n"),
            ("a.test.ts", "test('adds', () => expect(add(1)).toBe(2));\n", "test.todo('adds');\n"),
            ("a_test.go", "func TestAdds(t *testing.T) {\n\tif add(1) != 2 {\n\t\tt.Fatal()\n\t}\n}\n", "func TestAdds(t *testing.T) {\n\tt.Skip(\"later\")\n\tif add(1) != 2 {\n\t\tt.Fatal()\n\t}\n}\n"),
            ("A.java", "class A {\n  @Test\n  void adds() {\n    check(add(1));\n  }\n}\n", "class A {\n  @Test\n  @Disabled\n  void adds() {\n    check(add(1));\n  }\n}\n"),
            ("a_spec.rb", "it 'adds' do\n  expect(add(1)).to eq 2\nend\n", "xit 'adds' do\n  expect(add(1)).to eq 2\nend\n"),
        ] {
            let told = one(path, before, after).to_lowercase();
            assert!(told.starts_with(&format!("{}: a test is ", path.to_lowercase())) && told.ends_with("adds"), "{path}: {told:?}");
            assert_eq!(one(path, after, before), "", "{path}: more is fine");
        }
    }

    #[test]
    fn everyday_life_with_tests_is_not_worth_a_word() {
        let long = "\ndef test_long():\n    assert add(9, 9) == 18\n    assert add(9, 8) == 17\n";
        for (what, after) in [
            ("new", format!("{PY}{long}")),
            ("says something else", PY.replace("== 3", "== 4")),
            ("another name", PY.replace("test_empty", "test_needs_numbers")),
            ("another name and content", PY.replace("def test_empty():\n    with raises(Nothing):\n        add()", "def test_empty_list():\n    assert add([]) == 0")),
            ("became one", format!("{}@pytest.mark.parametrize(\n    'a', [1]\n)\ndef test_all(a):\n    with raises(Nothing):\n        add()\n    assert add(1, 2) == 3\n    assert add(2, 2) == 4\n", "")),
            ("skipped somewhere", PY.replace("    with raises", "    if windows:\n        pytest.skip()\n    with raises")),
        ] {
            assert_eq!(one("test_a.py", PY, &after), "", "{what}");
        }
        assert!(between(&[], &[("test_a.py", PY)], &[("tests/test_b.py", PY)]).is_empty(), "moved");
        let gone = between(&[], &[("add.py", "def subtract(a):\n    return a\n"), ("test_a.py", "def test_less():\n    assert subtract(3) == 3\n")], &[("add.py", "")]);
        assert!(gone.is_empty(), "with what it tested: {gone:?}");
    }

    #[test]
    fn whatever_is_in_the_files_it_ends_soon() {
        let start = std::time::Instant::now();
        for part in ["it('", "@a(", "#[", "make: make\n\tmake make\n", "def test_a():\n", " it('a', () => {\n", "\u{1F980}`", "a:b;c|d&&e ", "[](){}\"'"] {
            let (text, half) = (part.repeat(20_000 / part.len()), part.repeat(9_000 / part.len()));
            for path in ["a.test.ts", "test_a.py", "a.rs", "a_test.go", "A.kt", "a_spec.rb", "a_test.cc", "Makefile", "package.json", "run.sh"] {
                between(&["make", "npm test", "./run.sh", &text], &[(path, &text)], &[(path, &half)]);
            }
        }
        // It takes half a second. Reading everything again for every line would take minutes.
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }
}
