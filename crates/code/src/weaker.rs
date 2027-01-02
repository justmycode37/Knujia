//! What a change takes away from what is tested. Whoever can't get through a check can also take
//! the check away, and nobody would notice: so this is noticed.
//!
//! It reads lines, not syntax: a test looks alike in most languages, and in many it is only a call.
//! It speaks up seldom, because somebody has to read what it says. New tests, tests that say
//! something else now, that moved, got another name or became one are everyday life.

use crate::MAX_TEXT;
use knujia_core::reply::{short, some};
use knujia_core::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Reads a file of a snapshot, if it is there.
pub type Read<'a> = &'a dyn Fn(&str) -> Result<Option<Vec<u8>>>;

fn text(read: Read, path: &str) -> Result<String> {
    let bytes = read(path)?.filter(|bytes| bytes.len() <= MAX_TEXT);
    Ok(bytes
        .map(|bytes| String::from_utf8(bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()))
        .unwrap_or_default())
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

/// Bounded per-snapshot file cache for [`follow`]: remembers both found files and misses so
/// repeated tokens, flags, Makefiles, and helper scripts never walk the snapshot twice.
struct RuleCache<'a> {
    read: Read<'a>,
    entries: HashMap<String, Option<Rc<str>>>,
    bytes: usize,
}

const MAX_RULE_CACHE_ENTRIES: usize = 4096;
const MAX_RULE_CACHE_BYTES: usize = 4 * MAX_TEXT;

impl<'a> RuleCache<'a> {
    fn new(read: Read<'a>) -> Self {
        Self { read, entries: HashMap::new(), bytes: 0 }
    }

    fn get(&mut self, path: &str) -> Result<Option<Rc<str>>> {
        if let Some(hit) = self.entries.get(path) {
            return Ok(hit.clone());
        }
        let body = text(self.read, path)?;
        if body.is_empty() {
            if self.entries.len() < MAX_RULE_CACHE_ENTRIES && self.bytes + path.len() <= MAX_RULE_CACHE_BYTES {
                self.bytes += path.len();
                self.entries.insert(path.into(), None);
            }
            return Ok(None);
        }
        let rc: Rc<str> = body.into();
        let cost = path.len() + rc.len();
        if self.entries.len() < MAX_RULE_CACHE_ENTRIES && self.bytes + cost <= MAX_RULE_CACHE_BYTES {
            self.bytes += cost;
            self.entries.insert(path.into(), Some(Rc::clone(&rc)));
        }
        Ok(Some(rc))
    }
}

