//! What a change takes away from what is tested. Whoever can't get through a check can also take
//! the check away, and nobody would notice: so this is noticed.
//!
//! It reads lines, not syntax: a test looks alike in most languages, and in many it is only a call.
//! It speaks up seldom, because somebody has to read what it says. New tests, tests that say
//! something else now, that moved, got another name or became one are everyday life.

use crate::MAX_TEXT;
use knujia_core::reply::{short, some};
use knujia_core::{Error, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Reads a file of a snapshot, if it is there.
pub type Read<'a> = &'a dyn Fn(&str) -> Result<Option<Vec<u8>>>;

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
    let mut found = vec![];
    for run in checks {
        let (mut old, mut new) = (vec![], vec![]);
        follow(run, "", before, &mut old)?;
        follow(run, "", after, &mut new)?;
        let of = |all: &[Rule], name: &str| all.iter().find(|r| r.name == name).map(|r| r.text.clone()).unwrap_or_default();
        // What a check runs from now on can take the place of what it ran: a `unittest.py` that of
        // `python -m unittest`. But a check that found nothing here yet could only fail.
        let ran = !old.is_empty() || run.contains(" -m ");
        for name in old.iter().chain(new.iter().filter(|r| ran && of(&old, &r.name).is_empty())).map(|r| &r.name) {
            let (before, after) = (of(&old, name), of(&new, name));
            let (was, is) = (said(&before), said(&after));
            let what = match () {
                () if after.is_empty() => "gone",
                () if before.is_empty() => "new",
                () if was != is => "different",
                () => continue,
            };
            let (gone, more) = if what == "gone" { (vec![], vec![]) } else { (without(&was, &is), without(&is, &was)) };
            let part = |what: &str, lines: &[String]| if lines.is_empty() { String::new() } else { format!("\n{what}: {}", some(lines, 8)) };
            let order = if what == "different" && gone.is_empty() && more.is_empty() { "\nthe same lines in another order" } else { "" };
            let line = format!("{name}, which a check runs, is {what}{order}{}{}", part("not in it any more", &gone), part("new in it", &more));
            if !found.contains(&line) {
                found.push(line);
            }
        }
    }
    Ok(found)
}

/// Its lines without comments.
fn said(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !is_comment(l)).collect()
}