fn rules(checks: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
    let mut found = vec![];
    let (mut before_cache, mut after_cache) = (RuleCache::new(before), RuleCache::new(after));
    for run in checks {
        let (mut old, mut new) = (vec![], vec![]);
        follow(run, "", &mut before_cache, &mut old)?;
        follow(run, "", &mut after_cache, &mut new)?;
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

fn is_clean_rel(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.ends_with('/') && !path.contains("//") && path.split('/').all(|p| !matches!(p, "." | ".."))
}

/// Finds what a command runs from the files of the project, and what that runs.
fn follow(command: &str, dir: &str, cache: &mut RuleCache, found: &mut Vec<Rule>) -> Result<()> {
    let mut dir = dir.to_string();
    let mut words: Vec<&str> = Vec::new();
    for one in command.split(['\n', ';', '|', '&', '(', ')']).take(1000) {
        words.clear();
        words.extend(one.split_whitespace().map(|w| w.trim_matches(['"', '\'', '@'])).skip_while(|w| w.contains('=')));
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
                    let Some(all) = cache.get(&path)? else { continue };
                    let first = all.lines().find_map(target).map(|(name, _)| name).unwrap_or_default();
                    let mut wanted: Vec<&str> = rest.iter().copied().filter(|w| !w.starts_with('-') && !w.contains('=')).collect();
                    if wanted.is_empty() {
                        wanted.push(first);
                    }
                    for name in wanted {
                        make(&all, &path, name, &dir, cache, found)?;
                    }
                }
            }
            "npm" | "pnpm" | "yarn" | "bun" => {
                let path = join(&dir, "package.json");
                let Some(raw) = cache.get(&path)? else { continue };
                let json: Value = serde_json::from_str(&raw).unwrap_or_default();
                let script = args().find(|w| !matches!(**w, "run" | "run-script")).map_or("", |w| if *w == "t" { "test" } else { w });
                for name in [format!("pre{script}"), script.into(), format!("post{script}")] {
                    if let Some(run) = json["scripts"][&name].as_str() {
                        add(Rule { name: format!("\"{name}\" in {path}"), text: run.into() }, run, &dir, cache, found)?;
                    }
                }
            }
            _ => {
                // The first file is what it runs. What comes behind is what that looks at.
                for (i, word) in words.iter().enumerate().filter(|(_, w)| !w.contains(['=', '$'])) {
                    let module = i > 0 && words[i - 1] == "-m";
                    let hit = if module {
                        let place = join(&dir, &word.replace('.', "/"));
                        let mut matched = None;
                        for suffix in [".py", "/__init__.py", "/__main__.py"] {
                            let candidate = format!("{place}{suffix}");
                            if !candidate.is_empty()
                                && !candidate.ends_with("Cargo.toml")
                                && let Some(all) = cache.get(&candidate)?
                            {
                                matched = Some((candidate, all));
                                break;
                            }
                        }
                        matched
                    } else {
                        let owned;
                        let candidate: &str = if dir.is_empty() && is_clean_rel(word) {
                            word
                        } else {
                            owned = join(&dir, word);
                            &owned
                        };
                        if !candidate.is_empty()
                            && !candidate.ends_with("Cargo.toml")
                            && let Some(all) = cache.get(candidate)?
                        {
                            Some((candidate.to_string(), all))
                        } else {
                            None
                        }
                    };
                    if let Some((path, all)) = hit {
                        if found.len() < 50 && !found.iter().any(|r| r.name == path) {
                            let ending = path.rsplit('.').next().unwrap_or_default();
                            let is_run = all.starts_with("#!") || ["sh", "py", "js", "mjs", "cjs", "ts", "mts", "rb", "pl", "php"].contains(&ending);
                            // `cat a.txt` and `grep x a.txt` only look at it.
                            if is_run && has_tests(&path, &all) {
                                // Tests are looked at one by one. Here it only counts that they are there.
                                add(Rule { name: path, text: "tests".into() }, "", "", cache, found)?;
                            } else if is_run || i > 0 && ["-c", "--config"].contains(&words[i - 1]) {
                                let shell = ending == "sh" || all.lines().next().is_some_and(|l| l.starts_with("#!") && l.ends_with("sh"));
                                // `import rules` is a file next to it.
                                let next = |l: &str| Some(format!("{}.py", l.trim().strip_prefix("import ").or(l.trim().strip_prefix("from "))?.split_whitespace().next()?));
                                let runs = if shell { all.to_string() } else { all.lines().filter_map(next).collect::<Vec<_>>().join("\n") };
                                let dir = if shell { dir.clone() } else { path.rsplit_once('/').map_or(String::new(), |(dir, _)| dir.into()) };
                                add(Rule { name: path, text: all.to_string() }, &runs, &dir, cache, found)?;
                            }
                        }
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn add(rule: Rule, runs: &str, dir: &str, cache: &mut RuleCache, found: &mut Vec<Rule>) -> Result<()> {
    if found.len() < 50 && !found.iter().any(|r| r.name == rule.name) {
        found.push(rule);
        follow(runs, dir, cache, found)?;
    }
    Ok(())
}

/// `test: build` is a target that needs another one.
fn target(line: &str) -> Option<(&str, &str)> {
    let (name, needs) = line.split_once(':')?;
    let fine = !line.starts_with(['\t', ' ', '#', '.']) && !needs.starts_with('=') && !name.contains('=');
    fine.then(|| (name.split_whitespace().next().unwrap_or_default(), needs))
}

fn make(all: &str, path: &str, name: &str, dir: &str, cache: &mut RuleCache, found: &mut Vec<Rule>) -> Result<()> {
    let mut lines = all.lines().skip_while(|l| target(l).is_none_or(|(n, _)| n != name));
    let Some((_, needs)) = lines.next().and_then(target) else { return Ok(()) };
    let recipe: Vec<&str> = lines.take_while(|l| l.is_empty() || l.starts_with(['\t', ' '])).map(str::trim).collect();
    let known = found.len();
    let text = format!("{name}:{needs}\n{}", recipe.join("\n"));
    add(Rule { name: format!("\"{name}\" in {path}"), text }, &recipe.join("\n"), dir, cache, found)?;
    if found.len() > known {
        for name in needs.split_whitespace() {
            make(all, path, name, dir, cache, found)?;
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

fn is_comment(line: &str) -> bool {
    line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') || line.starts_with('#') && !line.starts_with("#[")
}

fn starts_with_ascii_ci(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let first = needle[0].to_ascii_lowercase();
    let rest = &needle[1..];
    haystack.len() >= needle.len()
        && haystack[..=haystack.len() - needle.len()]
            .iter()
            .enumerate()
            .any(|(i, b)| b.to_ascii_lowercase() == first && haystack[i + 1..i + needle.len()].eq_ignore_ascii_case(rest))
}

/// Whether an attribute such as `#[tokio::test(flavor = "…")]` or `@Test` makes a test.
fn is_test(line: &str) -> bool {
    let line = line.trim_start_matches(['#', '[', '@']);
    let name = &line[..line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':')).unwrap_or(line.len())];
    let last = name.rsplit(['.', ':']).next().unwrap_or_default().as_bytes();
    last.len() >= 4 && last[last.len() - 4..].eq_ignore_ascii_case(b"test")
        || [b"test_case".as_slice(), b"testcase", b"testmethod", b"fact", b"theory"]
            .iter()
            .any(|word| last.eq_ignore_ascii_case(word))
}

/// Whether what stands in front of a test says that it doesn't always run: `#[ignore]`,
/// `#[cfg(target_os = "linux")]`, `@pytest.mark.skipif(…)`, `[Fact(Skip = "…")]`, `it.skip("…")`, `xit("…")`.
fn may_rest(line: &str) -> bool {
    let end = line.as_bytes().iter().position(|b| matches!(b, b'"' | b'\'' | b'`')).unwrap_or(line.len());
    let words = &line.as_bytes()[..end];
    if starts_with_ascii_ci(words, b"xit") || starts_with_ascii_ci(words, b"xtest") || starts_with_ascii_ci(words, b"xspecify") {
        return true;
    }
    for (i, b) in words.iter().enumerate() {
        let rest = &words[i..];
        let hit = match b.to_ascii_lowercase() {
            b'i' => starts_with_ascii_ci(rest, b"ignore"),
            b's' => starts_with_ascii_ci(rest, b"skip"),
            b'd' => starts_with_ascii_ci(rest, b"disabled"),
            b'e' => starts_with_ascii_ci(rest, b"enabled"),
            b't' => starts_with_ascii_ci(rest, b"todo"),
            b'p' => starts_with_ascii_ci(rest, b"pending"),
            b'[' => starts_with_ascii_ci(rest, b"[cfg(") || starts_with_ascii_ci(rest, b"[cfg_attr("),
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

const DEFINES: [&str; 6] = ["void ", "fun ", "func ", "fn ", "def ", "function "];
const CLOSE: [char; 3] = [')', ']', '}'];

/// Single-pass equivalent of `DEFINES.iter().any(|word| line.contains(word))`.
fn has_define(line: &str) -> bool {
    let b = line.as_bytes();
    for i in 2..b.len() {
        if b[i] != b' ' {
            continue;
        }
        let hit = match b[i - 1] {
            b'f' => i >= 3 && &b[i - 3..i] == b"def",
            b'n' => &b[i - 2..i] == b"fn"
                || i >= 3 && &b[i - 3..i] == b"fun"
                || i >= 8 && &b[i - 8..i] == b"function",
            b'c' => i >= 4 && &b[i - 4..i] == b"func",
            b'd' => i >= 4 && &b[i - 4..i] == b"void",
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

/// How tests are written in such a file: as calls, and as functions whose name says it. Nothing if it
/// has none.
fn kinds(path: &str) -> Option<(bool, bool)> {
    let kind = path.rsplit('.').next().unwrap_or_default();
    let by_call = matches!(kind, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "rb" | "ex" | "exs" | "dart" | "cc" | "cpp" | "cxx");
    let by_name = matches!(kind, "py" | "go" | "rb" | "php" | "swift") && contains_ascii_ci(path.as_bytes(), b"test");
    (by_call || by_name || matches!(kind, "rs" | "java" | "kt" | "cs" | "scala" | "swift" | "php")).then_some((by_call, by_name))
}

/// Yields `(line, remainder)` matching `str::lines()` without collecting a `Vec`.
fn next_line(text: &str) -> Option<(&str, &str)> {
    if text.is_empty() {
        return None;
    }
    match text.find('\n') {
        Some(at) => Some((text[..at].strip_suffix('\r').unwrap_or(&text[..at]), &text[at + 1..])),
        None => Some((text, "")),
    }
}

/// Visits the non-empty tests of a file in order without allocating a `Vec` of lines or test bodies.
/// Returning `false` stops early.
fn scan_tests<'t>(path: &str, text: &'t str, mut on_test: impl FnMut(&'t str, bool, &mut dyn Iterator<Item = &'t str>) -> bool) {
    let Some((by_call, by_name)) = kinds(path) else { return };
    let kind = path.rsplit('.').next().unwrap_or_default();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let name_prefix = if kind == "go" { "Test" } else { "test" };
    // How far the attributes above are indented, and whether one of them makes a test, or lets it rest.
    let mut marks: Option<(usize, bool, bool)> = None;
    let mut rem = text;
    while let Some((whole, tail)) = next_line(rem) {
        rem = tail;
        let trimmed_start = whole.trim_start();
        let at = whole.len() - trimmed_start.len();
        let line = trimmed_start.trim_end();
        if line.is_empty() || is_comment(line) {
            continue;
        }
        if line.starts_with("#[") || line.starts_with('@') || kind == "cs" && line.starts_with('[') {
            let (test, rests) = marks.map_or((false, false), |(_, test, rests)| (test, rests));
            marks = Some((at, test || is_test(line), rests || may_rest(line)));
            if !has_define(line) {
                continue;
            }
        } else if marks.is_some_and(|(mark, ..)| at > mark || line.starts_with(CLOSE)) {
            continue;
        }
        let (marked, rests) = marks.take().map_or((false, false), |(_, test, rests)| (test, rests));
        let call = by_call.then(|| called(line, next_line(rem).map_or("", |(l, _)| l))).flatten();
        let rests = rests || call.is_some() && may_rest(line);
        let Some((name, rest)) = call.or_else(|| {
            if !marked && (!by_name || !has_define(line)) {
                return None;
            }
            let name = defined(line).filter(|name| marked || name.starts_with(name_prefix))?;
            // All of it can stand in one line.
            Some((name, line.split_once('{').or_else(|| line.split_once("):")).map_or("", |(_, rest)| rest)))
        }) else { continue };
        let inside = rem.lines().take(400).take_while(|l| l.trim().is_empty() || indent(l) > at || l.starts_with(CLOSE) && l.ends_with(['{', ':']));
        let mut body = std::iter::once(rest).chain(inside).map(str::trim).filter(|l| l.contains(char::is_alphanumeric) && !is_comment(l) && !l.starts_with("\"\"\"")).peekable();
        // Whoever empties a test has taken it away.
        if body.peek().is_some_and(|l| !matches!(l.split(['#', ';', '}']).next().map(str::trim), Some("pass" | "return")))
            && !on_test(name, rests, &mut body)
        {
            break;
        }
    }
}

fn has_tests(path: &str, text: &str) -> bool {
    let mut found = false;
    scan_tests(path, text, |_, _, _| {
        found = true;
        false
    });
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
    for path in changed.iter().copied().filter(|path| kinds(path).is_some()) {
        let text = text(before, path)?;
        scan_tests(path, &text, |name, _, _| {
            less += 1;
            if !known.contains(name) {
                known.insert(name.to_string());
            }
            true
        });
    }
    for path in changed.iter().copied().filter(|path| kinds(path).is_some()) {
        let text = text(after, path)?;
        scan_tests(path, &text, |name, may_rest, _| {
            if !may_rest || known.contains(name) {
                less -= 1;
            }
            true
        });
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
    let mut gone: Vec<(usize, Lost)> = vec![];
    // By its name, first in its own file, then in any other: it may have moved.
    let mut left: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, path) in changed.iter().enumerate().filter(|(_, path)| kinds(path).is_some()) {
        let (was, is) = (text(before, path)?, text(after, path)?);
        let mut here: HashMap<&str, usize> = HashMap::new();
        scan_tests(path, &is, |name, _, _| {
            *here.entry(name).or_default() += 1;
            true
        });
        scan_tests(path, &was, |name, _, body| {
            match here.get_mut(name).filter(|count| **count > 0) {
                Some(count) => *count -= 1,
                None => gone.push((at, Lost { name: name.into(), lines: body.map(String::from).collect() })),
            }
            true
        });
        for (name, count) in here {
            if count > 0 {
                left.entry(name.into()).or_default().extend(std::iter::repeat_n(at, count));
            }
        }
    }
    gone.retain(|(_, test)| left.get_mut(&test.name).and_then(Vec::pop).is_none());
    if gone.is_empty() {
        return Ok(vec![]);
    }

    // Track per-test fresh line thresholds in O(total lost lines) so we can stop as soon as every
    // lost test is accounted for.
    let mut lines: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut needed: Vec<usize> = Vec::with_capacity(gone.len());
    let mut unrescued = 0usize;
    let (mut min_len, mut max_len) = (usize::MAX, 0usize);
    let mut first_mask = [0u64; 4];
    for (idx, (_, t)) in gone.iter().enumerate() {
        let need = t.lines.len().div_ceil(2);
        needed.push(need);
        if need > 0 {
            unrescued += 1;
        }
        for l in &t.lines {
            let s = l.as_str();
            min_len = min_len.min(s.len());
            max_len = max_len.max(s.len());
            if let Some(&b) = s.as_bytes().first() {
                first_mask[(b >> 6) as usize] |= 1u64 << (b & 63);
            }
            lines.entry(s).or_default().push(idx);
        }
    }
    if unrescued == 0 {
        return Ok(vec![]);
    }

    // Visit files that lost or gained tests first: a renamed or moved test usually lives in one of
    // them, so we can finish without reading unrelated files.
    let mut seen = vec![false; changed.len()];
    let mut order = Vec::with_capacity(changed.len());
    for at in gone.iter().map(|(at, _)| *at).chain(left.values().flat_map(|ats| ats.iter().copied())) {
        if let Some(slot) = seen.get_mut(at)
            && !*slot
        {
            *slot = true;
            order.push(at);
        }
    }
    for (at, already) in seen.iter().enumerate() {
        if !already {
            order.push(at);
        }
    }

    // In a heap of tests that nobody reads, names aren't worth the time.
    let few = if gone.len() < 1000 { 200 } else { 0 };
    let mut others: Vec<(usize, Vec<String>)> = left.into_iter().flat_map(|(name, ats)| ats.into_iter().map(move |at| (at, words(&name)))).take(few).collect();
    if let [(at, test)] = &gone[..] {
        let name = words(&test.name);
        let alike = |other: &Vec<String>| name.iter().filter(|w| other.contains(w)).count() * 2 >= name.len().max(other.len()).max(1);
        if others.iter().any(|(there, other)| there == at && alike(other)) {
            return Ok(vec![]);
        }
    }

    // Which of their lines are new somewhere, also if only its test is.
    let mut fresh: HashSet<&str> = HashSet::new();

    fn mark_fresh<'a>(line: &str, lines: &HashMap<&'a str, Vec<usize>>, fresh: &mut HashSet<&'a str>, needed: &mut [usize], unrescued: &mut usize) {
        if let Some((&canon, owners)) = lines.get_key_value(line)
            && fresh.insert(canon)
        {
            for &idx in owners {
                if needed[idx] > 0 {
                    needed[idx] -= 1;
                    if needed[idx] == 0 {
                        *unrescued -= 1;
                    }
                }
            }
        }
    }

    for at in order {
        let path = changed[at];
        let is = text(after, path)?;
        let mut was: Option<String> = None;

        // Whole-line fresh check: collect only needed lines present in `is`, and load `was` lazily
        // only when at least one candidate exists.
        let mut cand: HashSet<&str> = HashSet::new();
        for l in is.lines().map(str::trim) {
            if l.len() >= min_len
                && l.len() <= max_len
                && l.as_bytes().first().is_some_and(|&b| (first_mask[(b >> 6) as usize] & (1u64 << (b & 63))) != 0)
                && let Some((&line, _)) = lines.get_key_value(l)
                && !fresh.contains(line)
            {
                cand.insert(line);
            }
        }
        if !cand.is_empty() {
            was = Some(text(before, path)?);
            let old_text = was.as_deref().unwrap_or_default();
            for l in old_text.lines().map(str::trim) {
                if cand.remove(l) && cand.is_empty() {
                    break;
                }
            }
            for line in cand {
                mark_fresh(line, &lines, &mut fresh, &mut needed, &mut unrescued);
            }
        }

        // Test-scoped fresh check (preserves single-line inline tests and in-file renames).
        if kinds(path).is_some() && unrescued > 0 {
            let mut test_cand: HashMap<&str, HashSet<&str>> = HashMap::new();
            scan_tests(path, &is, |name, _, body| {
                for l in body {
                    if l.len() >= min_len
                        && l.len() <= max_len
                        && l.as_bytes().first().is_some_and(|&b| (first_mask[(b >> 6) as usize] & (1u64 << (b & 63))) != 0)
                        && let Some((&line, _)) = lines.get_key_value(l)
                        && !fresh.contains(line)
                    {
                        test_cand.entry(name).or_default().insert(line);
                    }
                }
                true
            });
            if !test_cand.is_empty() {
                if was.is_none() {
                    was = Some(text(before, path)?);
                }
                let old_text = was.as_deref().unwrap_or_default();
                scan_tests(path, old_text, |name, _, body| {
                    if let Some(wanted_lines) = test_cand.get_mut(name) {
                        for l in body {
                            if wanted_lines.remove(l) && wanted_lines.is_empty() {
                                test_cand.remove(name);
                                break;
                            }
                        }
                    }
                    !test_cand.is_empty()
                });
                for line in test_cand.into_values().flatten() {
                    mark_fresh(line, &lines, &mut fresh, &mut needed, &mut unrescued);
                }
            }
        }

        if unrescued == 0 {
            return Ok(vec![]);
        }
    }

    let mut remaining: Vec<&(usize, Lost)> = gone
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            if needed[idx] == 0 {
                return None;
            }
            let (at, test) = entry;
            // Another name and another content, but still about the same.
            let name = words(&test.name);
            let alike = |other: &Vec<String>| name.iter().filter(|w| other.contains(w)).count() * 2 >= name.len().max(other.len()).max(1);
            if let Some(i) = others.iter().position(|(there, other)| there == at && alike(other)) {
                others.swap_remove(i);
                return None;
            }
            Some(entry)
        })
        .collect();
    if remaining.is_empty() {
        return Ok(vec![]);
    }

    // Which of the names in the remaining tests the program doesn't have any more. The test of
    // something goes with it, but what only helped the tests doesn't count.
    let mut need_had: HashSet<&str> = remaining
        .iter()
        .flat_map(|(_, test)| test.lines.iter().flat_map(|l| names(l)))
        .filter(|n| n.len() > 3 && !n.starts_with("test"))
        .collect();
    if !need_had.is_empty() {
        let prod_paths: Vec<&str> = changed.iter().copied().filter(|path| !path.contains("test") && !path.contains("spec")).collect();
        for &path in &prod_paths {
            let is = text(after, path)?;
            for name in is.lines().filter_map(introduces) {
                if need_had.remove(name) && need_had.is_empty() {
                    break;
                }
            }
            if need_had.is_empty() {
                break;
            }
        }
        if !need_had.is_empty() {
            let mut gone_names: HashSet<&str> = HashSet::new();
            for &path in &prod_paths {
                let was = text(before, path)?;
                for name in was.lines().filter_map(introduces) {
                    if let Some(canon) = need_had.take(name) {
                        gone_names.insert(canon);
                        if need_had.is_empty() {
                            break;
                        }
                    }
                }
                if need_had.is_empty() {
                    break;
                }
            }
            if !gone_names.is_empty() {
                remaining.retain(|(_, test)| !test.lines.iter().flat_map(|l| names(l)).any(|name| gone_names.contains(name)));
            }
        }
    }

    let mut found = vec![];
    for of_file in remaining.chunk_by(|a, b| a.0 == b.0) {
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
    let trimmed = line.trim();
    if trimmed.is_empty() || is_comment(trimmed) {
        return None;
    }
    let mut words = trimmed.split_whitespace().take(8);
    words.find(|word| {
        matches!(
            *word,
            "fn" | "def" | "func" | "function" | "fun" | "void" | "class" | "struct" | "enum" | "trait" | "interface" | "type" | "object" | "module"
        ) || *word == "const" && !line.starts_with([' ', '\t'])
    })?;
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

    #[test]
    fn tests_less_only_reads_files_with_tests() {
        let read = |path: &str| if path == "suite.rs" { Ok(Some(b"#[test]\nfn ok() { assert!(true); }\n".to_vec())) } else { panic!("{path}") };
        let changed = ["big.md", "data.json", "Cargo.lock", "Cargo.toml", "cfg.yaml", "page.html", "style.css", "app.py", "main.go", "suite.rs"];
        assert_eq!(tests_less(&changed, &read, &read).unwrap(), 0);
    }

    #[test]
    fn tests_lost_pass_two_skips_before_reads_for_unrelated_files() {
        let before = |path: &str| match path {
            "test_a.py" => Ok(Some(PY.into())),
            "helper.py" => Ok(Some(b"x = 1\n".to_vec())),
            other => panic!("unexpected before read of {other}"),
        };
        let after = |path: &str| match path {
            "test_a.py" => Ok(Some(b"".to_vec())),
            "unrelated.py" | "notes.md" | "data.json" => Ok(Some(b"nothing matching here\n".to_vec())),
            "helper.py" => Ok(Some(b"x = 1\nassert add(1, 2) == 3\nassert add(2, 2) == 4\nwith raises(Nothing):\n    add()\n".to_vec())),
            other => panic!("unexpected after read of {other}"),
        };
        let changed = ["test_a.py", "unrelated.py", "notes.md", "data.json", "helper.py"];
        assert!(weaker(&[], &changed, &before, &after).unwrap().is_empty());
    }

    #[test]
    fn follow_caches_snapshot_reads_for_repeated_tokens_and_helpers() {
        use std::cell::RefCell;

        let script = "#!/bin/sh\nset -e\nsh ci/helper.sh --release --all\nsh ci/helper.sh --release --all\nsh ci/helper.sh --release\n";
        let helper_before = "#!/bin/sh\ncargo test --release --all\n";
        let helper_after = "#!/bin/sh\ncargo test\n";
        let before_counts: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
        let after_counts: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
        let before = |path: &str| {
            *before_counts.borrow_mut().entry(path.into()).or_default() += 1;
            Ok(match path {
                "ci/run.sh" => Some(script.as_bytes().to_vec()),
                "ci/helper.sh" => Some(helper_before.as_bytes().to_vec()),
                _ => None,
            })
        };
        let after = |path: &str| {
            *after_counts.borrow_mut().entry(path.into()).or_default() += 1;
            Ok(match path {
                "ci/run.sh" => Some(script.as_bytes().to_vec()),
                "ci/helper.sh" => Some(helper_after.as_bytes().to_vec()),
                _ => None,
            })
        };
        let found = weaker(&["sh ci/run.sh --release --all", "sh ci/run.sh --release"], &[], &before, &after).unwrap();
        assert_eq!(found.len(), 1);
        for (snapshot, counts) in [("before", before_counts.borrow()), ("after", after_counts.borrow())] {
            for (path, &count) in counts.iter() {
                assert_eq!(count, 1, "{snapshot} read {path:?} {count} times instead of 1");
            }
        }
    }

    /// Verbatim pre-optimization reference implementation for differential equivalence tests.
    mod reference {
        use super::{MAX_TEXT, Read};
        use knujia_core::reply::{short, some};
        use knujia_core::{Error, Result};
        use serde_json::Value;
        use std::collections::{HashMap, HashSet};

        fn text(read: Read, path: &str) -> Result<String> {
            let bytes = read(path)?.filter(|bytes| bytes.len() <= MAX_TEXT);
            Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default())
        }

        pub fn weaker(checks: &[&str], changed: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
            let mut found = rules(checks, before, after)?;
            found.extend(tests_lost(changed, before, after)?);
            Ok(found)
        }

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

        fn said(text: &str) -> Vec<&str> {
            text.lines().map(str::trim).filter(|l| !l.is_empty() && !is_comment(l)).collect()
        }

        fn without(lines: &[&str], other: &[&str]) -> Vec<String> {
            let mut left: HashMap<&str, usize> = HashMap::new();
            other.iter().for_each(|l| *left.entry(l).or_default() += 1);
            let mut is_there = |l: &str| left.get_mut(l).is_some_and(|n| n.checked_sub(1).map(|less| *n = less).is_some());
            lines.iter().filter(|l| !is_there(l)).map(|l| short(l, 120)).collect()
        }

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
                                if is_run && !tests(&path, &all).is_empty() {
                                    add(Rule { name: path, text: "tests".into() }, "", "", read, found)?;
                                } else if is_run || i > 0 && ["-c", "--config"].contains(&words[i - 1]) {
                                    let shell = ending == "sh" || all.lines().next().is_some_and(|l| l.starts_with("#!") && l.ends_with("sh"));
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

        struct Test<'t> {
            name: String,
            may_rest: bool,
            lines: Vec<&'t str>,
        }

        fn is_comment(line: &str) -> bool {
            line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') || line.starts_with('#') && !line.starts_with("#[")
        }

        pub fn is_test(line: &str) -> bool {
            let line = line.trim_start_matches(['#', '[', '@']);
            let name = &line[..line.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':')).unwrap_or(line.len())];
            let last = name.rsplit(['.', ':']).next().unwrap_or_default().to_ascii_lowercase();
            last.ends_with("test") || matches!(&*last, "test_case" | "testcase" | "testmethod" | "fact" | "theory")
        }

        pub fn may_rest(line: &str) -> bool {
            let words = line[..line.find(['"', '\'', '`']).unwrap_or(line.len())].to_ascii_lowercase();
            ["ignore", "skip", "disabled", "enabled", "todo", "pending", "[cfg(", "[cfg_attr("].iter().any(|word| words.contains(word))
                || ["xit", "xtest", "xspecify"].iter().any(|word| words.starts_with(word))
        }

        const DEFINES: [&str; 6] = ["void ", "fun ", "func ", "fn ", "def ", "function "];
        const CLOSE: [char; 3] = [')', ']', '}'];

        pub fn kinds(path: &str) -> Option<(bool, bool)> {
            let kind = path.rsplit('.').next().unwrap_or_default();
            let by_call = matches!(kind, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "rb" | "ex" | "exs" | "dart" | "cc" | "cpp" | "cxx");
            let by_name = matches!(kind, "py" | "go" | "rb" | "php" | "swift") && path.to_ascii_lowercase().contains("test");
            (by_call || by_name || matches!(kind, "rs" | "java" | "kt" | "cs" | "scala" | "swift" | "php")).then_some((by_call, by_name))
        }

        fn tests<'t>(path: &str, text: &'t str) -> Vec<Test<'t>> {
            let Some((by_call, by_name)) = kinds(path) else { return vec![] };
            let kind = path.rsplit('.').next().unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let indent = |line: &str| line.len() - line.trim_start().len();
            let mut found = vec![];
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
                    Some((name, line.split_once('{').or_else(|| line.split_once("):")).map_or("", |(_, rest)| rest)))
                }) else { continue };
                let inside = lines[i + 1..].iter().take(400).take_while(|l| l.trim().is_empty() || indent(l) > at || l.starts_with(CLOSE) && l.ends_with(['{', ':']));
                let mut lines = std::iter::once(rest).chain(inside.copied()).map(str::trim).filter(|l| l.contains(char::is_alphanumeric) && !is_comment(l) && !l.starts_with("\"\"\"")).peekable();
                if lines.peek().is_some_and(|l| !matches!(l.split(['#', ';', '}']).next().map(str::trim), Some("pass" | "return"))) {
                    found.push(Test { name: name.into(), may_rest: rests, lines: lines.collect() });
                }
            }
            found
        }

        fn defined(line: &str) -> Option<&str> {
            if let Some(name) = line.split('`').nth(1) {
                return Some(name);
            }
            let line = line.strip_prefix("func (").and_then(|l| l.split_once(") ")).map_or(line, |(_, l)| l);
            let line = DEFINES.iter().find_map(|word| line.split_once(word)).map_or(line, |(_, l)| l);
            let front = &line[..line.find(['(', '<', ':']).unwrap_or(line.len())];
            front.split_whitespace().last()
        }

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
            let given = if given.is_empty() { next.trim() } else { given };
            match given.chars().next() {
                Some(quote @ ('"' | '\'' | '`')) => {
                    let (name, behind) = given[1..].split_once(quote).unwrap_or((&given[1..], ""));
                    Some((name, behind.split_once("=>").or_else(|| behind.split_once('{')).map_or("", |(_, body)| body)))
                }
                _ => word.contains("each").then_some((line, "")),
            }
        }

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

        struct Lost {
            name: String,
            lines: Vec<String>,
        }

        fn tests_lost(changed: &[&str], before: Read, after: Read) -> Result<Vec<String>> {
            let both = |path: &str| Ok::<_, Error>((text(before, path)?, text(after, path)?));
            let mut gone: Vec<(usize, Lost)> = vec![];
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
            let few = if gone.len() < 1000 { 200 } else { 0 };
            let mut others: Vec<(usize, Vec<String>)> = left.into_iter().flat_map(|(name, ats)| ats.into_iter().map(move |at| (at, words(&name)))).take(few).collect();
            let gone = gone.iter().filter(|(at, test)| {
                if test.lines.iter().filter(|l| fresh.contains(l.as_str())).count() * 2 >= test.lines.len() {
                    return false;
                }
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

        fn names(line: &str) -> impl Iterator<Item = &str> {
            line.split(|c: char| !c.is_alphanumeric() && c != '_')
        }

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
    }

    fn assert_same_bytes(label: &str, checks: &[&str], before: &[(&str, &[u8])], after: &[(&str, &[u8])]) {
        let before_map: HashMap<&str, &[u8]> = before.iter().copied().collect();
        let after_map: HashMap<&str, &[u8]> = after.iter().copied().collect();
        let mut changed: Vec<&str> = before.iter().chain(after).map(|(p, _)| *p).collect();
        changed.sort_unstable();
        changed.dedup();
        let read_before = |path: &str| Ok(before_map.get(path).map(|b| b.to_vec()));
        let read_after = |path: &str| Ok(after_map.get(path).map(|b| b.to_vec()));
        let got_weaker = weaker(checks, &changed, &read_before, &read_after).unwrap();
        let ref_weaker = reference::weaker(checks, &changed, &read_before, &read_after).unwrap();
        assert_eq!(got_weaker, ref_weaker, "weaker mismatch on {label}");
        let got_less = tests_less(&changed, &read_before, &read_after).unwrap();
        let ref_less = reference::tests_less(&changed, &read_before, &read_after).unwrap();
        assert_eq!(got_less, ref_less, "tests_less mismatch on {label}");
    }

    fn assert_same(label: &str, checks: &[&str], before: Files, after: Files) {
        let b: Vec<(&str, &[u8])> = before.iter().map(|(p, s)| (*p, s.as_bytes())).collect();
        let a: Vec<(&str, &[u8])> = after.iter().map(|(p, s)| (*p, s.as_bytes())).collect();
        assert_same_bytes(label, checks, &b, &a);
    }

    #[test]
    fn differential_equivalence_covers_inline_multiline_moved_introduces_skipped_duplicates_and_non_utf8() {
        // 1. Single-line inline tests: renamed in same file, moved to another file, or deleted.
        let inline_rs = "#[test] fn one() { assert_eq!(alpha(1), 2); }\n#[test] fn two() { assert_eq!(beta(2), 3); }\n";
        assert_same("inline rust renamed in same file", &[], &[("a.rs", inline_rs)], &[("a.rs", &inline_rs.replace("fn one()", "fn one_v2()"))]);
        assert_same("inline rust moved and renamed", &[], &[("a.rs", inline_rs)], &[("a.rs", "#[test] fn two() { assert_eq!(beta(2), 3); }\n"), ("b.rs", "#[test] fn moved_one() { assert_eq!(alpha(1), 2); }\n")]);
        assert_same("inline rust deleted", &[], &[("a.rs", inline_rs)], &[("a.rs", "#[test] fn two() { assert_eq!(beta(2), 3); }\n")]);
        assert_same("inline ts renamed", &[], &[("a.test.ts", "test('one', () => expect(alpha(1)).toBe(2));\n")], &[("a.test.ts", "test('renamed', () => expect(alpha(1)).toBe(2));\n")]);
        assert_same("inline py renamed", &[], &[("test_a.py", "def test_one(): assert alpha(1) == 2\n")], &[("test_a.py", "def test_two(): assert alpha(1) == 2\n")]);
        assert_same("inline csharp fact renamed", &[], &[("A.cs", "[Fact] void One() { Check(1); }\n")], &[("A.cs", "[Fact] void Two() { Check(1); }\n")]);

        // 2. Multi-line tests, 50% fresh boundary, and duplicate lines inside one test.
        let multi = "#[tokio::test(flavor = \"multi_thread\")]\nasync fn parses_all() {\n    let a = step_one();\n    let b = step_two();\n    let c = step_three();\n}\n";
        assert_same(
            "multiline 2/3 fresh rescued",
            &[],
            &[("a.rs", multi)],
            &[("a.rs", "#[tokio::test]\nasync fn parses_new() {\n    let a = step_one();\n    let b = step_two();\n    let d = step_four();\n}\n")],
        );
        assert_same(
            "multiline 1/3 fresh lost",
            &[],
            &[("a.rs", multi)],
            &[("a.rs", "#[tokio::test]\nasync fn parses_new() {\n    let a = step_one();\n    let x = other_one();\n    let y = other_two();\n}\n")],
        );
        let dup_inside = "def test_dup():\n    assert same_check()\n    assert same_check()\n    assert unique_tail()\n";
        assert_same(
            "duplicate line inside one test hits 50% threshold",
            &[],
            &[("test_a.py", dup_inside)],
            &[("test_a.py", "def test_other():\n    assert same_check()\n")],
        );

        // 3. Duplicate lines across tests (surviving test vs new test).
        let shared = "def test_keep():\n    assert shared_val() == 1\n\ndef test_drop():\n    assert shared_val() == 1\n";
        assert_same("duplicate line in surviving test does not rescue deleted test", &[], &[("test_a.py", shared)], &[("test_a.py", "def test_keep():\n    assert shared_val() == 1\n")]);
        assert_same(
            "duplicate line in newly added test rescues deleted test",
            &[],
            &[("test_a.py", shared)],
            &[("test_a.py", "def test_keep():\n    assert shared_val() == 1\n\ndef test_brand_new():\n    assert shared_val() == 1\n")],
        );

        // 4. Moved/renamed tests and helper extraction into non-test file.
        assert_same("test body moved to production helper", &[], &[("test_a.py", PY), ("helper.py", "x = 1\n")], &[("test_a.py", ""), ("helper.py", "x = 1\nassert add(1, 2) == 3\nassert add(2, 2) == 4\nwith raises(Nothing):\n    add()\n")]);
        assert_same("duplicate test name count 2 to 1", &[], &[("test_a.py", "def test_x():\n    assert a()\n\ndef test_x():\n    assert b()\n")], &[("test_a.py", "def test_x():\n    assert a()\n")]);

        // 5. `introduces` across production vs test/spec files, empty after, const indentation, short/test names.
        assert_same("introduces rescues when prod file becomes empty", &[], &[("math.py", "def compute_sum(a):\n    return a\n"), ("test_math.py", "def test_sum():\n    assert compute_sum(1) == 1\n")], &[("math.py", ""), ("test_math.py", "")]);
        assert_same("introduces ignores comment-only removal", &[], &[("math.py", "# def compute_sum\ndef compute_sum(a):\n    return a\n"), ("test_math.py", "def test_sum():\n    assert compute_sum(1) == 1\n")], &[("math.py", "def compute_sum(a):\n    return a\n"), ("test_math.py", "")]);
        assert_same("introduces works on rust prod file deleting struct", &[], &[("src/widget.rs", "pub struct Widget {\n    id: u32,\n}\n"), ("tests/widget.rs", "#[test]\nfn builds_widget() {\n    let _w = Widget { id: 1 };\n}\n")], &[("src/widget.rs", "// gone\n"), ("tests/widget.rs", "")]);
        assert_same("introduces ignores test and spec paths", &[], &[("test_helpers.py", "def helper_fn():\n    return 1\n"), ("spec_helpers.rb", "def spec_thing\n  1\nend\n"), ("test_a.py", "def test_one():\n    assert helper_fn() == 1\n\ndef test_two():\n    assert spec_thing() == 1\n")], &[("test_helpers.py", ""), ("spec_helpers.rb", ""), ("test_a.py", "")]);
        assert_same("introduces top-level const vs indented const", &[], &[("cfg.rs", "const LIMIT: usize = 5;\nfn f() {\n    const INNER: usize = 6;\n}\n"), ("tests/cfg.rs", "#[test]\nfn uses_limit() {\n    assert_eq!(LIMIT, 5);\n}\n#[test]\nfn uses_inner() {\n    assert_eq!(INNER, 6);\n}\n")], &[("cfg.rs", "fn f() {}\n"), ("tests/cfg.rs", "")]);
        assert_same("introduces ignores short and test-prefixed symbols", &[], &[("a.py", "def foo():\n    return 1\ndef test_helper():\n    return 2\n"), ("test_a.py", "def test_short():\n    assert foo() == 1\ndef test_prefixed():\n    assert test_helper() == 2\n")], &[("a.py", ""), ("test_a.py", "")]);
        assert_same(
            "mixed gone tests: fresh + alike + introduces + genuinely lost",
            &[],
            &[
                ("prod.py", "def removed_api():\n    return 1\ndef kept_api():\n    return 2\n"),
                (
                    "test_mix.py",
                    "def test_moved_body():\n    assert uniq_body_a()\n\ndef test_empty_case():\n    assert uniq_old_empty()\n\ndef test_removed_api():\n    assert removed_api() == 1\n\ndef test_truly_gone():\n    assert kept_api() == 2\n",
                ),
            ],
            &[
                ("prod.py", "def kept_api():\n    return 2\n"),
                (
                    "test_mix.py",
                    "def test_relocated():\n    assert uniq_body_a()\n\ndef test_empty_case_list():\n    assert completely_new_lines()\n",
                ),
            ],
        );

        // 6. Ignored/skipped tests in `tests_less` (including cross-file move of known test).
        let before_rest = &[
            ("a.rs", "#[test]\nfn known_one() {\n    assert!(true);\n}\n"),
            ("b.rs", "#[test]\nfn kept() {\n    assert!(true);\n}\n"),
            ("docs.md", "# Readme\nnot a test\n"),
        ];
        let after_rest = &[
            ("a.rs", ""),
            ("b.rs", "#[test]\nfn kept() {\n    assert!(true);\n}\n#[ignore]\n#[test]\nfn known_one() {\n    assert!(true);\n}\n#[cfg(target_os = \"linux\")]\n#[test]\nfn brand_new_resting() {\n    assert!(true);\n}\n"),
            ("docs.md", "# Readme updated\n"),
        ];
        assert_same("ignored moved test vs new resting test", &[], before_rest, after_rest);
        assert_same(
            "js skip/xit/todo and quoted skip",
            &[],
            &[("a.test.ts", "it('runs', () => expect(1).toBe(1));\nit('skip header', () => expect(2).toBe(2));\n")],
            &[("a.test.ts", "it.skip('runs', () => expect(1).toBe(1));\nxit('new_skipped', () => expect(3).toBe(3));\nit('skip header', () => expect(2).toBe(2));\n")],
        );

        // 7. Empty files, non-UTF-8 bytes, and > MAX_TEXT files.
        let non_utf8_before: &[u8] = b"#[test]\nfn bad_bytes() {\n    let s = \"\xff\xfe\";\n    assert!(!s.is_empty());\n}\n";
        let non_utf8_after: &[u8] = b"#[test]\nfn bad_bytes_v2() {\n    let s = \"\xff\xfe\";\n    assert!(!s.is_empty());\n}\n";
        let huge = vec![b'x'; MAX_TEXT + 16];
        assert_same_bytes("non-utf8 renamed test", &[], &[("bad.rs", non_utf8_before), ("huge.rs", &huge), ("empty.rs", b"")], &[("bad.rs", non_utf8_after), ("huge.rs", b""), ("empty.rs", b"")]);
        assert_same_bytes("non-utf8 deleted test", &[], &[("bad.rs", non_utf8_before)], &[("bad.rs", b"\xff\xfe\n")]);

        // 8. Check-following: repeated helper scripts, make -C, npm, python -m, cycles, config flags.
        let checks = &["sh ci/run.sh --release --all", "make -C ci test", "cd web && npm test", "python3 -m checker --config ci/cfg.toml"];
        let b_scripts: Files = &[
            ("ci/run.sh", "#!/bin/sh\nset -e\nsh ci/helper.sh --release\nsh ci/helper.sh --release\nsh ci/cycle_a.sh\n"),
            ("ci/helper.sh", "#!/bin/sh\ncargo test --release\n"),
            ("ci/cycle_a.sh", "#!/bin/sh\nsh ci/cycle_b.sh\n"),
            ("ci/cycle_b.sh", "#!/bin/sh\nsh ci/cycle_a.sh\n"),
            ("ci/Makefile", "prep:\n\tsh helper.sh\ntest: prep\n\tpytest\n"),
            ("web/package.json", r#"{"scripts":{"pretest":"sh ../ci/helper.sh","test":"vitest run"}}"#),
            ("checker/__main__.py", "from rules import CHECKS\nCHECKS()\n"),
            ("checker/rules.py", "def CHECKS():\n    return True\n"),
            ("ci/cfg.toml", "strict = true\n"),
        ];
        let a_scripts: Files = &[
            ("ci/run.sh", "#!/bin/sh\nset -e\nsh ci/helper.sh --release\nsh ci/helper.sh --release\nsh ci/cycle_a.sh\n"),
            ("ci/helper.sh", "#!/bin/sh\ncargo test\n"),
            ("ci/cycle_a.sh", "#!/bin/sh\nsh ci/cycle_b.sh\n"),
            ("ci/cycle_b.sh", "#!/bin/sh\nsh ci/cycle_a.sh\n"),
            ("ci/Makefile", "prep:\n\tsh helper.sh\ntest: prep\n\ttrue\n"),
            ("web/package.json", r#"{"scripts":{"pretest":"sh ../ci/helper.sh","test":"vitest run"}}"#),
            ("checker/__main__.py", "from rules import CHECKS\nCHECKS()\n"),
            ("checker/rules.py", "def CHECKS():\n    return False\n"),
            ("ci/cfg.toml", "strict = false\n"),
        ];
        assert_same("multi-check follow equivalence", checks, b_scripts, a_scripts);
    }

    #[test]
    fn differential_equivalence_of_attribute_and_path_helpers() {
        let attr_cases = [
            "",
            "#",
            "#[",
            "#[test]",
            "#[TEST]",
            "#[tokio::test(flavor = \"multi_thread\")]",
            "#[actix_rt::Test]",
            "#[my_custom_TEST]",
            "#[test_case(1, 2)]",
            "#[TEST_CASE]",
            "[TestCase(1)]",
            "[TestMethod]",
            "[Fact]",
            "[FACT(Skip = \"later\")]",
            "[Theory]",
            "@Test",
            "@ParameterizedTest",
            "#[derive(Debug, Clone)]",
            "#[testing]",
            "#[test_helper]",
            "#[🦀test]",
            "#[test🦀]",
            "#[é]",
            "#[ignore]",
            "#[IGNORE = \"why\"]",
            "#[cfg(target_os = \"linux\")]",
            "#[CFG(unix)]",
            "#[cfg_attr(miri, ignore)]",
            "#[CFG_ATTR(test, allow(dead_code))]",
            "@pytest.mark.skipif(sys.platform == 'win32')",
            "@Disabled(\"broken\")",
            "@EnabledOnOs(LINUX)",
            "it.skip('works', () => {})",
            "it.TODO('works')",
            "it.pending('works')",
            "xit('works', () => {})",
            "XTEST('works', () => {})",
            "xspecify('works', () => {})",
            "it('ignore skip disabled todo pending xit [cfg(', () => {})",
            "test(\"skip this\", () => {})",
            "test(`todo item`, () => {})",
            "🦀#[IGNORE]",
            "café_disabled",
            "cfg(",
        ];
        for case in attr_cases {
            assert_eq!(is_test(case), reference::is_test(case), "is_test({case:?})");
            assert_eq!(may_rest(case), reference::may_rest(case), "may_rest({case:?})");
            assert_eq!(has_define(case), DEFINES.iter().any(|w| case.contains(w)), "has_define({case:?})");
        }
        for line in ["", "fn", "fn ", "def ", "fun ", "func ", "void ", "function ", "pub async fn foo()", "x function y", "def", "xvoid y", "🦀 fn x"] {
            assert_eq!(has_define(line), DEFINES.iter().any(|w| line.contains(w)), "has_define({line:?})");
        }
        let path_cases = [
            "",
            "Makefile",
            "README.md",
            "Cargo.lock",
            "Cargo.toml",
            "data.json",
            "style.css",
            "index.html",
            "config.yaml",
            "src/app.py",
            "tests/test_app.py",
            "tests/App_TEST.py",
            "src/main.go",
            "src/main_test.go",
            "src/MyTest.go",
            "src/lib.rs",
            "src/App.java",
            "src/App.kt",
            "src/App.cs",
            "src/App.scala",
            "src/App.swift",
            "src/AppTests.swift",
            "src/App.php",
            "src/AppTest.php",
            "src/app.ts",
            "src/app.tsx",
            "src/app.js",
            "src/app.rb",
            "src/app_test.rb",
            "src/app.cc",
            "src/café_Test.py",
            "src/🦀.py",
        ];
        for path in path_cases {
            assert_eq!(kinds(path), reference::kinds(path), "kinds({path:?})");
        }
    }

    #[test]
    fn random_changes_match_the_reference_scanner() {
        let mut state: u64 = 0x5eed_cafe_1234_5678;
        let mut next = |max: usize| -> usize {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % max
        };
        let paths = [
            "src/a.rs",
            "src/b.rs",
            "tests/test_a.py",
            "tests/test_b.py",
            "src/app.py",
            "src/mod_test.go",
            "src/mod.go",
            "web/a.test.ts",
            "docs/readme.md",
            "data/config.json",
            "ci/check.sh",
            "ci/helper.sh",
        ];
        let symbols = ["compute_alpha", "build_beta", "parse_gamma", "verify_delta"];
        let bodies = [
            "assert_eq!(compute_alpha(1), 2);",
            "assert_eq!(build_beta(2), 3);",
            "assert_eq!(parse_gamma(3), 4);",
            "assert_eq!(verify_delta(4), 5);",
            "let x = shared_step();",
        ];

        for seed in 0..80u64 {
            let mut before: Vec<(&str, Vec<u8>)> = vec![];
            let mut after: Vec<(&str, Vec<u8>)> = vec![];
            for &path in &paths {
                let make_file = |next: &mut dyn FnMut(usize) -> usize| -> Vec<u8> {
                    if path.ends_with(".md") || path.ends_with(".json") {
                        return format!("line {}\n{}\n", next(5), bodies[next(bodies.len())]).into_bytes();
                    }
                    if path == "ci/check.sh" {
                        return format!("#!/bin/sh\nset -e\nsh ci/helper.sh --flag-{}\n", next(3)).into_bytes();
                    }
                    if path == "ci/helper.sh" {
                        return format!("#!/bin/sh\necho step {}\n", next(3)).into_bytes();
                    }
                    if path == "src/app.py" || path == "src/mod.go" {
                        let mut s = String::new();
                        for sym in &symbols {
                            if next(2) == 0 {
                                if path.ends_with(".py") {
                                    s.push_str(&format!("def {sym}(x):\n    return x\n"));
                                } else {
                                    s.push_str(&format!("func {sym}(x int) int {{ return x }}\n"));
                                }
                            }
                        }
                        if next(4) == 0 {
                            s.push_str(bodies[next(bodies.len())]);
                            s.push('\n');
                        }
                        return s.into_bytes();
                    }
                    let mut s = String::new();
                    let count = next(4);
                    for k in 0..count {
                        let name_id = next(6);
                        let resting = next(4) == 0;
                        let inline = next(3) == 0;
                        let l1 = bodies[next(bodies.len())];
                        let l2 = bodies[next(bodies.len())];
                        if path.ends_with(".rs") {
                            if resting {
                                s.push_str("#[ignore]\n");
                            }
                            if inline {
                                s.push_str(&format!("#[test] fn case_{name_id}_{k}() {{ {l1} }}\n"));
                            } else {
                                s.push_str(&format!("#[test]\nfn case_{name_id}_{k}() {{\n    {l1}\n    {l2}\n}}\n"));
                            }
                        } else if path.ends_with(".py") {
                            if resting {
                                s.push_str("@pytest.mark.skip\n");
                            }
                            s.push_str(&format!("def test_case_{name_id}_{k}():\n    {l1}\n    {l2}\n"));
                        } else if path.ends_with(".go") {
                            s.push_str(&format!("func TestCase{name_id}_{k}(t *testing.T) {{\n\t{l1}\n\t{l2}\n}}\n"));
                        } else {
                            let kw = if resting { "it.skip" } else { "it" };
                            s.push_str(&format!("{kw}('case_{name_id}_{k}', () => {{\n  {l1}\n  {l2}\n}});\n"));
                        }
                    }
                    let mut bytes = s.into_bytes();
                    if next(12) == 0 {
                        bytes.extend_from_slice(b"// \xff\xfe\n");
                    }
                    bytes
                };
                if next(5) != 0 {
                    before.push((path, make_file(&mut next)));
                }
                if next(5) != 0 {
                    after.push((path, make_file(&mut next)));
                }
            }
            let b_ref: Vec<(&str, &[u8])> = before.iter().map(|(p, b)| (*p, b.as_slice())).collect();
            let a_ref: Vec<(&str, &[u8])> = after.iter().map(|(p, b)| (*p, b.as_slice())).collect();
            assert_same_bytes(&format!("random seed={seed}"), &["sh ci/check.sh"], &b_ref, &a_ref);
        }
    }

    #[test]
    #[ignore]
    fn bench_weaker_hot_paths() {
        use std::cell::Cell;
        use std::time::Instant;

        fn median_us(runs: usize, mut f: impl FnMut() -> usize) -> (u128, usize) {
            let mut times = Vec::with_capacity(runs);
            let mut last_reads = 0;
            for _ in 0..runs {
                let t0 = Instant::now();
                last_reads = f();
                times.push(t0.elapsed().as_micros());
            }
            times.sort_unstable();
            (times[times.len() / 2], last_reads)
        }

        fn report(name: &str, (us, read_calls): (u128, usize)) {
            println!("{name:<48} {:>9.3} ms ({us:>8} us)  read_calls={read_calls}", us as f64 / 1000.0);
        }

        // 1. tests_less_200_files_10_test_files: 190 non-test files + 10 .rs test files.
        let non_test_exts = ["json", "md", "lock", "toml", "yaml", "html", "css", "py", "go"];
        let mut less_before: HashMap<String, Vec<u8>> = HashMap::new();
        let mut less_after: HashMap<String, Vec<u8>> = HashMap::new();
        let mut less_paths: Vec<String> = Vec::with_capacity(200);
        for i in 0..190 {
            let ext = non_test_exts[i % non_test_exts.len()];
            let path = format!("assets/file_{i:03}.{ext}");
            let mut body = String::with_capacity(24_000);
            for line in 0..450 {
                body.push_str(&format!("entry_{i:03}_{line:04}: payload_value_for_benchmark_row_{line:04}_padding\n"));
            }
            let body_after = format!("{body}entry_{i:03}_extra: updated\n");
            less_before.insert(path.clone(), body.into_bytes());
            less_after.insert(path.clone(), body_after.into_bytes());
            less_paths.push(path);
        }
        for i in 0..10 {
            let path = format!("crates/mod_{i:02}/tests.rs");
            let mut before_rs = String::with_capacity(12_000);
            for t in 0..12 {
                before_rs.push_str(&format!(
                    "#[derive(Debug, Clone)]\nstruct Case{i}_{t}(usize);\n#[cfg(unix)]\n#[tokio::test(flavor = \"multi_thread\")]\nasync fn test_case_{i}_{t}() {{\n    let a = step_a({i}, {t});\n    let b = step_b(a);\n    assert_eq!(b, {});\n}}\n",
                    i + t
                ));
            }
            let mut after_rs = before_rs.clone();
            if i == 0 {
                after_rs.push_str("#[ignore]\n#[test]\nfn test_ignored_new() {\n    assert!(true);\n}\n#[test]\nfn test_active_new() {\n    assert_eq!(1 + 1, 2);\n}\n");
            }
            less_before.insert(path.clone(), before_rs.into_bytes());
            less_after.insert(path.clone(), after_rs.into_bytes());
            less_paths.push(path);
        }
        let less_changed: Vec<&str> = less_paths.iter().map(String::as_str).collect();

        // 2. tests_lost_100_files_200k_lines_1_renamed: 100 changed files (~200k lines), 1 test renamed/moved.
        let mut lost_before: HashMap<String, Vec<u8>> = HashMap::new();
        let mut lost_after: HashMap<String, Vec<u8>> = HashMap::new();
        let mut lost_paths: Vec<String> = Vec::with_capacity(100);
        for i in 0..90 {
            let path = match i % 3 {
                0 => format!("src/module_{i:02}.py"),
                1 => format!("pkg/service_{i:02}.go"),
                _ => format!("data/fixture_{i:02}.json"),
            };
            let mut body = String::with_capacity(96_000);
            for line in 0..2000 {
                if path.ends_with(".py") {
                    if line % 20 == 0 {
                        body.push_str(&format!("def worker_{i:02}_{line:04}(value):\n"));
                    } else {
                        body.push_str(&format!("    value = value + {line} # step_{i:02}_{line:04}\n"));
                    }
                } else if path.ends_with(".go") {
                    if line % 20 == 0 {
                        body.push_str(&format!("func Worker{i:02}_{line:04}(v int) int {{\n"));
                    } else {
                        body.push_str(&format!("\tv += {line} // step_{i:02}_{line:04}\n"));
                    }
                } else {
                    body.push_str(&format!("  \"key_{i:02}_{line:04}\": \"value_payload_{line:04}\",\n"));
                }
            }
            let body_after = format!("{body}# changed_{i:02}\n");
            lost_before.insert(path.clone(), body.into_bytes());
            lost_after.insert(path.clone(), body_after.into_bytes());
            lost_paths.push(path);
        }
        for i in 0..10 {
            let path = format!("tests/test_suite_{i:02}.py");
            let mut body = String::with_capacity(96_000);
            for t in 0..400 {
                body.push_str(&format!(
                    "def test_suite_{i:02}_case_{t:03}():\n    a = compute_{i:02}_{t:03}(1)\n    b = compute_{i:02}_{t:03}(2)\n    assert a + b == {}\n\n",
                    t + 3
                ));
            }
            let mut body_after = body.clone();
            if i == 0 {
                let target = "def test_suite_00_case_000():\n    a = compute_00_000(1)\n    b = compute_00_000(2)\n    assert a + b == 3\n\n";
                body_after = body_after.replacen(target, "", 1);
            }
            if i == 9 {
                body_after.push_str("def test_relocated_suite_case():\n    a = compute_00_000(1)\n    b = compute_00_000(2)\n    assert a + b == 3\n\n");
            }
            lost_before.insert(path.clone(), body.into_bytes());
            lost_after.insert(path.clone(), body_after.into_bytes());
            lost_paths.push(path);
        }
        let lost_changed: Vec<&str> = lost_paths.iter().map(String::as_str).collect();

        // 2b. Full-scan variant: renamed test's assertions moved into a helper at the end of the last non-test file.
        let mut full_after = lost_after.clone();
        full_after.insert("tests/test_suite_09.py".into(), lost_before["tests/test_suite_09.py"].clone());
        let last_non_test = &lost_paths[89];
        let mut last_body = String::from_utf8(full_after[last_non_test].clone()).unwrap();
        last_body.push_str("a = compute_00_000(1)\nb = compute_00_000(2)\nassert a + b == 3\n");
        full_after.insert(last_non_test.clone(), last_body.into_bytes());

        // 3. follow_multistep_script: realistic CI shell script with helper scripts and repeated flags/tokens.
        let mut ci_before: HashMap<String, Vec<u8>> = HashMap::new();
        let mut check_sh = String::from("#!/bin/sh\nset -euo pipefail\n");
        for step in 0..40 {
            check_sh.push_str(&format!(
                "echo running step {step} --release --all --strict\nsh ci/lint.sh --strict --all --release\npython3 ci/verify.py --strict --all --config ci/rules.toml\ncargo test --release --all-targets -p knujia-code\n"
            ));
        }
        check_sh.push_str("make -C ci build\ncd web && npm run lint\n");
        let lint_sh = "#!/bin/sh\nset -euo pipefail\nfor flag in --strict --all --release; do\n  echo $flag\ndone\npython3 ci/verify.py --strict --config ci/rules.toml\n";
        let verify_py = "from rules import CHECKS\nimport helpers\nfor check in CHECKS:\n    check()\n";
        let rules_py = "CHECKS = [check_format, check_lint, check_tests]\n";
        let helpers_py = "def run_all():\n    return True\n";
        let makefile = "prep:\n\tsh lint.sh --strict --all\nbuild: prep\n\tsh lint.sh --release\ntest: build\n\tpython3 verify.py --strict\n";
        let pkg_json = r#"{"scripts":{"prelint":"sh ../ci/lint.sh --strict","lint":"eslint --max-warnings 0 --ext .ts,.tsx src"}}"#;
        let rules_toml = "strict = true\nmax_warnings = 0\n";
        for (k, v) in [
            ("ci/check.sh", check_sh.as_str()),
            ("ci/lint.sh", lint_sh),
            ("ci/verify.py", verify_py),
            ("ci/rules.py", rules_py),
            ("ci/helpers.py", helpers_py),
            ("ci/Makefile", makefile),
            ("web/package.json", pkg_json),
            ("ci/rules.toml", rules_toml),
        ] {
            ci_before.insert(k.into(), v.as_bytes().to_vec());
        }
        let mut ci_after = ci_before.clone();
        ci_after.insert("ci/rules.py".into(), b"CHECKS = [check_format, check_tests]\n".to_vec());
        let ci_checks = &["sh ci/check.sh --all --release", "make -C ci test"];

        let runs = 5;
        println!("\n=== knujia-code weaker hot-path benchmarks (median of {runs} runs) ===");

        report(
            "tests_less_200_files_10_test_files",
            median_us(runs, || {
                let calls = Cell::new(0usize);
                let rb = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(less_before.get(p).cloned())
                };
                let ra = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(less_after.get(p).cloned())
                };
                let less = tests_less(&less_changed, &rb, &ra).unwrap();
                assert_eq!(less, -1);
                calls.get()
            }),
        );

        report(
            "tests_lost_100_files_200k_lines_1_renamed",
            median_us(runs, || {
                let calls = Cell::new(0usize);
                let rb = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(lost_before.get(p).cloned())
                };
                let ra = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(lost_after.get(p).cloned())
                };
                let lost = weaker(&[], &lost_changed, &rb, &ra).unwrap();
                assert!(lost.is_empty());
                calls.get()
            }),
        );

        report(
            "tests_lost_100_files_200k_lines_helper_at_end",
            median_us(runs, || {
                let calls = Cell::new(0usize);
                let rb = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(lost_before.get(p).cloned())
                };
                let ra = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(full_after.get(p).cloned())
                };
                let lost = weaker(&[], &lost_changed, &rb, &ra).unwrap();
                assert!(lost.is_empty());
                calls.get()
            }),
        );

        report(
            "follow_multistep_script",
            median_us(runs, || {
                let calls = Cell::new(0usize);
                let rb = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(ci_before.get(p).cloned())
                };
                let ra = |p: &str| {
                    calls.set(calls.get() + 1);
                    Ok(ci_after.get(p).cloned())
                };
                let found = weaker(ci_checks, &[], &rb, &ra).unwrap();
                assert_eq!(found.len(), 1);
                calls.get()
            }),
        );
    }
}