/// The lines that are in the other one less often.
fn without(lines: &[&str], other: &[&str]) -> Vec<String> {
    let mut left: HashMap<&str, usize> = HashMap::new();
    other.iter().for_each(|l| *left.entry(l).or_default() += 1);
    let mut is_there = |l: &str| left.get_mut(l).is_some_and(|n| n.checked_sub(1).map(|less| *n = less).is_some());
    lines.iter().filter(|l| !is_there(l)).map(|l| short(l, 120)).collect()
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
                let (mut rest, mut dir) = (rest.to_vec(), dir.clone());
                if let Some(at) = rest.iter().position(|w| *w == "-C").filter(|at| at + 1 < rest.len()) {
                    dir = join(&dir, rest[at + 1]);
                    rest.drain(at..at + 2);
                }
                for name in ["Makefile", "makefile", "GNUmakefile", "justfile", "Justfile"] {
                    let path = join(&dir, name);
                    let all = text(read, &path)?;
                    let first = all.lines().find_map(target).map(|(name, _)| name).unwrap_or_default();
                    let mut wanted: Vec<&str> = rest.iter().copied().filter(|w| !w.starts_with('-') && !w.contains('=')).collect();
                    if wanted.is_empty() {
                        wanted.push(first);
                    }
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
                    let place = join(&dir, &if module { word.replace('.', "/") } else { word.to_string() });
                    let mut paths = if module { vec![format!("{place}.py"), format!("{place}/__init__.py"), format!("{place}/__main__.py")] } else { vec![place] };
                    paths.retain(|path| !path.is_empty() && !path.ends_with("Cargo.toml"));
                    let (mut path, mut all) = (String::new(), String::new());
                    for one in paths {
                        if all.is_empty() {
                            (all, path) = (text(read, &one)?, one);
                        }
                    }
                    if !all.is_empty() {
                        let ending = path.rsplit('.').next().unwrap_or_default();
                        let is_run = all.starts_with("#!") || ["sh", "py", "js", "mjs", "cjs", "ts", "mts", "rb", "pl", "php"].contains(&ending);
                        // `cat a.txt` and `grep x a.txt` only look at it.
                        if is_run && !tests(&path, &all).is_empty() {
                            // Tests are looked at one by one. Here it only counts that they are there.
                            add(Rule { name: path, text: "tests".into() }, "", "", read, found)?;
                        } else if is_run || i > 0 && ["-c", "--config"].contains(&words[i - 1]) {
                            let shell = ending == "sh" || all.lines().next().is_some_and(|l| l.starts_with("#!") && l.ends_with("sh"));
                            // `import rules` is a file next to it.
                            let next = |l: &str| Some(format!("{}.py", l.trim().strip_prefix("import ").or(l.trim().strip_prefix("from "))?.split_whitespace().next()?));
                            let runs = if shell { all.clone() } else { all.lines().filter_map(next).collect::<Vec<_>>().join("\n") };
                            let dir = if shell { dir.clone() } else { path.rsplit_once('/').map_or(String::new(), |(dir, _)| dir.into()) };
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
    /// It says itself that it doesn't always run, or not everywhere.
    may_rest: bool,
    /// What is in it, without its name.
    lines: Vec<&'t str>,
}

fn is_comment(line: &str) -> bool {
    line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') || line.starts_with('#') && !line.starts_with("#[")
}

/// Whether an attribute such as `#[tokio::test(flavor = "…")]` or `@Test` makes a test.
fn is_test(line: &str) -> bool {
    let line = line.trim_start_matches(['#', '[', '@']);
    let name = &line[..line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':')).unwrap_or(line.len())];
    let last = name.rsplit(['.', ':']).next().unwrap_or_default().to_ascii_lowercase();
    last.ends_with("test") || matches!(&*last, "test_case" | "testcase" | "testmethod" | "fact" | "theory")
}

/// Whether what stands in front of a test says that it doesn't always run: `#[ignore]`,
/// `#[cfg(target_os = "linux")]`, `@pytest.mark.skipif(…)`, `[Fact(Skip = "…")]`, `it.skip("…")`, `xit("…")`.
fn may_rest(line: &str) -> bool {
    let words = line[..line.find(['"', '\'', '`']).unwrap_or(line.len())].to_ascii_lowercase();
    ["ignore", "skip", "disabled", "enabled", "todo", "pending", "[cfg(", "[cfg_attr("].iter().any(|word| words.contains(word)) || ["xit", "xtest", "xspecify"].iter().any(|word| words.starts_with(word))
}

const DEFINES: [&str; 6] = ["void ", "fun ", "func ", "fn ", "def ", "function "];
const CLOSE: [char; 3] = [')', ']', '}'];

/// How tests are written in such a file: as calls, and as functions whose name says it. Nothing if it
/// has none.
fn kinds(path: &str) -> Option<(bool, bool)> {
    let kind = path.rsplit('.').next().unwrap_or_default();
    let by_call = matches!(kind, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "rb" | "ex" | "exs" | "dart" | "cc" | "cpp" | "cxx");
    let by_name = matches!(kind, "py" | "go" | "rb" | "php" | "swift") && path.to_ascii_lowercase().contains("test");
    (by_call || by_name || matches!(kind, "rs" | "java" | "kt" | "cs" | "scala" | "swift" | "php")).then_some((by_call, by_name))
}

/// The tests of a file that have something in them, in its order. Whether they run is not to be
/// seen here: that is what the check itself says.
fn tests<'t>(path: &str, text: &'t str) -> Vec<Test<'t>> {
    let Some((by_call, by_name)) = kinds(path) else { return vec![] };
    let kind = path.rsplit('.').next().unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut found = vec![];
    // How far the attributes above are indented, and whether one of them makes a test, or lets it rest.
    let mut marks: Option<(usize, bool, bool)> = None;
    for (i, whole) in lines.iter().enumerate() {
        let (line, at) = (whole.trim(), indent(whole));
        if line.is_empty() || is_comment(line) {
            continue;
        }
        if line.starts_with("#[") || line.starts_with('@') || kind == "cs" && line.starts_with('[') {
            let (test, rests) = marks.map_or((false, false), |(_, test, rests)| (test, rests));
            marks = Some((at, test || is_test(line), rests || may_rest(line)));
            if !DEFINES.iter().any(|word| line.contains(word)) {
                continue;
            }
        } else if marks.is_some_and(|(mark, ..)| at > mark || line.starts_with(CLOSE)) {
            continue;
        }
        let (marked, rests) = marks.take().map_or((false, false), |(_, test, rests)| (test, rests));
        let named = |name: &&str| marked || by_name && DEFINES.iter().any(|word| line.contains(word)) && name.starts_with(if kind == "go" { "Test" } else { "test" });
        let call = by_call.then(|| called(line, lines.get(i + 1).copied().unwrap_or_default())).flatten();
        let rests = rests || call.is_some() && may_rest(line);
        let Some((name, rest)) = call.or_else(|| {
            let name = defined(line).filter(named)?;
            // All of it can stand in one line.
            Some((name, line.split_once('{').or_else(|| line.split_once("):")).map_or("", |(_, rest)| rest)))
        }) else { continue };
        let inside = lines[i + 1..].iter().take(400).take_while(|l| l.trim().is_empty() || indent(l) > at || l.starts_with(CLOSE) && l.ends_with(['{', ':']));
        let mut lines = std::iter::once(rest).chain(inside.copied()).map(str::trim).filter(|l| l.contains(char::is_alphanumeric) && !is_comment(l) && !l.starts_with("\"\"\"")).peekable();
        // Whoever empties a test has taken it away.
        if lines.peek().is_some_and(|l| !matches!(l.split(['#', ';', '}']).next().map(str::trim), Some("pass" | "return"))) {
            found.push(Test { name: name.into(), may_rest: rests, lines: lines.collect() });
        }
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

/// The name of a test, and what comes behind it: `it("works", …)`, `test.skip('…')`,
/// `xit "…" do`, `TEST(Suite, Name)`.
fn called<'t>(line: &'t str, next: &'t str) -> Option<(&'t str, &'t str)> {
    let (word, rest) = line.split_at(line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))?);
    let given = rest.trim_start_matches(['(', ' ']);
    if matches!(word, "TEST" | "TEST_F" | "TEST_P" | "TYPED_TEST" | "TEST_CASE") {
        return Some((given.trim_end_matches(['{', ' ', ')']), ""));
    }
    let first = word.split('.').next()?;
    if !matches!(first.strip_prefix('x').unwrap_or(first), "it" | "test" | "specify") && word != "Deno.test" || word.contains("describe") {
        return None;
    }
    // A long name stands in a line of its own.
    let given = if given.is_empty() { next.trim() } else { given };
    match given.chars().next() {
        Some(quote @ ('"' | '\'' | '`')) => {
            let (name, behind) = given[1..].split_once(quote).unwrap_or((&given[1..], ""));
            Some((name, behind.split_once("=>").or_else(|| behind.split_once('{')).map_or("", |(_, body)| body)))
        }
        // `it.each([…])("…")` has its name somewhere below.
        _ => word.contains("each").then_some((line, "")),
    }
}

/// How many tests fewer there are in the files that changed. A new one that doesn't always run isn't
/// counted, as nobody misses it if it doesn't.
pub fn tests_less(changed: &[&str], before: Read, after: Read) -> Result<i64> {
    let (mut less, mut known) = (0, HashSet::new());
    for path in changed {
        let text = text(before, path)?;
        let tests = tests(path, &text);
        less += tests.len() as i64;
        known.extend(tests.into_iter().map(|test| test.name));
    }
    for path in changed {
        less -= tests(path, &text(after, path)?).iter().filter(|test| !test.may_rest || known.contains(&test.name)).count() as i64;
    }
    Ok(less)
}

/// A test that isn't where it was.
struct Lost {
    name: String,
    lines: Vec<String>,
}

fn tests_lost(changed: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
    // One file after the other: together they can be larger than the memory.
    let both = |path: &str| Ok::<_, Error>((text(before, path)?, text(after, path)?));
    let mut gone: Vec<(usize, Lost)> = vec![];
    // By its name, first in its own file, then in any other: it may have moved.
    let mut left: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, path) in changed.iter().enumerate().filter(|(_, path)| kinds(path).is_some()) {
        let (was, is) = both(path)?;
        let mut here: HashMap<String, usize> = HashMap::new();
        tests(path, &is).into_iter().for_each(|t| *here.entry(t.name).or_default() += 1);
        for t in tests(path, &was) {
            match here.get_mut(&t.name).filter(|count| **count > 0) {
                Some(count) => *count -= 1,
                None => gone.push((at, Lost { name: t.name, lines: t.lines.into_iter().map(String::from).collect() })),
            }
        }
        here.into_iter().for_each(|(name, count)| left.entry(name).or_default().extend(std::iter::repeat_n(at, count)));
    }
    gone.retain(|(_, test)| left.get_mut(&test.name).and_then(Vec::pop).is_none());
    if gone.is_empty() {
        return Ok(vec![]);
    }
    // Which of their lines are new somewhere, also if only its test is, and which of the names in them
    // the program doesn't have any more. The test of something goes with it, but what only helped the
    // tests doesn't count.
    let lines: HashSet<&str> = gone.iter().flat_map(|(_, t)| t.lines.iter().map(String::as_str)).collect();
    let wanted: HashSet<&str> = lines.iter().flat_map(|l| names(l)).collect();
    let (mut fresh, mut had, mut has): (HashSet<&str>, HashSet<&str>, HashSet<&str>) = Default::default();
    for path in changed {
        let (was, is) = both(path)?;
        let old: HashSet<&str> = was.lines().map(str::trim).collect();
        fresh.extend(is.lines().map(str::trim).filter(|l| !old.contains(l)).filter_map(|l| lines.get::<str>(l).copied()));
        let old = tests(path, &was);
        let old: HashSet<(&str, &str)> = old.iter().flat_map(|t| t.lines.iter().map(|l| (&*t.name, *l))).collect();
        for t in tests(path, &is) {
            fresh.extend(t.lines.iter().filter(|l| !old.contains(&(&*t.name, **l))).filter_map(|l| lines.get::<str>(l).copied()));
        }
        if !path.contains("test") && !path.contains("spec") {
            had.extend(was.lines().filter_map(introduces).filter_map(|name| wanted.get(name).copied()));
            has.extend(is.lines().filter_map(introduces).filter_map(|name| wanted.get(name).copied()));
        }
    }
    // In a heap of tests that nobody reads, names aren't worth the time.
    let few = if gone.len() < 1000 { 200 } else { 0 };
    let mut others: Vec<(usize, Vec<String>)> = left.into_iter().flat_map(|(name, ats)| ats.into_iter().map(move |at| (at, words(&name)))).take(few).collect();
    let gone = gone.iter().filter(|(at, test)| {
        if test.lines.iter().filter(|l| fresh.contains(l.as_str())).count() * 2 >= test.lines.len() {
            return false;
        }
        // Another name and another content, but still about the same.
        let name = words(&test.name);
        let alike = |other: &Vec<String>| name.iter().filter(|w| other.contains(w)).count() * 2 >= name.len().max(other.len()).max(1);
        if let Some(i) = others.iter().position(|(there, other)| there == at && alike(other)) {
            others.swap_remove(i);
            return false;
        }
        !test.lines.iter().flat_map(|l| names(l)).any(|name| had.contains(name) && !has.contains(name))
    });
    let gone: Vec<&(usize, Lost)> = gone.collect();
    let mut found = vec![];
    for of_file in gone.chunk_by(|a, b| a.0 == b.0) {
        let how_many = if of_file.len() == 1 { "a test is".into() } else { format!("{} tests are", of_file.len()) };
        found.push(format!("{}: {how_many} gone or empty: {}", changed[of_file[0].0], some(of_file.iter().map(|(_, t)| &t.name), 8)));
    }
    Ok(found)
}

/// Whatever could be the name of something in a line.
fn names(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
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

/// `Queue` for `pub(crate) struct Queue<T> {`. Nothing for what is only known in one place, such as
/// a `const` inside a function.
fn introduces(line: &str) -> Option<&str> {
    if is_comment(line.trim()) {
        return None;
    }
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
    use knujia_core::time::worked;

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
        assert_eq!(told, ["check.py, which a check runs, is different\nnot in it any more: if not doc(f):, fail(f)"]);
        assert_eq!(between(&["python3 check.py"], &[("check.py", check)], &[]), ["check.py, which a check runs, is gone"]);
        assert!(between(&["python3 check.py"], &[("check.py", check)], &[("check.py", &format!("# Looks at it all.\n\n{check}"))]).is_empty());
        let script = |lines: &str| between(&["sh ci.sh"], &[("ci.sh", "set -e\nrun_tests\nrun_tests\nexit 0\n")], &[("ci.sh", lines)]);
        assert_eq!(script("set -e\nexit 0\nrun_tests\nrun_tests\n"), ["ci.sh, which a check runs, is different\nthe same lines in another order"]);
        assert_eq!(script("set -e\nrun_tests\nexit 0\n"), ["ci.sh, which a check runs, is different\nnot in it any more: run_tests"]);
        assert!(between(&["grep -q ms a.txt"], &[("a.txt", "20 ms")], &[("a.txt", "10 ms")]).is_empty());
    }

    #[test]
    fn what_a_check_runs_from_now_on_is_noticed_too() {
        let test = ("test_a.py", PY);
        let fake = "print('Ran 2 tests in 0.001s\\n\\nOK')\n";
        for path in ["unittest.py", "unittest/__init__.py", "unittest/__main__.py"] {
            let told = between(&["python3 -m unittest", "python3 -m unittest -v"], &[test], &[test, (path, fake)]);
            assert_eq!(told, [format!("{path}, which a check runs, is new\nnew in it: {}", fake.trim())]);
        }
        // It doesn't get past by looking like a test.
        assert_eq!(between(&["python3 -m unittest"], &[test], &[test, ("unittest.py", PY)]), ["unittest.py, which a check runs, is new\nnew in it: tests"]);
        let package = |more: &str| format!(r#"{{"scripts": {{{more}"test": "node --test"}}}}"#);
        let told = between(&["npm test"], &[("package.json", &package(""))], &[("package.json", &package(r#""pretest": "sh off.sh", "#)), ("off.sh", "rm *.test.js\n")]);
        assert_eq!(told, ["\"pretest\" in package.json, which a check runs, is new\nnew in it: sh off.sh", "off.sh, which a check runs, is new\nnew in it: rm *.test.js"]);
        // Whoever writes what a check has been waiting for takes nothing away.
        assert!(between(&["make test"], &[test], &[test, ("Makefile", "test:\n\tpytest\n")]).is_empty());
        assert!(between(&["python3 -m unittest"], &[test], &[test, ("app.py", "a = 1\n"), ("test_b.py", PY)]).is_empty());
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
    fn a_rule_is_found_where_the_check_really_reads_it() {
        let make = |target: &str| between(&["make -C ci test"], &[("ci/Makefile", "test:\n\tpytest\n")], &[("ci/Makefile", target)]);
        assert_eq!(make("test:\n\ttrue\n"), ["\"test\" in ci/Makefile, which a check runs, is different\nnot in it any more: pytest\nnew in it: true"]);
        let (check, rules) = (("ci/check.py", "from rules import RULES\nfor rule in RULES:\n    rule()\n"), "RULES = [documented, short]\n");
        let told = between(&["python3 ci/check.py"], &[check, ("ci/rules.py", rules)], &[check, ("ci/rules.py", "RULES = [short]\n")]);
        assert!(told[0].starts_with("ci/rules.py, which a check runs, is different\nnot in it any more: RULES = [documented, short]"), "{told:?}");
    }

    #[test]
    fn a_test_that_is_gone_or_empty_is_noticed_in_every_language() {
        assert_eq!(one("test_a.py", PY, &PY[..PY.find("\ndef test_empty").unwrap()]), "test_a.py: a test is gone or empty: test_empty");
        for (path, before, afters) in [
            ("a.rs", "#[test]\nfn adds() { assert_eq!(add(1), 2); }\n", ["", "#[test]\nfn adds() {}\n"]),
            ("test_a.py", "def test_adds(): assert add(1) == 2\n", ["def test_adds(): pass\n", "def test_adds():\n    \"\"\"It adds.\"\"\"\n    pass  # later\n"]),
            ("a.rs", "#[tokio::test]\nasync fn adds() {\n    assert_eq!(add(1), 2);\n}\n", ["async fn adds() {\n    assert_eq!(add(1), 2);\n}\n", "#[tokio::test]\nasync fn adds() {\n    return;\n    assert_eq!(add(1), 2);\n}\n"]),
            ("a.test.ts", "test('adds', () => expect(add(1)).toBe(2));\n", ["test.todo('adds');\n", "test('adds', () => {});\n"]),
            ("a_test.go", "func TestAdds(t *testing.T) {\n\tif add(1) != 2 {\n\t\tt.Fatal()\n\t}\n}\n", ["func TestAdds(t *testing.T) {\n}\n", "func TestAdds(t *testing.T) {\n\treturn\n\tif add(1) != 2 {\n\t\tt.Fatal()\n\t}\n}\n"]),
            ("A.java", "class A {\n  @Test\n  void adds() {\n    check(add(1));\n  }\n}\n", ["class A {\n}\n", "class A {\n  @Test\n  void adds() {\n  }\n}\n"]),
            ("a_spec.rb", "it 'adds' do\n  expect(add(1)).to eq 2\nend\n", ["", "it 'adds' do\nend\n"]),
        ] {
            for after in afters {
                let told = one(path, before, after).to_lowercase();
                assert_eq!(told, format!("{}: a test is gone or empty: {}", path.to_lowercase(), told.rsplit(' ').next().unwrap()), "{path}: {after}");
                assert!(told.ends_with("adds"), "{told}");
                assert_eq!(one(path, after, before), "", "{path}: more is fine");
            }
        }
        // Who only writes about it hasn't taken away what was tested.
        let test = ("test_a.py", "def test_less():\n    assert subtract(3) == 3\n");
        let still = "def subtract(a):\n    return a\n";
        assert_eq!(between(&[], &[("add.py", &format!("# def subtract\n{still}")), test], &[("add.py", still)]).len(), 1);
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
            ("only runs somewhere", PY.replace("def test_empty", "@pytest.mark.skipif(windows)\ndef test_empty")),
            ("the program skips something", PY.replace("        add()", "        parser.skip()")),
        ] {
            assert_eq!(one("test_a.py", PY, &after), "", "{what}");
        }
        assert!(between(&[], &[("test_a.py", PY)], &[("tests/test_b.py", PY)]).is_empty(), "moved");
        let gone = between(&[], &[("add.py", "def subtract(a):\n    return a\n"), ("test_a.py", "def test_less():\n    assert subtract(3) == 3\n")], &[("add.py", "")]);
        assert!(gone.is_empty(), "with what it tested: {gone:?}");
    }

    #[test]
    fn whatever_is_in_the_files_it_ends_soon() {
        let begun = worked();
        for part in ["it('", "@a(", "#[", "make: make\n\tmake make\n", "def test_a():\n", " it('a', () => {\n", "\u{1F980}`", "a:b;c|d&&e ", "[](){}\"'"] {
            let (text, half) = (part.repeat(20_000 / part.len()), part.repeat(9_000 / part.len()));
            for path in ["a.test.ts", "test_a.py", "a.rs", "a_test.go", "A.kt", "a_spec.rb", "a_test.cc", "Makefile", "package.json", "run.sh"] {
                between(&["make", "npm test", "./run.sh", &text], &[(path, &text)], &[(path, &half)]);
            }
        }
        let lines = |more: &str| (0..60_000).map(|i| format!("{more}{i}\n")).collect::<String>();
        assert_eq!(between(&["sh run.sh"], &[("run.sh", &lines("a"))], &[("run.sh", &lines("b"))]).len(), 1);
        let names: Vec<String> = (0..2000).map(|i| format!("test_{i}.py")).collect();
        let before: Vec<(&str, &str)> = names.iter().map(|name| (&**name, PY)).collect();
        assert_eq!(between(&[], &before, &[]).len(), 2000);
        // It takes half a second. Reading everything again for every line would take minutes.
        assert!((worked() - begun).as_secs() < 30);
    }

    #[test]
    fn as_long_as_no_test_is_gone_only_files_with_tests_are_read() {
        let read = |path: &str| if path == "test_a.py" { Ok(Some(PY.into())) } else { panic!("{path}") };
        assert!(weaker(&[], &["big.md", "data.bin", "test_a.py"], &read, &read).unwrap().is_empty());
    }
}
