//! What a project seems to need, from the files at its top and its first tests. `file` reads one of
//! them, if it is there.

use knujia_core::policy::Check;
use serde_json::Value;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

/// What has to pass before work lands. For the first day of a project: after that people decide.
/// `names` lists the files right in a directory, such as "" or "src/".
pub fn checks(file: &dyn Fn(&str) -> Option<String>, names: &dyn Fn(&str) -> Vec<String>) -> Vec<Check> {
    let path_dirs: OnceCell<Vec<PathBuf>> = OnceCell::new();
    let on_path = |program: &str| {
        let dirs = path_dirs.get_or_init(|| std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect());
        dirs.iter().any(|dir| dir.join(program).is_file())
    };
    guess_checks(&Look::new(file, names, &on_path))
}

/// Cached listing of a directory: preserves order and builds a set after a few lookups in large dirs.
struct Dir {
    list: Rc<Vec<String>>,
    set: Option<HashSet<String>>,
    lookups: u8,
}

/// Directories searched for standalone test files, in priority order.
const TEST_DIRS: [&str; 7] = ["", "test/", "tests/", "spec/", "src/", "lib/", "__tests__/"];

/// Test files found inside one directory, kept as indices into the cached listing.
struct TestGroup {
    dir: &'static str,
    list: Rc<Vec<String>>,
    indices: Vec<usize>,
}

/// The files of a project, and the programs of this computer.
struct Look<'a> {
    file: &'a dyn Fn(&str) -> Option<String>,
    names: &'a dyn Fn(&str) -> Vec<String>,
    on_path: &'a dyn Fn(&str) -> bool,
    dirs: RefCell<HashMap<&'static str, Dir>>,
    files: RefCell<HashMap<String, Option<Rc<String>>>>,
    programs: RefCell<HashMap<&'static str, bool>>,
    tests: OnceCell<Vec<TestGroup>>,
}

fn split_path(path: &'static str) -> (&'static str, &'static str) {
    match path.rfind('/') {
        Some(at) => (&path[..=at], &path[at + 1..]),
        None => ("", path),
    }
}

impl<'a> Look<'a> {
    fn new(
        file: &'a dyn Fn(&str) -> Option<String>,
        names: &'a dyn Fn(&str) -> Vec<String>,
        on_path: &'a dyn Fn(&str) -> bool,
    ) -> Look<'a> {
        Look {
            file,
            names,
            on_path,
            dirs: RefCell::new(HashMap::new()),
            files: RefCell::new(HashMap::new()),
            programs: RefCell::new(HashMap::new()),
            tests: OnceCell::new(),
        }
    }

    /// Up to 100 test files across `TEST_DIRS`, collected on demand without reading their contents.
    fn test_groups(&self) -> &[TestGroup] {
        self.tests.get_or_init(|| {
            let mut groups = Vec::new();
            let mut remaining = 100usize;
            for dir in TEST_DIRS {
                if remaining == 0 {
                    break;
                }
                let list = self.dir_list(dir);
                let mut indices = Vec::new();
                for (i, name) in list.iter().enumerate() {
                    if is_test(name) {
                        indices.push(i);
                        remaining -= 1;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
                if !indices.is_empty() {
                    groups.push(TestGroup { dir, list, indices });
                }
            }
            groups
        })
    }

    fn read_in_dir(&self, dir: &'static str, name: &str) -> Option<Rc<String>> {
        if dir.is_empty() {
            self.read_present(name)
        } else {
            let mut path = String::with_capacity(dir.len() + name.len());
            path.push_str(dir);
            path.push_str(name);
            self.read_present(&path)
        }
    }

    fn dir_list(&self, dir: &'static str) -> Rc<Vec<String>> {
        if let Some(entry) = self.dirs.borrow().get(dir) {
            return Rc::clone(&entry.list);
        }
        let list = Rc::new((self.names)(dir));
        self.dirs.borrow_mut().insert(dir, Dir { list: Rc::clone(&list), set: None, lookups: 0 });
        list
    }

    fn has(&self, path: &'static str) -> bool {
        let (dir, base) = split_path(path);
        let mut dirs = self.dirs.borrow_mut();
        let entry = dirs.entry(dir).or_insert_with(|| Dir {
            list: Rc::new((self.names)(dir)),
            set: None,
            lookups: 0,
        });
        if let Some(set) = &entry.set {
            return set.contains(base);
        }
        entry.lookups = entry.lookups.saturating_add(1);
        if entry.list.len() > 32 && entry.lookups >= 5 {
            let set: HashSet<String> = entry.list.iter().cloned().collect();
            let found = set.contains(base);
            entry.set = Some(set);
            return found;
        }
        entry.list.iter().any(|name| name == base)
    }

    fn file_text(&self, name: &'static str) -> Option<Rc<String>> {
        if !self.has(name) {
            return None;
        }
        self.read_present(name)
    }

    fn read_present(&self, name: &str) -> Option<Rc<String>> {
        if let Some(cached) = self.files.borrow().get(name) {
            return cached.clone();
        }
        let loaded = (self.file)(name).map(Rc::new);
        self.files.borrow_mut().insert(name.to_string(), loaded.clone());
        loaded
    }

    fn any(&self, names: &[&'static str]) -> bool {
        names.iter().any(|name| self.has(name))
    }

    fn says(&self, names: &[&'static str], word: &str) -> bool {
        names.iter().any(|name| self.file_text(name).is_some_and(|text| text.contains(word)))
    }

    fn has_program(&self, program: &'static str) -> bool {
        if let Some(&found) = self.programs.borrow().get(program) {
            return found;
        }
        let found = (self.on_path)(program);
        self.programs.borrow_mut().insert(program, found);
        found
    }
}

/// Whether Node's built-in test runner would find a test file using `node:test`.
fn has_node_test(look: &Look) -> bool {
    for group in look.test_groups() {
        if group.dir == "tests/" {
            continue;
        }
        let dir_starts_test = group.dir == "test/";
        for &i in &group.indices {
            let name = &group.list[i];
            let matches_path = if dir_starts_test {
                true
            } else if group.dir.is_empty() {
                (name.contains(".test.") || name.starts_with("test")) && !name.starts_with("tests/")
            } else {
                name.contains(".test.")
            };
            if matches_path && look.read_in_dir(group.dir, name).is_some_and(|text| text.contains("node:test")) {
                return true;
            }
        }
    }
    false
}

fn guess_checks(look: &Look) -> Vec<Check> {
    let mut checks = vec![];
    let package = Package::read(look);
    if let Some(package) = package {
        let is_written = |name: &str| package.script(name).is_some_and(|line| !line.contains("no test specified"));
        // Node finds these by itself; only inspect test files if no test script is written.
        let node = !is_written("test") && has_node_test(look);
        let mut names: Vec<_> = ["typecheck", "lint", "test"].into_iter().filter(|name| is_written(name) || *name == "test" && node).collect();
        // What nobody has written tests for should at least still build. Next.js writes types that a
        // typecheck needs, and checks all of them, only when it builds.
        let build = package.script("build").unwrap_or_default();
        names.retain(|name| *name != "typecheck" || !build.contains("next build"));
        if !build.is_empty() && names.iter().all(|name| *name == "lint") {
            names.push("build");
        }
        for name in names {
            // Also if there is nothing to install yet. The check stays as it is now, and the work that
            // brings the first package would fail it.
            let install = if checks.is_empty() { format!("{} && ", package.install) } else { String::new() };
            let run = if is_written(name) || name == "build" { format!("{} run {name}", package.manager) } else { "node --test".into() };
            checks.push(Check::new(name, &(install + &run)));
        }
    } else if has_node_test(look) {
        checks.push(Check::new("test", "node --test"));
    }
    let run = match () {
        () if look.any(&["Cargo.toml"]) => Some("cargo test --quiet".into()),
        () if look.any(&["go.mod"]) => Some("go test ./...".into()),
        () if look.any(&["Package.swift"]) => Some("swift test --quiet".into()),
        // Not every computer has kept the wrapper's right to be started.
        () if look.any(&["pom.xml"]) => Some(format!("{} -B -ntp test", if look.any(&["mvnw"]) { "sh mvnw" } else { "mvn" })),
        () if look.any(&["build.gradle", "build.gradle.kts"]) => Some(format!("{} test", if look.any(&["gradlew"]) { "sh gradlew" } else { "gradle" })),
        () if look.dir_list("").iter().any(|name| name.ends_with(".sln") || name.ends_with(".slnx") || name.ends_with(".csproj") || name.ends_with(".fsproj")) => Some("dotnet test".into()),
        () => python_tests(look).or_else(|| ruby_tests(look)).or_else(|| php_tests(look)),
    };
    let make = || {
        let text = look.file_text("Makefile")?;
        if text.starts_with("test:") {
            return Some("make test".into());
        }
        if text.starts_with("check:") {
            return Some("make check".into());
        }
        let test_at = text.find("\ntest:");
        let check_slice = match test_at {
            Some(at) => &text[..at],
            None => &text,
        };
        if check_slice.contains("\ncheck:") {
            Some("make check".into())
        } else if test_at.is_some() {
            Some("make test".into())
        } else {
            None
        }
    };
    checks.extend(run.or_else(make).map(|run| Check::new("tests", &run)));
    if checks.is_empty() {
        let dir = ".github/workflows/";
        let list = look.dir_list(dir);
        let all = list.iter().filter(|name| name.ends_with(".yml") || name.ends_with(".yaml")).take(50);
        checks.extend(
            all.filter_map(|name| look.read_in_dir(dir, name).and_then(|text| workflow_tests(&text)))
                .next()
                .map(|run| Check::new("tests", &run)),
        );
    }
    checks
}

/// How tests are started, in whatever language. Only these are taken from a workflow, because others publish something
/// or change the computer that they run on.
#[cfg(test)]
const STARTS: [&str; 24] = [
    "make test", "make check", "just test", "task test", "pytest", "python -m pytest", "python3 -m pytest", "python -m unittest", "python3 -m unittest", "tox", "nox", "cargo test", "go test", "npm test", "deno test", "bun test", "mix test", "zig build test", "sbt test", "flutter test", "dart test", "ctest", "bazel test", "cabal test",
];

/// Workflow test commands indexed by their first byte so non-matching lines exit in one compare.
fn workflow_starts(first: u8) -> &'static [&'static str] {
    match first {
        b'b' => &["bun test", "bazel test"],
        b'c' => &["cargo test", "ctest", "cabal test"],
        b'd' => &["deno test", "dart test"],
        b'f' => &["flutter test"],
        b'g' => &["go test"],
        b'j' => &["just test"],
        b'm' => &["make test", "make check", "mix test"],
        b'n' => &["nox", "npm test"],
        b'p' => &["pytest", "python -m pytest", "python3 -m pytest", "python -m unittest", "python3 -m unittest"],
        b's' => &["sbt test"],
        b't' => &["task test", "tox"],
        b'z' => &["zig build test"],
        _ => &[],
    }
}

/// Skips leading ASCII spaces without touching Unicode tables on ordinary lines.
fn trim_leading(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    if i < bytes.len() && (bytes[i] < b' ' || bytes[i] >= 0x80) {
        s[i..].trim_start()
    } else {
        &s[i..]
    }
}

/// The first line of a workflow of GitHub that runs tests and means the same on any computer.
fn workflow_tests(text: &str) -> Option<String> {
    text.lines().take(5000).find_map(|line| {
        let line = trim_leading(line);
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let line = trim_leading(line.trim_start_matches("- "));
        let run = trim_leading(line.strip_prefix("run:").unwrap_or(line));
        let first = *run.as_bytes().first()?;
        let quoted = first == b'"' || first == b'\'';
        if !quoted && workflow_starts(first).is_empty() {
            return None;
        }
        // Only trim trailing whitespace once the leading token looks like a candidate command.
        let run = run.trim_end();
        let run = if quoted {
            run.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| run.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(run)
        } else {
            run
        };
        let bytes = run.as_bytes();
        if bytes.len() < 3 || bytes.len() >= 300 {
            return None;
        }
        let starts = workflow_starts(bytes[0]);
        if starts.is_empty() {
            return None;
        }
        let is_it = starts.iter().any(|start| run.strip_prefix(start).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')));
        // What goes on in the next line, what only GitHub fills in, and a second command that does something else.
        (is_it && !run.ends_with('\\') && !bytes.iter().any(|b| matches!(b, b'|' | b'&' | b';' | b'>' | b'<' | b'`' | b'$'))).then(|| run.to_string())
    })
}

/// `test_sum.py`, `sum_test.rb`, `sum.test.js`, `sum_spec.rb`, `SumTest.php`.
fn is_test(name: &str) -> bool {
    let Some((stem, end)) = name.rsplit_once('.') else { return false };
    matches!(end, "py" | "rb" | "php" | "js" | "mjs" | "cjs")
        && (stem.starts_with("test") || stem.ends_with("test") || stem.ends_with("Test") || stem.ends_with("spec"))
}

/// A `package.json`, and what belongs to it.
struct Package {
    json: Value,
    manager: &'static str,
    install: String,
}

/// Each lock file, the program that wrote it, what gets that one where it isn't installed, and what
/// it is told to install. Not to be silent: Yarn 2 and later don't know that word.
const MANAGERS: [(&str, &str, &str, &str); 5] = [
    ("package-lock.json", "npm", "npm", "install --no-audit --no-fund --silent --prefer-offline"),
    ("pnpm-lock.yaml", "pnpm", "npx -y corepack pnpm", "install --frozen-lockfile"),
    ("yarn.lock", "yarn", "npx -y corepack yarn", "install"),
    ("bun.lock", "bun", "npx -y bun", "install"),
    ("bun.lockb", "bun", "npx -y bun", "install"),
];

/// What brings the packages of a directory up to date with its lock file, if that is one. Cargo, Go
/// and others see to it themselves.
pub fn install(lock: &str) -> Option<String> {
    let other = match lock {
        "uv.lock" => "uv sync",
        "poetry.lock" => "poetry install",
        "Pipfile.lock" => "pipenv sync",
        "requirements.txt" => "pip install -r requirements.txt",
        "Gemfile.lock" => "bundle install",
        "composer.lock" => "composer install",
        "Podfile.lock" => "pod install",
        _ => return MANAGERS.iter().find(|(name, ..)| *name == lock).map(|(_, program, ..)| format!("{program} install")),
    };
    Some(other.into())
}

impl Package {
    fn read(look: &Look) -> Option<Package> {
        let json: Value = serde_json::from_str(&look.file_text("package.json")?).ok()?;
        // Of several, one that is kept up to date, and if there is a choice, for a program that is here.
        let mut locked: Vec<&(&'static str, &'static str, &'static str, &'static str)> = Vec::new();
        for entry in &MANAGERS {
            if look.any(&[entry.0]) {
                locked.push(entry);
            }
        }
        let (entry, is_here) = if locked.is_empty() {
            (&MANAGERS[0], true)
        } else if locked.len() == 1 {
            let entry = locked[0];
            (entry, entry.1 == entry.2 || look.has_program(entry.1))
        } else {
            select_lockfile(look, &json, &locked)
        };
        let manager = if is_here { entry.1 } else { entry.2 };
        Some(Package { manager, install: format!("{manager} {}", entry.3), json })
    }

    fn script(&self, name: &str) -> Option<&str> {
        self.json["scripts"][name].as_str()
    }
}

/// Picks the best lock file among two or more without reading lock files that cannot win.
fn select_lockfile<'a>(
    look: &Look,
    json: &Value,
    locked: &[&'a (&'static str, &'static str, &'static str, &'static str)],
) -> (&'a (&'static str, &'static str, &'static str, &'static str), bool) {
    let mut seen = HashSet::new();
    let needs: Vec<&str> = ["dependencies", "devDependencies"]
        .iter()
        .filter_map(|key| json[key].as_object())
        .flat_map(|all| all.keys())
        .take(500)
        .map(String::as_str)
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect();
    if needs.is_empty() {
        return match locked.iter().find(|entry| look.has_program(entry.1)) {
            Some(&entry) => (entry, true),
            None => (locked[0], false),
        };
    }

    let max_pat_len = needs.iter().map(|p| p.len()).max().unwrap_or(0);
    let mut matcher: Option<AllMatcher<'_>> = None;
    let mut knows_all = |lock: &'static str| -> bool {
        let Some(text) = look.file_text(lock) else { return false };
        if text.len() < max_pat_len {
            return false;
        }
        let m = matcher.get_or_insert_with(|| AllMatcher::new(&needs));
        m.matches_all(&text)
    };

    // Pass 1: first lock file whose program is installed and that knows all dependencies.
    let mut first_here: Option<usize> = None;
    let mut not_here = [false; MANAGERS.len()];
    for (i, &entry) in locked.iter().enumerate() {
        if look.has_program(entry.1) {
            if first_here.is_none() {
                first_here = Some(i);
            }
            if knows_all(entry.0) {
                return (entry, true);
            }
        } else {
            not_here[i] = true;
        }
    }
    // Pass 2: no installed program's lock file knew all deps; pick first remaining one that does.
    for (i, &entry) in locked.iter().enumerate() {
        if not_here[i] && knows_all(entry.0) {
            return (entry, false);
        }
    }
    // Fallback: no lock file knew all deps; prefer first installed program, else first lock file.
    match first_here {
        Some(i) => (locked[i], true),
        None => (locked[0], false),
    }
}

/// Minimum pattern count to justify building a multi-pattern index over direct `str::contains`.
const DIRECT_MAX_PATS: usize = 4;
/// Up to this many short patterns (< 6 bytes) are peeled to direct `str::contains` so Wu-Manber
/// gets a wider shift window on the remaining dependencies.
const SHORT_PEEL_MAX: usize = 8;
const SHORT_PAT_LEN: usize = 6;
/// Maximum entries in one fallback DFA transition table (4 MB at 4 bytes per entry).
const MAX_TABLE_ENTRIES: usize = 1_000_000;
/// Patterns longer than this are checked directly with linear two-way search so any single
/// pattern in a batch fits comfortably inside `MAX_TABLE_ENTRIES`.
const MAX_DFA_PAT_LEN: usize = 3_500;
const BUCKET_BIT: u16 = 1 << 15;
const MATCH_BIT: u32 = 1 << 31;
const NO_PAT: u16 = u16::MAX;

/// Sub-linear Wu-Manber multi-pattern checker with bounded Aho-Corasick DFA fallback so hostile
/// inputs never go quadratic.
struct AllMatcher<'a> {
    direct: Vec<&'a str>,
    wm: Option<WuManber<'a>>,
    dfa: Vec<Dfa>,
}

struct WuManber<'a> {
    patterns: Vec<&'a str>,
    min_len: usize,
    /// Single 128 KB L1-resident table indexed by 2-byte block: positive values are shifts (1..=255),
    /// values with `BUCKET_BIT` set indicate shift 0 and carry the bucket index in the low 15 bits.
    table: Vec<u16>,
    buckets: Vec<Vec<u16>>,
}

struct Dfa {
    class: [u16; 256],
    stride: usize,
    trans: Vec<u32>,
    match_pat: Vec<u16>,
    dict_link: Vec<u32>,
    pat_count: usize,
}

impl<'a> AllMatcher<'a> {
    fn new(patterns: &[&'a str]) -> AllMatcher<'a> {
        if patterns.len() <= DIRECT_MAX_PATS {
            return AllMatcher { direct: patterns.to_vec(), wm: None, dfa: Vec::new() };
        }
        let one_byte_count = patterns.iter().filter(|p| p.len() < 2).count();
        if one_byte_count > SHORT_PEEL_MAX {
            let (dfa, direct) = build_dfa_batches(patterns);
            return AllMatcher { direct, wm: None, dfa };
        }
        let short_count = patterns.iter().filter(|p| p.len() < SHORT_PAT_LEN).count();
        let peel_len = if short_count <= SHORT_PEEL_MAX && patterns.len() - short_count > DIRECT_MAX_PATS {
            SHORT_PAT_LEN
        } else {
            2
        };
        let mut direct = Vec::new();
        let mut wm_pats = Vec::with_capacity(patterns.len());
        for &pat in patterns {
            if pat.len() < peel_len {
                direct.push(pat);
            } else {
                wm_pats.push(pat);
            }
        }
        let wm = (!wm_pats.is_empty()).then(|| WuManber::build(wm_pats));
        AllMatcher { direct, wm, dfa: Vec::new() }
    }

    fn matches_all(&self, text: &str) -> bool {
        if !self.direct.iter().all(|pat| text.contains(*pat)) {
            return false;
        }
        if let Some(wm) = &self.wm && !wm.matches_all(text) {
            return false;
        }
        let bytes = text.as_bytes();
        self.dfa.iter().all(|dfa| dfa.matches_all(bytes))
    }
}

impl<'a> WuManber<'a> {
    fn build(patterns: Vec<&'a str>) -> WuManber<'a> {
        // Cap the prefix window at 256 bytes so build time stays bounded even on huge hostile keys.
        let min_len = patterns.iter().map(|p| p.len()).min().unwrap_or(2).min(256);
        let default_shift = (min_len - 1) as u16;
        let mut table = vec![default_shift; 65_536];
        let mut buckets: Vec<Vec<u16>> = Vec::new();

        for (pat_id, &pat) in patterns.iter().enumerate() {
            let bytes = pat.as_bytes();
            for j in 0..(min_len - 2) {
                let h = (bytes[j] as usize) | ((bytes[j + 1] as usize) << 8);
                let dist = (min_len - 2 - j) as u16;
                if table[h] & BUCKET_BIT == 0 && dist < table[h] {
                    table[h] = dist;
                }
            }
            let h = (bytes[min_len - 2] as usize) | ((bytes[min_len - 1] as usize) << 8);
            if table[h] & BUCKET_BIT != 0 {
                let id = (table[h] & !BUCKET_BIT) as usize;
                buckets[id].push(pat_id as u16);
            } else {
                let id = buckets.len();
                buckets.push(vec![pat_id as u16]);
                table[h] = BUCKET_BIT | (id as u16);
            }
        }
        WuManber { patterns, min_len, table, buckets }
    }

    fn matches_all(&self, text_str: &str) -> bool {
        let text = text_str.as_bytes();
        let m = self.min_len;
        if text.len() < m {
            return false;
        }
        let work_budget = text.len() / 2 + 4096;
        let mut work = 0usize;
        let mut remaining = self.patterns.len();
        let mut found = vec![false; self.patterns.len()];
        let table = &self.table;
        let mut pos = m - 1;

        while pos < text.len() {
            let h = (text[pos - 1] as usize) | ((text[pos] as usize) << 8);
            let entry = table[h];
            if (entry as i16) > 0 {
                pos += entry as usize;
                continue;
            }
            let bucket = &self.buckets[(entry & !BUCKET_BIT) as usize];
            work += bucket.len();
            let start = pos + 1 - m;
            let first = text[start];
            for &pat_id in bucket {
                let idx = pat_id as usize;
                if found[idx] {
                    continue;
                }
                let pat = self.patterns[idx].as_bytes();
                if pat[0] == first {
                    work += pat.len();
                    if text.len() - start >= pat.len() && &text[start..start + pat.len()] == pat {
                        found[idx] = true;
                        remaining -= 1;
                        if remaining == 0 {
                            return true;
                        }
                    }
                }
            }
            if work > work_budget {
                // Excessive bucket collisions (hostile input): finish remaining patterns in linear time.
                let left: Vec<&str> = self
                    .patterns
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| !found[i])
                    .map(|(_, &pat)| pat)
                    .collect();
                let (batches, long) = build_dfa_batches(&left);
                return long.iter().all(|pat| text_str.contains(*pat))
                    && batches.iter().all(|dfa| dfa.matches_all(&text[start..]));
            }
            pos += 1;
        }
        false
    }
}

fn build_dfa_batches<'a>(patterns: &[&'a str]) -> (Vec<Dfa>, Vec<&'a str>) {
    let mut batches = Vec::new();
    let mut direct = Vec::new();
    let mut batch: Vec<&[u8]> = Vec::new();
    let mut states_est = 1usize;
    let mut seen = [0u64; 4];

    for &pat in patterns {
        let bytes = pat.as_bytes();
        if bytes.len() > MAX_DFA_PAT_LEN {
            direct.push(pat);
            continue;
        }
        let mut next_seen = seen;
        for &b in bytes {
            next_seen[(b >> 6) as usize] |= 1u64 << (b & 63);
        }
        let next_stride = 1 + next_seen.iter().map(|w| w.count_ones() as usize).sum::<usize>();
        let next_states = states_est + bytes.len();
        if !batch.is_empty() && next_states * next_stride > MAX_TABLE_ENTRIES {
            batches.push(Dfa::build(&batch));
            batch.clear();
            states_est = 1;
            seen = [0u64; 4];
            for &b in bytes {
                seen[(b >> 6) as usize] |= 1u64 << (b & 63);
            }
            states_est += bytes.len();
        } else {
            seen = next_seen;
            states_est = next_states;
        }
        batch.push(bytes);
    }
    if !batch.is_empty() {
        batches.push(Dfa::build(&batch));
    }
    (batches, direct)
}

impl Dfa {
    fn build(patterns: &[&[u8]]) -> Dfa {
        let mut class = [0u16; 256];
        let mut stride = 1usize;
        for &pat in patterns {
            for &b in pat {
                if class[b as usize] == 0 {
                    class[b as usize] = stride as u16;
                    stride += 1;
                }
            }
        }

        let mut trans = vec![0u32; stride];
        let mut match_pat = vec![NO_PAT];
        for (pat_id, &pat) in patterns.iter().enumerate() {
            let mut state = 0usize;
            for &b in pat {
                let c = class[b as usize] as usize;
                let slot = state * stride + c;
                let next = trans[slot] as usize;
                if next == 0 {
                    let id = match_pat.len();
                    trans.resize(trans.len() + stride, 0);
                    match_pat.push(NO_PAT);
                    trans[slot] = id as u32;
                    state = id;
                } else {
                    state = next;
                }
            }
            match_pat[state] = pat_id as u16;
        }

        let num_states = match_pat.len();
        let mut fail = vec![0usize; num_states];
        let mut dict_link = vec![0u32; num_states];
        let mut queue = VecDeque::new();
        for &child in &trans[..stride] {
            if child != 0 {
                queue.push_back(child as usize);
            }
        }
        while let Some(s) = queue.pop_front() {
            let f = fail[s];
            dict_link[s] = if match_pat[f] != NO_PAT { f as u32 } else { dict_link[f] };
            let s_off = s * stride;
            let f_off = f * stride;
            for c in 0..stride {
                let child = trans[s_off + c] as usize;
                if child != 0 {
                    fail[child] = trans[f_off + c] as usize;
                    queue.push_back(child);
                } else {
                    trans[s_off + c] = trans[f_off + c];
                }
            }
        }

        let stride_u32 = stride as u32;
        for slot in &mut trans {
            let target = *slot as usize;
            let has_match = match_pat[target] != NO_PAT || dict_link[target] != 0;
            *slot = ((target as u32) * stride_u32) | if has_match { MATCH_BIT } else { 0 };
        }

        Dfa { class, stride, trans, match_pat, dict_link, pat_count: patterns.len() }
    }

    fn matches_all(&self, text: &[u8]) -> bool {
        let mut remaining = self.pat_count;
        let mut found = vec![false; self.pat_count];
        let mut visited = vec![false; self.match_pat.len()];
        let mut state = 0usize;
        let stride = self.stride;
        let trans = &self.trans;
        let class = &self.class;
        for &b in text {
            let c = class[b as usize] as usize;
            let next = trans[state + c];
            if (next as i32) < 0 {
                let next_off = (next & !MATCH_BIT) as usize;
                state = next_off;
                let idx = next_off / stride;
                if !visited[idx] {
                    let mut cur = idx;
                    while cur != 0 && !visited[cur] {
                        visited[cur] = true;
                        let pat = self.match_pat[cur];
                        if pat != NO_PAT && !found[pat as usize] {
                            found[pat as usize] = true;
                            remaining -= 1;
                            if remaining == 0 {
                                return true;
                            }
                        }
                        cur = self.dict_link[cur] as usize;
                    }
                }
            } else {
                state = next as usize;
            }
        }
        false
    }
}

// --- Python ---

/// Where a Python project says what it needs.
const NEEDS: [&str; 9] = ["pyproject.toml", "requirements.txt", "requirements-dev.txt", "dev-requirements.txt", "setup.py", "setup.cfg", "tox.ini", "Pipfile", "pytest.ini"];

/// Its packages are in the home of the slot. The environment is a new one every time, because a slot
/// may be the copy of another one, and an environment knows where it was made. The packages come
/// from the cache.
const PATH: &str = "PATH=~/venv/bin:$PATH";

fn python_tests(look: &Look) -> Option<String> {
    let (more, run): (&[&str], _) = if look.any(&["pytest.ini", "conftest.py", "tests/conftest.py"]) || look.says(&NEEDS, "pytest") {
        (&["pytest"], "python -m pytest -q")
    } else if look.any(&["manage.py"]) {
        (&["django"], "python manage.py test")
    } else {
        // Only inspect .py test files when no top-level marker already picked pytest or Django.
        let mut is_pytest = false;
        let mut has_root = false;
        let mut has_tests_dir = false;
        let mut has_test_dir = false;
        'scan: for group in look.test_groups() {
            for &i in &group.indices {
                let name = &group.list[i];
                if !name.ends_with(".py") {
                    continue;
                }
                let Some(text) = look.read_in_dir(group.dir, name) else { continue };
                if !text.contains("def test") {
                    continue;
                }
                // Python's own runner finds neither functions without a class nor these names.
                if name.ends_with("_test.py") || text.contains("import pytest") || text.lines().any(|line| line.starts_with("def test") || line.starts_with("async def test")) {
                    is_pytest = true;
                    break 'scan;
                }
                if group.dir.is_empty() && !name.contains('/') {
                    has_root = true;
                } else if group.dir == "tests/" || (group.dir.is_empty() && name.starts_with("tests/")) {
                    has_tests_dir = true;
                } else if group.dir == "test/" || (group.dir.is_empty() && name.starts_with("test/")) {
                    has_test_dir = true;
                }
            }
        }
        if is_pytest {
            (&["pytest"], "python -m pytest -q")
        } else if has_root || look.any(&["tests/__init__.py", "test/__init__.py"]) {
            (&[], "python -m unittest -q")
        // It doesn't look into a directory that is no package, unless it is told to.
        } else if has_tests_dir {
            (&[], "python -m unittest discover -q -s tests")
        } else if has_test_dir {
            (&[], "python -m unittest discover -q -s test")
        } else {
            return None;
        }
    };
    Some(python(look, more).map_or_else(|| run.replacen("python", "python3", 1), |install| format!("{install} && {PATH} {run}")))
}

/// Installs what the project needs, and what we need to run it. `None` if that is nothing.
fn python(look: &Look, more: &[&str]) -> Option<String> {
    let project_rc = look.file_text("pyproject.toml");
    let project = project_rc.as_deref().map_or("", String::as_str);
    let has_uv_lock = look.any(&["uv.lock"]);
    let has_project = !project.is_empty() && project.contains("[project]");
    let has_opt_deps = !project.is_empty() && project.contains("[project.optional-dependencies]");
    let has_dep_groups = !project.is_empty() && project.contains("[dependency-groups]");
    let has_build_system = !project.is_empty() && project.contains("[build-system]");

    let mut uv_cached: Option<bool> = None;
    let mut is_uv = || *uv_cached.get_or_insert_with(|| look.has_program("uv"));

    let (mut has_test, mut has_tests, mut has_dev) = (false, false, false);
    if has_opt_deps || (has_dep_groups && is_uv()) {
        for line in project.lines() {
            let trimmed = line.trim_start();
            if !has_tests && trimmed.strip_prefix("tests").is_some_and(|rest| rest.trim_start().starts_with('=')) {
                has_tests = true;
            } else if !has_test && trimmed.strip_prefix("test").is_some_and(|rest| rest.trim_start().starts_with('=')) {
                has_test = true;
            } else if !has_dev && trimmed.strip_prefix("dev").is_some_and(|rest| rest.trim_start().starts_with('=')) {
                has_dev = true;
            }
            if has_test && has_tests && has_dev {
                break;
            }
        }
    }
    let mut extras: Vec<&str> = Vec::new();
    if has_opt_deps {
        if has_test {
            extras.push("test");
        }
        if has_tests {
            extras.push("tests");
        }
        if has_dev {
            extras.push("dev");
        }
    }
    if has_uv_lock && is_uv() {
        let extras: String = extras.iter().map(|name| format!(" --extra {name}")).collect();
        return Some(format!("uv venv -q --clear ~/venv && UV_PROJECT_ENVIRONMENT=~/venv uv sync -q --frozen{extras}"));
    }
    let mut needs = vec![];
    if has_build_system || look.any(&["setup.py"]) {
        needs.push(if extras.is_empty() { "-e .".into() } else { format!("-e '.[{}]'", extras.join(",")) });
    } else if has_project && is_uv() {
        needs.push("-r pyproject.toml".into());
    }
    if needs.is_empty() || !has_project {
        needs.extend(["requirements.txt", "requirements-dev.txt", "dev-requirements.txt"].iter().filter(|name| look.any(&[name])).map(|name| format!("-r {name}")));
    }
    if has_dep_groups && has_dev && is_uv() {
        needs.push("--group dev".into());
    }
    needs.extend(more.iter().map(|name| name.to_string()));
    let needs = needs.join(" ");
    if needs.is_empty() {
        return None;
    }
    if !is_uv() {
        return Some(format!("python3 -m venv --clear ~/venv && ~/venv/bin/pip install -q {needs}"));
    }
    let install = |version: &str| format!("uv venv -q --clear{version} ~/venv && uv pip install -q -p ~/venv {needs}");
    // Without a word about the version, packages of a few years ago may only fit an older one.
    let is_said = (!project.is_empty() && project.contains("requires-python")) || look.any(&[".python-version"]);
    Some(if is_said { install("") } else { format!("for v in 3.12 3.10; do {} && break; done", install(" -p $v")) })
}

// --- Ruby and PHP ---

fn ruby_tests(look: &Look) -> Option<String> {
    let run = match () {
        () if look.any(&["bin/rails"]) && look.any(&["test/test_helper.rb"]) => "ruby bin/rails test",
        () if look.any(&[".rspec", "spec/spec_helper.rb"]) || look.test_groups().iter().any(|g| g.indices.iter().any(|&i| g.list[i].ends_with("_spec.rb"))) => "rspec",
        () if look.file_text("Rakefile").is_some_and(|text| text.contains("TestTask") || text.contains("task :test") || text.contains("task test")) => "rake test",
        () if look.test_groups().iter().any(|g| {
            (g.dir == "test/" && g.indices.iter().any(|&i| g.list[i].ends_with(".rb")))
                || (g.dir.is_empty() && g.indices.iter().any(|&i| g.list[i].starts_with("test/") && g.list[i].ends_with(".rb")))
        }) => "ruby -Ilib -Itest -e 'Dir[\"./test/**/{test_*,*_test}.rb\"].each { |file| require file }'",
        () => return None,
    };
    Some(if look.any(&["Gemfile"]) { format!("export BUNDLE_PATH=~/bundle && bundle install --quiet && bundle exec {run}") } else { run.into() })
}

fn php_tests(look: &Look) -> Option<String> {
    let composer: Value = serde_json::from_str(&look.file_text("composer.json")?).ok()?;
    let run = match () {
        () if !composer["scripts"]["test"].is_null() => "composer test",
        () if look.any(&["phpunit.xml", "phpunit.xml.dist"]) => "vendor/bin/phpunit",
        () if look.test_groups().iter().any(|g| {
            (g.dir == "tests/" && g.indices.iter().any(|&i| g.list[i].ends_with(".php")))
                || (g.dir.is_empty() && g.indices.iter().any(|&i| g.list[i].starts_with("tests/") && g.list[i].ends_with(".php")))
        }) => "vendor/bin/phpunit tests",
        () => return None,
    };
    Some(format!("composer install --quiet --no-interaction && {run}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn read(files: Files) -> impl Fn(&str) -> Option<String> {
        |name| files.iter().find(|(file, _)| *file == name).map(|(_, text)| text.to_string())
    }

    /// On a computer with these programs.
    fn checked(here: &[&str], files: Files) -> Vec<String> {
        let file = read(files);
        let names = |dir: &str| files.iter().filter_map(|(path, _)| path.strip_prefix(dir)).filter(|name| !name.contains('/')).map(String::from).collect();
        guess_checks(&Look::new(&file, &names, &|name| here.contains(&name))).into_iter().map(|check| check.run).collect()
    }

    const VITE: &str = r#"{ "scripts": { "test": "vitest", "lint": "eslint", "dev": "vite --host" }, "devDependencies": { "vite": "1" } }"#;

    const NODE: &[&str] = &["npm", "pnpm", "yarn", "bun"];
    const NPM: &str = "npm install --no-audit --no-fund --silent --prefer-offline";

    #[test]
    fn a_project_is_checked_with_what_it_has() {
        assert_eq!(checked(NODE, &[("package.json", VITE), ("pnpm-lock.yaml", "")]), ["pnpm install --frozen-lockfile && pnpm run lint", "pnpm run test"]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "test": "echo \"Error: no test specified\"" } }"#)]), [""; 0]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "build": "tsc -b", "lint": "eslint" } }"#)]), [&format!("{NPM} && npm run lint"), "npm run build"]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "build": "next build", "typecheck": "tsc --noEmit" } }"#)]), [format!("{NPM} && npm run build")]);
        assert_eq!(checked(&[], &[("package.json", "nope"), ("Cargo.toml", ""), ("Makefile", "test:")]), ["cargo test --quiet"]);
        assert_eq!(checked(&[], &[("Makefile", "all:\n\ntest: all\n")]), ["make test"]);
    }

    #[test]
    fn a_workflow_says_it_if_nothing_else_does() {
        let workflow = "on: push\njobs:\n  a:\n    steps:\n      - run: npm publish\n      - run: make test && make publish\n      - run: ctest ${{ matrix.x }}\n      - name: Test\n        run: |\n          pytester\n          ctest --output-on-failure\n";
        assert_eq!(checked(&[], &[(".github/workflows/a.yml", "on: push\n"), (".github/workflows/ci.yml", workflow)]), ["ctest --output-on-failure"]);
        assert_eq!(checked(&[], &[(".github/workflows/ci.yml", workflow), ("go.mod", "")]), ["go test ./..."]);
        assert_eq!(checked(&[], &[(".github/workflows/ci.yaml", "- run: 'mix test'")]), ["mix test"]);
        assert_eq!(checked(&[], &[(".github/workflows/ci.txt", "- run: mix test")]), [""; 0]);
    }

    #[test]
    fn of_several_lock_files_one_counts_that_is_up_to_date_and_whose_program_is_here() {
        let both = [("package.json", VITE), ("bun.lock", ""), ("yarn.lock", "")];
        assert_eq!(checked(&["npm", "bun"], &both)[0], "bun install && bun run lint");
        assert_eq!(checked(&["npm"], &both)[0], "npx -y corepack yarn install && npx -y corepack yarn run lint");
        assert_eq!(checked(NODE, &[("package.json", VITE), ("bun.lock", ""), ("package-lock.json", "")])[1], "npm run test");
        assert_eq!(checked(&["npm"], &[("package.json", VITE), ("bun.lock", "vite"), ("package-lock.json", "")])[1], "npx -y bun run test");
    }

    #[test]
    fn python_is_tested_with_everything_it_needs() {
        fn run(here: &[&str], files: Files) -> String {
            checked(here, files).concat()
        }
        let new = "uv venv -q --clear ~/venv && ";
        let path = "&& PATH=~/venv/bin:$PATH python -m";
        assert_eq!(run(&["uv"], &[("uv.lock", ""), ("tests/conftest.py", "")]), format!("{new}UV_PROJECT_ENVIRONMENT=~/venv uv sync -q --frozen {path} pytest -q"));
        let package = "[project]\n[project.optional-dependencies]\ntest = [\"pytest\"]\n[build-system]\n";
        assert_eq!(run(&["uv"], &[("pyproject.toml", package)]), format!("for v in 3.12 3.10; do uv venv -q --clear -p $v ~/venv && uv pip install -q -p ~/venv -e '.[test]' pytest && break; done {path} pytest -q"));
        assert_eq!(run(&[], &[("requirements.txt", "flask"), ("tests.py", CLASS)]), format!("python3 -m venv --clear ~/venv && ~/venv/bin/pip install -q -r requirements.txt {path} unittest -q"));
        assert!(run(&["uv"], &[("requirements.txt", "flask"), ("pytest.ini", ""), (".python-version", "3.14")]).starts_with(&format!("{new}uv pip install ")));
        assert_eq!(run(&[], &[("tests/__init__.py", "")]), "python3 -m unittest -q");
        assert_eq!(run(&[], &[("requirements.txt", "flask")]), "");
    }

    const CLASS: &str = "import unittest\nclass T(unittest.TestCase):\n    def test_a(self): pass\n";

    #[test]
    fn tests_beside_the_code_are_found_with_nothing_that_points_to_them() {
        fn run(files: Files) -> String {
            checked(&[], files).join(", ")
        }
        assert_eq!(run(&[("calc.py", ""), ("test_calc.py", CLASS)]), "python3 -m unittest -q");
        assert_eq!(run(&[("tests/test_calc.py", CLASS)]), "python3 -m unittest discover -q -s tests");
        for (path, text) in [("test_calc.py", "def test_a(): pass"), ("calc_test.py", CLASS)] {
            assert!(run(&[(path, text)]).ends_with("install -q pytest && PATH=~/venv/bin:$PATH python -m pytest -q"), "{path}");
        }
        // The name alone is no test.
        assert_eq!(run(&[("test_data.py", "ROWS = 3"), ("contest.js", "")]), "");

        let node = "import { test } from 'node:test'";
        let nothing = r#"{ "scripts": { "test": "echo \"Error: no test specified\"", "build": "tsc" }, "dependencies": { "x": "1" } }"#;
        assert_eq!(run(&[("calc.test.js", node)]), "node --test");
        assert!(run(&[("package.json", nothing), ("test/calc.js", node), ("test/test.js", node)]).ends_with("--prefer-offline && node --test"));
        assert_eq!(run(&[("package.json", r#"{ "scripts": { "test": "jest" } }"#), ("calc.test.js", node)]), format!("{NPM} && npm run test"));

        assert!(run(&[("test/test_calc.rb", "")]).starts_with("ruby -Ilib -Itest -e "));
        assert_eq!(run(&[("Rakefile", "Minitest::TestTask.create"), ("test/test_calc.rb", "")]), "rake test");
        assert!(run(&[("Gemfile", ""), ("spec/calc_spec.rb", "")]).ends_with("&& bundle exec rspec"));
        assert!(run(&[("composer.json", "{}"), ("tests/CalcTest.php", "")]).ends_with("&& vendor/bin/phpunit tests"));
        assert!(run(&[("composer.json", r#"{ "scripts": { "test": "pest" } }"#)]).ends_with("&& composer test"));
        for (file, way) in [("pom.xml", "mvn -B -ntp test"), ("build.gradle.kts", "gradle test"), ("Calc.sln", "dotnet test")] {
            assert_eq!(run(&[(file, "")]), way);
        }
        assert_eq!(run(&[("build.gradle", ""), ("gradlew", "")]), "sh gradlew test");
    }

    /// Verbatim copy of the original implementation for differential equivalence checks.
    mod reference {
        use super::{Check, MANAGERS, NEEDS, PATH, STARTS, Value};

        pub struct Look<'a> {
            pub file: &'a dyn Fn(&str) -> Option<String>,
            pub on_path: &'a dyn Fn(&str) -> bool,
        }

        impl Look<'_> {
            fn read(&self, name: &str) -> String {
                (self.file)(name).unwrap_or_default()
            }

            fn any(&self, names: &[&str]) -> bool {
                names.iter().any(|name| (self.file)(name).is_some())
            }

            fn says(&self, names: &[&str], word: &str) -> bool {
                names.iter().any(|name| self.read(name).contains(word))
            }
        }

        pub fn guess_checks(look: &Look, names: &dyn Fn(&str) -> Vec<String>) -> Vec<Check> {
            let tests: Vec<(String, String)> = ["", "test/", "tests/", "spec/", "src/", "lib/", "__tests__/"].iter()
                .flat_map(|dir| names(dir).into_iter().filter(|name| is_test(name)).map(move |name| format!("{dir}{name}")))
                .take(100).map(|path| (path.clone(), look.read(&path))).collect();
            let mut checks = vec![];
            let node = tests.iter().any(|(path, text)| (path.contains(".test.") || path.starts_with("test")) && !path.starts_with("tests/") && text.contains("node:test"));
            let package = Package::read(look);
            if package.is_none() && node {
                checks.push(Check::new("test", "node --test"));
            }
            if let Some(package) = package {
                let is_written = |name: &str| package.script(name).is_some_and(|line| !line.contains("no test specified"));
                let mut names: Vec<_> = ["typecheck", "lint", "test"].into_iter().filter(|name| is_written(name) || *name == "test" && node).collect();
                let build = package.script("build").unwrap_or_default();
                names.retain(|name| *name != "typecheck" || !build.contains("next build"));
                if !build.is_empty() && names.iter().all(|name| *name == "lint") {
                    names.push("build");
                }
                for name in names {
                    let install = if checks.is_empty() { format!("{} && ", package.install) } else { String::new() };
                    let run = if is_written(name) || name == "build" { format!("{} run {name}", package.manager) } else { "node --test".into() };
                    checks.push(Check::new(name, &(install + &run)));
                }
            }
            let run = match () {
                () if look.any(&["Cargo.toml"]) => Some("cargo test --quiet".into()),
                () if look.any(&["go.mod"]) => Some("go test ./...".into()),
                () if look.any(&["Package.swift"]) => Some("swift test --quiet".into()),
                () if look.any(&["pom.xml"]) => Some(format!("{} -B -ntp test", if look.any(&["mvnw"]) { "sh mvnw" } else { "mvn" })),
                () if look.any(&["build.gradle", "build.gradle.kts"]) => Some(format!("{} test", if look.any(&["gradlew"]) { "sh gradlew" } else { "gradle" })),
                () if names("").iter().any(|name| [".sln", ".slnx", ".csproj", ".fsproj"].iter().any(|end| name.ends_with(end))) => Some("dotnet test".into()),
                () => python_tests(look, &tests).or_else(|| ruby_tests(look, &tests)).or_else(|| php_tests(look, &tests)),
            };
            let make = || look.read("Makefile").lines().find_map(|line| ["test", "check"].into_iter().find(|name| line.starts_with(&format!("{name}:")))).map(|name| format!("make {name}"));
            checks.extend(run.or_else(make).map(|run| Check::new("tests", &run)));
            if checks.is_empty() {
                let dir = ".github/workflows/";
                let all = names(dir).into_iter().filter(|name| name.ends_with(".yml") || name.ends_with(".yaml")).take(50);
                checks.extend(all.filter_map(|name| workflow_tests(&look.read(&format!("{dir}{name}")))).next().map(|run| Check::new("tests", &run)));
            }
            checks
        }

        fn workflow_tests(text: &str) -> Option<String> {
            let line = |line: &str| {
                let line = line.trim().trim_start_matches("- ").trim();
                let run = line.strip_prefix("run:").unwrap_or(line).trim();
                let run = ['"', '\''].iter().find_map(|quote| run.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(run);
                let is_it = STARTS.iter().any(|start| run.strip_prefix(start).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')));
                (is_it && run.len() < 300 && !run.ends_with('\\') && !run.contains("${{") && !run.contains(['|', '&', ';', '>', '<', '`', '$'])).then(|| run.to_string())
            };
            text.lines().take(5000).find_map(line)
        }

        fn is_test(name: &str) -> bool {
            let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
            ["py", "rb", "php", "js", "mjs", "cjs"].contains(&end) && (stem.starts_with("test") || ["test", "Test", "spec"].iter().any(|word| stem.ends_with(word)))
        }

        struct Package {
            json: Value,
            manager: &'static str,
            install: String,
        }

        impl Package {
            fn read(look: &Look) -> Option<Package> {
                let json: Value = serde_json::from_str(&(look.file)("package.json")?).ok()?;
                let needs: Vec<_> = ["dependencies", "devDependencies"].iter().filter_map(|key| json[key].as_object()).flat_map(|all| all.keys()).collect();
                let mut locked: Vec<_> = MANAGERS.iter().filter(|(lock, ..)| look.any(&[lock])).collect();
                let knows_all = |lock: &str| {
                    let text = look.read(lock);
                    needs.iter().take(500).all(|name| text.contains(*name))
                };
                if locked.len() > 1 && locked.iter().any(|(lock, ..)| knows_all(lock)) {
                    locked.retain(|(lock, ..)| knows_all(lock));
                }
                let (_, program, elsewhere, install) = locked.iter().find(|(_, program, ..)| (look.on_path)(program)).or(locked.first()).copied().unwrap_or(&MANAGERS[0]);
                let manager = if (look.on_path)(program) { program } else { elsewhere };
                Some(Package { manager, install: format!("{manager} {install}"), json })
            }

            fn script(&self, name: &str) -> Option<&str> {
                self.json["scripts"][name].as_str()
            }
        }

        fn python_tests(look: &Look, tests: &[(String, String)]) -> Option<String> {
            let tests: Vec<_> = tests.iter().filter(|(path, text)| path.ends_with(".py") && text.contains("def test")).collect();
            let (more, run): (&[&str], _) = match () {
                () if look.any(&["pytest.ini", "conftest.py", "tests/conftest.py"]) || look.says(&NEEDS, "pytest") => (&["pytest"], "python -m pytest -q"),
                () if look.any(&["manage.py"]) => (&["django"], "python manage.py test"),
                () if tests.iter().any(|(path, text)| path.ends_with("_test.py") || text.contains("import pytest") || text.lines().any(|line| line.starts_with("def test") || line.starts_with("async def test"))) => (&["pytest"], "python -m pytest -q"),
                () if look.any(&["tests/__init__.py", "test/__init__.py"]) || tests.iter().any(|(path, _)| !path.contains('/')) => (&[], "python -m unittest -q"),
                () if tests.iter().any(|(path, _)| path.starts_with("tests/")) => (&[], "python -m unittest discover -q -s tests"),
                () if tests.iter().any(|(path, _)| path.starts_with("test/")) => (&[], "python -m unittest discover -q -s test"),
                () => return None,
            };
            Some(python(look, more).map_or_else(|| run.replacen("python", "python3", 1), |install| format!("{install} && {PATH} {run}")))
        }

        fn python(look: &Look, more: &[&str]) -> Option<String> {
            let project = look.read("pyproject.toml");
            let has = |name: &str| project.lines().any(|line| line.trim_start().strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with('=')));
            let uv = (look.on_path)("uv");
            let extras: Vec<_> = if project.contains("[project.optional-dependencies]") { ["test", "tests", "dev"].into_iter().filter(|name| has(name)).collect() } else { vec![] };
            if uv && look.any(&["uv.lock"]) {
                let extras: String = extras.iter().map(|name| format!(" --extra {name}")).collect();
                return Some(format!("uv venv -q --clear ~/venv && UV_PROJECT_ENVIRONMENT=~/venv uv sync -q --frozen{extras}"));
            }
            let mut needs = vec![];
            if project.contains("[build-system]") || look.any(&["setup.py"]) {
                needs.push(if extras.is_empty() { "-e .".into() } else { format!("-e '.[{}]'", extras.join(",")) });
            } else if uv && project.contains("[project]") {
                needs.push("-r pyproject.toml".into());
            }
            if needs.is_empty() || !project.contains("[project]") {
                needs.extend(["requirements.txt", "requirements-dev.txt", "dev-requirements.txt"].iter().filter(|name| look.any(&[name])).map(|name| format!("-r {name}")));
            }
            if uv && project.contains("[dependency-groups]") && has("dev") {
                needs.push("--group dev".into());
            }
            needs.extend(more.iter().map(|name| name.to_string()));
            let needs = needs.join(" ");
            if needs.is_empty() {
                return None;
            }
            if !uv {
                return Some(format!("python3 -m venv --clear ~/venv && ~/venv/bin/pip install -q {needs}"));
            }
            let install = |version: &str| format!("uv venv -q --clear{version} ~/venv && uv pip install -q -p ~/venv {needs}");
            let is_said = project.contains("requires-python") || look.any(&[".python-version"]);
            Some(if is_said { install("") } else { format!("for v in 3.12 3.10; do {} && break; done", install(" -p $v")) })
        }

        fn ruby_tests(look: &Look, tests: &[(String, String)]) -> Option<String> {
            let has = |end: &str| tests.iter().any(|(path, _)| path.ends_with(end));
            let run = match () {
                () if look.any(&["bin/rails"]) && look.any(&["test/test_helper.rb"]) => "ruby bin/rails test",
                () if look.any(&[".rspec", "spec/spec_helper.rb"]) || has("_spec.rb") => "rspec",
                () if ["TestTask", "task :test", "task test"].iter().any(|word| look.says(&["Rakefile"], word)) => "rake test",
                () if tests.iter().any(|(path, _)| path.starts_with("test/") && path.ends_with(".rb")) => "ruby -Ilib -Itest -e 'Dir[\"./test/**/{test_*,*_test}.rb\"].each { |file| require file }'",
                () => return None,
            };
            Some(if look.any(&["Gemfile"]) { format!("export BUNDLE_PATH=~/bundle && bundle install --quiet && bundle exec {run}") } else { run.into() })
        }

        fn php_tests(look: &Look, tests: &[(String, String)]) -> Option<String> {
            let composer: Value = serde_json::from_str(&(look.file)("composer.json")?).ok()?;
            let run = match () {
                () if !composer["scripts"]["test"].is_null() => "composer test",
                () if look.any(&["phpunit.xml", "phpunit.xml.dist"]) => "vendor/bin/phpunit",
                () if tests.iter().any(|(path, _)| path.starts_with("tests/") && path.ends_with(".php")) => "vendor/bin/phpunit tests",
                () => return None,
            };
            Some(format!("composer install --quiet --no-interaction && {run}"))
        }
    }

    use std::cell::Cell;
    use std::collections::HashMap;
    use std::time::Instant;

    /// In-memory repository mimicking `View::text` and `View::names` with call counters.
    struct Repo {
        files: HashMap<String, String>,
        dirs: HashMap<String, Vec<String>>,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Counts {
        file_calls: usize,
        file_bytes: usize,
        names_calls: usize,
        on_path_calls: usize,
    }

    impl Repo {
        fn new(entries: Vec<(String, String)>) -> Repo {
            let mut files = HashMap::with_capacity(entries.len());
            let mut dirs: HashMap<String, Vec<String>> = HashMap::new();
            for (path, text) in entries {
                let (dir, name) = match path.rfind('/') {
                    Some(at) => (&path[..=at], &path[at + 1..]),
                    None => ("", path.as_str()),
                };
                if !files.contains_key(&path) {
                    dirs.entry(dir.to_string()).or_default().push(name.to_string());
                }
                files.insert(path, text);
            }
            Repo { files, dirs }
        }

        fn from_slice(entries: Files) -> Repo {
            Repo::new(entries.iter().map(|(p, t)| ((*p).to_string(), (*t).to_string())).collect())
        }

        fn run_current(&self, here: &[&str]) -> (Vec<Check>, Counts) {
            let file_calls = Cell::new(0usize);
            let file_bytes = Cell::new(0usize);
            let names_calls = Cell::new(0usize);
            let on_path_calls = Cell::new(0usize);
            let file = |path: &str| {
                file_calls.set(file_calls.get() + 1);
                let out = self.files.get(path).cloned();
                if let Some(ref text) = out {
                    file_bytes.set(file_bytes.get() + text.len());
                }
                out
            };
            let names = |dir: &str| {
                names_calls.set(names_calls.get() + 1);
                self.dirs.get(dir).cloned().unwrap_or_default()
            };
            let on_path = |program: &str| {
                on_path_calls.set(on_path_calls.get() + 1);
                here.contains(&program)
            };
            let out = guess_checks(&Look::new(&file, &names, &on_path));
            (out, Counts { file_calls: file_calls.get(), file_bytes: file_bytes.get(), names_calls: names_calls.get(), on_path_calls: on_path_calls.get() })
        }

        fn run_reference(&self, here: &[&str]) -> (Vec<Check>, Counts) {
            let file_calls = Cell::new(0usize);
            let file_bytes = Cell::new(0usize);
            let names_calls = Cell::new(0usize);
            let on_path_calls = Cell::new(0usize);
            let file = |path: &str| {
                file_calls.set(file_calls.get() + 1);
                let out = self.files.get(path).cloned();
                if let Some(ref text) = out {
                    file_bytes.set(file_bytes.get() + text.len());
                }
                out
            };
            let names = |dir: &str| {
                names_calls.set(names_calls.get() + 1);
                self.dirs.get(dir).cloned().unwrap_or_default()
            };
            let on_path = |program: &str| {
                on_path_calls.set(on_path_calls.get() + 1);
                here.contains(&program)
            };
            let out = reference::guess_checks(&reference::Look { file: &file, on_path: &on_path }, &names);
            (out, Counts { file_calls: file_calls.get(), file_bytes: file_bytes.get(), names_calls: names_calls.get(), on_path_calls: on_path_calls.get() })
        }
    }

    fn assert_same(label: &str, repo: &Repo, here: &[&str]) -> (Counts, Counts) {
        let (actual, actual_counts) = repo.run_current(here);
        let (expected, ref_counts) = repo.run_reference(here);
        assert_eq!(actual, expected, "mismatch in scenario: {label}");
        (actual_counts, ref_counts)
    }

    #[test]
    fn differential_equivalence_holds_across_all_project_types_and_edge_cases() {
        let cases: Vec<(&str, Vec<(&str, &str)>, Vec<&str>)> = vec![
            ("empty repo", vec![], vec![]),
            ("rust simple", vec![("Cargo.toml", "[package]\nname = \"a\"")], vec![]),
            ("rust with node test", vec![("Cargo.toml", ""), ("src/a.test.js", "import 'node:test'")], vec![]),
            ("rust with tests dir node test ignored", vec![("Cargo.toml", ""), ("tests/a.test.js", "import 'node:test'")], vec![]),
            ("go", vec![("go.mod", "module x")], vec![]),
            ("swift", vec![("Package.swift", "")], vec![]),
            ("maven plain", vec![("pom.xml", "")], vec![]),
            ("maven wrapper", vec![("pom.xml", ""), ("mvnw", "")], vec![]),
            ("gradle groovy", vec![("build.gradle", "")], vec![]),
            ("gradle kotlin wrapper", vec![("build.gradle.kts", ""), ("gradlew", "")], vec![]),
            ("dotnet sln", vec![("App.sln", "")], vec![]),
            ("dotnet slnx", vec![("App.slnx", "")], vec![]),
            ("dotnet csproj", vec![("App.csproj", "")], vec![]),
            ("dotnet fsproj", vec![("App.fsproj", "")], vec![]),
            ("js full scripts", vec![("package.json", r#"{"scripts":{"typecheck":"tsc","lint":"eslint","test":"vitest","build":"vite build"}}"#), ("pnpm-lock.yaml", "")], vec!["pnpm"]),
            ("js next build hides typecheck", vec![("package.json", r#"{"scripts":{"typecheck":"tsc","lint":"eslint","build":"next build"}}"#)], vec![]),
            ("js build only when no test or typecheck", vec![("package.json", r#"{"scripts":{"typecheck":"tsc","build":"tsc -b"}}"#)], vec![]),
            ("js lint plus build", vec![("package.json", r#"{"scripts":{"lint":"eslint","build":"tsc -b"}}"#)], vec![]),
            ("js node test fills placeholder", vec![("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\"","lint":"eslint"}}"#), ("test/a.js", "node:test")], vec!["npm"]),
            ("js node test in mjs", vec![("a.test.mjs", "import test from 'node:test'")], vec![]),
            ("js node test in cjs", vec![("lib/a.test.cjs", "require('node:test')")], vec![]),
            ("js invalid json falls back", vec![("package.json", "{bad"), ("Makefile", "check:\n\techo ok\n")], vec![]),
            ("js plus rust polyglot", vec![("package.json", VITE), ("Cargo.toml", ""), ("yarn.lock", "")], vec!["yarn"]),
            ("js plus makefile", vec![("package.json", VITE), ("Makefile", "test:\n\techo ok\n")], vec!["npm"]),
            ("python pytest ini", vec![("pytest.ini", ""), ("uv.lock", "")], vec!["uv"]),
            ("python conftest root", vec![("conftest.py", ""), ("pyproject.toml", "[project]\nrequires-python = \">=3.12\"\n[dependency-groups]\ndev = [\"pytest\"]\n")], vec!["uv"]),
            ("python tests conftest", vec![("tests/conftest.py", ""), ("pyproject.toml", "[project]\n[project.optional-dependencies]\ntests = [\"a\"]\ndev = [\"b\"]\n[build-system]\n")], vec!["uv"]),
            ("python needs pytest in setup.cfg", vec![("setup.cfg", "pytest"), ("setup.py", ""), ("requirements-dev.txt", "a")], vec![]),
            ("python django manage.py", vec![("manage.py", ""), ("requirements.txt", "django")], vec!["uv"]),
            ("python top-level async def test", vec![("test_a.py", "async def test_x():\n    pass\n")], vec![]),
            ("python _test.py suffix", vec![("tests/foo_test.py", CLASS)], vec![]),
            ("python import pytest", vec![("tests/test_a.py", "import pytest\nclass C:\n    def test_a(self): pass\n")], vec![]),
            ("python unittest root", vec![("test_a.py", CLASS)], vec![]),
            ("python unittest tests init", vec![("tests/__init__.py", "")], vec![]),
            ("python unittest test init", vec![("test/__init__.py", "")], vec![]),
            ("python unittest tests dir", vec![("tests/test_a.py", CLASS)], vec![]),
            ("python unittest test dir", vec![("test/test_a.py", CLASS)], vec![]),
            ("python src test ignored for unittest", vec![("src/test_a.py", CLASS)], vec![]),
            ("python src async def triggers pytest", vec![("src/test_a.py", "async def test_x(): pass")], vec![]),
            ("python node:test inside py file", vec![("test_weird.py", "# node:test\nclass T:\n    def test_a(self): pass\n")], vec![]),
            ("python uv no python version", vec![("pyproject.toml", "[project]\n"), ("pytest.ini", "")], vec!["uv"]),
            ("python uv with .python-version", vec![("pyproject.toml", "[project]\n"), (".python-version", "3.12"), ("pytest.ini", "")], vec!["uv"]),
            ("ruby rails", vec![("bin/rails", ""), ("test/test_helper.rb", ""), ("Gemfile", "")], vec![]),
            ("ruby rails missing helper", vec![("bin/rails", ""), ("Gemfile", "")], vec![]),
            ("ruby rspec dotfile", vec![(".rspec", "")], vec![]),
            ("ruby rspec helper", vec![("spec/spec_helper.rb", ""), ("Gemfile", "")], vec![]),
            ("ruby spec file", vec![("spec/calc_spec.rb", "")], vec![]),
            ("ruby rake TestTask", vec![("Rakefile", "Rake::TestTask.new")], vec![]),
            ("ruby rake task :test", vec![("Rakefile", "task :test do\nend")], vec![]),
            ("ruby rake task test", vec![("Rakefile", "task test => :build")], vec![]),
            ("ruby rake unrelated falls back to minitest", vec![("Rakefile", "task :lint"), ("test/test_a.rb", "")], vec![]),
            ("php composer script", vec![("composer.json", r#"{"scripts":{"test":"phpunit"}}"#)], vec![]),
            ("php composer null script uses phpunit.xml", vec![("composer.json", r#"{"scripts":{"test":null}}"#), ("phpunit.xml", "")], vec![]),
            ("php phpunit dist", vec![("composer.json", "{}"), ("phpunit.xml.dist", "")], vec![]),
            ("php tests dir", vec![("composer.json", "{}"), ("tests/FooTest.php", "")], vec![]),
            ("php invalid json", vec![("composer.json", "{"), ("tests/FooTest.php", "")], vec![]),
            ("makefile check before test", vec![("Makefile", "testing:\n\techo no\ncheck:\n\techo c\ntest:\n\techo t\n")], vec![]),
            ("makefile test before check", vec![("Makefile", "test:\n\techo t\ncheck:\n\techo c\n")], vec![]),
            ("workflow quotes and filters", vec![
                (".github/workflows/a.yml", "- run: \"cargo test --all | cat\"\n- run: 'go test ./...' \\\n- run: \"bazel test //...\"\n"),
            ], vec![]),
            ("workflow skips non-matching prefixes", vec![
                (".github/workflows/ci.yaml", "jobs:\n  t:\n    steps:\n      - run: pytester\n      - run: cargo testx\n      - run: zig build test\n"),
            ], vec![]),
        ];

        for (label, files, here) in cases {
            let repo = Repo::from_slice(&files);
            assert_same(label, &repo, &here);
        }
    }

    #[test]
    fn multi_lockfile_selection_matches_reference_exhaustively() {
        let pkg = r#"{"scripts":{"test":"vitest","lint":"eslint"},"dependencies":{"react":"1","react-dom":"1","":"0","a":"1","@types/node":"1"},"devDependencies":{"react":"1","vite":"1","café":"1"}}"#;
        let full = "react react-dom a @types/node vite café";
        let partial = "react vite";
        let lock_names = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];
        let here_sets: &[&[&str]] = &[&[], &["npm"], &["pnpm"], &["yarn"], &["bun"], &["npm", "bun"], &["pnpm", "yarn"], NODE];

        for present_mask in 1usize..(1 << 5) {
            let present: Vec<usize> = (0..5).filter(|i| present_mask & (1 << i) != 0).collect();
            for up_mask in 0usize..(1 << present.len()) {
                let mut entries = vec![("package.json".to_string(), pkg.to_string())];
                for (bit, &idx) in present.iter().enumerate() {
                    let body = if up_mask & (1 << bit) != 0 { full } else { partial };
                    entries.push((lock_names[idx].to_string(), body.to_string()));
                }
                let repo = Repo::new(entries);
                for here in here_sets {
                    assert_same(&format!("mask={present_mask:#x} up={up_mask:#x} here={here:?}"), &repo, here);
                }
            }
        }
    }

    #[test]
    fn package_500_dependency_cap_and_hostile_inputs_match_reference() {
        // 505 deps with a duplicate in the first 500; dep #502 is absent from lockfile 1,
        // so lockfile 1 MUST still count as up-to-date because only the first 500 keys are checked.
        let mut deps = String::from("{");
        let mut lock1 = String::new();
        for i in 0..499 {
            if i > 0 {
                deps.push(',');
            }
            let name = format!("pkg-{i:04}");
            deps.push_str(&format!("\"{name}\":\"1\""));
            lock1.push_str(&name);
            lock1.push('\n');
        }
        deps.push('}');
        let dev = r#"{"pkg-0001":"1","pkg-extra-501":"1","pkg-extra-502":"1"}"#;
        let pkg = format!(r#"{{"scripts":{{"test":"vitest"}},"dependencies":{deps},"devDependencies":{dev}}}"#);
        let lock2 = format!("{lock1}pkg-extra-501\npkg-extra-502\n");
        let repo = Repo::new(vec![
            ("package.json".into(), pkg),
            ("package-lock.json".into(), lock1),
            ("pnpm-lock.yaml".into(), lock2),
        ]);
        assert_same("500-dep cap", &repo, &["npm", "pnpm"]);
        assert_same("500-dep cap no npm", &repo, &["pnpm"]);

        // Hostile shared-prefix deps + very long workflow line (299 vs 300 chars) + 100-test-file cap.
        let mut h_deps = String::from("{");
        let mut h_lock = "a".repeat(2000);
        for i in 0..100 {
            if i > 0 {
                h_deps.push(',');
            }
            let name = format!("{}{i:03}", "a".repeat(50));
            h_deps.push_str(&format!("\"{name}\":\"1\""));
            if i < 99 {
                h_lock.push_str(&name);
            }
        }
        h_deps.push('}');
        let h_pkg = format!(r#"{{"scripts":{{"test":"jest"}},"dependencies":{h_deps}}}"#);
        let h_lock_full = format!("{h_lock}{}099", "a".repeat(50));
        let hostile_repo = Repo::new(vec![
            ("package.json".into(), h_pkg),
            ("package-lock.json".into(), h_lock),
            ("yarn.lock".into(), h_lock_full),
        ]);
        assert_same("hostile shared prefix", &hostile_repo, NODE);

        // 100-file test cap: 100 files in tests/ prevent src/x.test.js from being inspected.
        let mut capped = Vec::new();
        for i in 0..100 {
            capped.push((format!("tests/test_{i:03}.py"), "ROWS = 1".to_string()));
        }
        capped.push(("src/x.test.js".into(), "import 'node:test'".into()));
        capped.push(("spec/a_spec.rb".into(), String::new()));
        assert_same("100-test-file cap", &Repo::new(capped), &[]);

        // Workflow boundary: line len 299 accepted, line len 300 rejected.
        let ok_299 = format!("pytest {}", "a".repeat(299 - 7));
        let bad_300 = format!("pytest {}", "a".repeat(300 - 7));
        assert_eq!(ok_299.len(), 299);
        assert_eq!(bad_300.len(), 300);
        assert_same("workflow 300 rejected then 299 accepted", &Repo::new(vec![
            (".github/workflows/ci.yml".into(), format!("- run: {bad_300}\n- run: {ok_299}\n")),
        ]), &[]);
    }

    #[test]
    fn workflow_first_byte_dispatch_covers_every_command_exactly() {
        let mut from_dispatch = Vec::new();
        for b in 0u8..=255 {
            for &cmd in workflow_starts(b) {
                assert_eq!(cmd.as_bytes()[0], b, "wrong bucket for {cmd}");
                from_dispatch.push(cmd);
            }
        }
        from_dispatch.sort_unstable();
        let mut expected = STARTS.to_vec();
        expected.sort_unstable();
        assert_eq!(from_dispatch, expected);

        // Verify every command in STARTS matches identically against reference.
        for cmd in STARTS {
            let repo = Repo::new(vec![
                (".github/workflows/ci.yml".into(), format!("- run: {cmd} --flag\n")),
            ]);
            assert_same(cmd, &repo, &[]);
        }
    }

    #[test]
    fn all_matcher_handles_overlaps_utf8_long_patterns_and_batch_splits() {
        // Overlapping patterns (substring / prefix / suffix / single-byte / UTF-8).
        let pats = ["a", "ab", "bc", "abc", "react", "react-dom", "@types/react", "café", "é"];
        let matcher = AllMatcher::new(&pats);
        assert!(matcher.matches_all("xx @types/react-dom abc café yy"));
        assert!(!matcher.matches_all("xx @types/react-dom ab café yy"));

        // Long pattern (> MAX_DFA_PAT_LEN) alongside normal DFA patterns.
        let long_pat = "z".repeat(MAX_DFA_PAT_LEN + 50);
        let mixed: Vec<&str> = vec!["alpha", "beta", "gamma", "delta", "epsilon", long_pat.as_str()];
        let mixed_matcher = AllMatcher::new(&mixed);
        let haystack = format!("alpha beta gamma delta epsilon {long_pat}");
        assert!(mixed_matcher.matches_all(&haystack));
        assert!(!mixed_matcher.matches_all(&haystack[..haystack.len() - 1]));

        // Multi-batch DFA split (forces > 1 batch when states * stride > MAX_TABLE_ENTRIES).
        let big_pats: Vec<String> = (0..40)
            .map(|i| {
                let mut s = String::with_capacity(400);
                for j in 0..380 {
                    s.push((b'!' + ((i * 7 + j) % 90) as u8) as char);
                }
                s.push_str(&format!("_{i:02}"));
                s
            })
            .collect();
        let big_refs: Vec<&str> = big_pats.iter().map(String::as_str).collect();
        let (batches, long) = build_dfa_batches(&big_refs);
        assert!(batches.len() > 1, "expected multi-batch split");
        assert!(long.is_empty());
        let multi = AllMatcher::new(&big_refs);
        let full = big_pats.join("\n");
        assert!(multi.matches_all(&full));
        assert!(!multi.matches_all(&full[..full.len() - 2]));

        // Adversarial suffix-collision input that trips Wu-Manber's work budget into linear DFA fallback.
        let suffix_pats: Vec<String> = (0..60).map(|i| format!("{i:02}{}", "a".repeat(50))).collect();
        let suffix_refs: Vec<&str> = suffix_pats.iter().map(String::as_str).collect();
        let suffix_matcher = AllMatcher::new(&suffix_refs);
        let mut suffix_haystack = "a".repeat(20_000);
        for pat in &suffix_pats {
            suffix_haystack.push_str(pat);
        }
        assert!(suffix_matcher.matches_all(&suffix_haystack));
        assert!(!suffix_matcher.matches_all(&suffix_haystack[..suffix_haystack.len() - 52]));

        // Patterns longer than the 256-byte Wu-Manber prefix window still match their full length.
        let wide_pats: Vec<String> = (0..10).map(|i| format!("{}{i:02}", "x".repeat(300))).collect();
        let wide_refs: Vec<&str> = wide_pats.iter().map(String::as_str).collect();
        let wide_matcher = AllMatcher::new(&wide_refs);
        let wide_haystack = wide_pats.join("\n");
        assert!(wide_matcher.matches_all(&wide_haystack));
        assert!(!wide_matcher.matches_all(&wide_haystack[..wide_haystack.len() - 1]));

        // Many 1-byte patterns bypass Wu-Manber cleanly via DFA path.
        let single_chars: Vec<String> = (b'a'..=b'z').map(|c| (c as char).to_string()).collect();
        let single_refs: Vec<&str> = single_chars.iter().map(String::as_str).collect();
        let single_matcher = AllMatcher::new(&single_refs);
        assert!(single_matcher.wm.is_none());
        assert!(single_matcher.matches_all("the quick brown fox jumps over the lazy dog"));
        assert!(!single_matcher.matches_all("the quick brown fox jumps over the lazy do"));
    }

    #[test]
    fn lazy_cached_look_avoids_redundant_blob_and_directory_reads() {
        // Lightweight equivalents of each workload so debug test runs stay well under 100 ms.
        let mut rust_entries = vec![("Cargo.toml".into(), "[package]\n".into())];
        for i in 0..100 {
            rust_entries.push((format!("tests/test_{i:03}.py"), "def test_a(): pass\n".into()));
        }
        let (cur, ref_c) = assert_same("rust_counts", &Repo::new(rust_entries), &[]);
        assert_eq!(cur.file_calls, 0);
        assert!(ref_c.file_calls >= 100);

        let mut js_ok = vec![
            ("package.json".into(), r#"{"scripts":{"test":"vitest"},"dependencies":{"react":"1","vite":"1","zod":"1","ts":"1","eslint":"1"}}"#.into()),
            ("package-lock.json".into(), "react vite zod ts eslint".into()),
            ("pnpm-lock.yaml".into(), "react vite zod ts eslint".into()),
        ];
        let mut js_outdated = vec![
            ("package.json".into(), r#"{"scripts":{"test":"vitest"},"dependencies":{"react":"1","vite":"1","zod":"1","ts":"1","eslint":"1"}}"#.into()),
            ("package-lock.json".into(), "react vite zod ts".into()),
            ("pnpm-lock.yaml".into(), "react vite zod ts eslint".into()),
        ];
        for i in 0..50 {
            js_ok.push((format!("tests/t{i}.test.js"), "x".into()));
            js_ok.push((format!("__tests__/t{i}.test.js"), "x".into()));
            js_outdated.push((format!("tests/t{i}.test.js"), "x".into()));
            js_outdated.push((format!("__tests__/t{i}.test.js"), "x".into()));
        }
        let (cur, ref_c) = assert_same("js_ok_counts", &Repo::new(js_ok), NODE);
        assert_eq!(cur.file_calls, 2);
        assert_eq!(cur.on_path_calls, 1);
        assert!(ref_c.file_calls >= 105);

        let (cur, _) = assert_same("js_outdated_counts", &Repo::new(js_outdated), NODE);
        assert_eq!(cur.file_calls, 3);
        assert_eq!(cur.on_path_calls, 2);

        let mut py_entries = vec![
            ("pyproject.toml".into(), "[project]\n".into()),
            ("uv.lock".into(), "version = 1\n".into()),
            ("tests/conftest.py".into(), "import pytest\n".into()),
        ];
        for i in 0..100 {
            py_entries.push((format!("tests/test_{i:03}.py"), "def test_a(): pass\n".into()));
        }
        let (cur, ref_c) = assert_same("python_counts", &Repo::new(py_entries), &["uv"]);
        assert_eq!(cur.file_calls, 1);
        assert!(ref_c.file_calls >= 100);

        let mut ruby_entries = vec![("Gemfile".into(), "source 'x'\n".into())];
        for i in 0..100 {
            ruby_entries.push((format!("spec/m{i:03}_spec.rb"), "describe {}\n".into()));
        }
        let (cur, ref_c) = assert_same("ruby_counts", &Repo::new(ruby_entries), &[]);
        assert_eq!(cur.file_calls, 0);
        assert!(ref_c.file_calls >= 100);

        let mut php_entries = vec![("composer.json".into(), "{}".into())];
        for i in 0..100 {
            php_entries.push((format!("tests/M{i:03}Test.php"), "<?php\n".into()));
        }
        let (cur, ref_c) = assert_same("php_counts", &Repo::new(php_entries), &[]);
        assert_eq!(cur.file_calls, 1);
        assert!(ref_c.file_calls >= 100);

        let (cur, ref_c) = assert_same("empty_counts", &Repo::from_slice(&[]), &[]);
        assert_eq!(cur.file_calls, 0);
        assert!(ref_c.file_calls >= 25);
    }

    #[test]
    fn randomized_repositories_match_reference_implementation() {
        let seed: u64 = 0x5EED_C4EC_4501_2027;
        let mut state = seed;
        let mut next = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let all_here = ["npm", "pnpm", "yarn", "bun", "uv"];
        let static_files: &[(&str, &str)] = &[
            ("Cargo.toml", "[package]"),
            ("go.mod", "module m"),
            ("Package.swift", ""),
            ("pom.xml", ""),
            ("mvnw", ""),
            ("build.gradle", ""),
            ("build.gradle.kts", ""),
            ("gradlew", ""),
            ("App.sln", ""),
            ("pytest.ini", ""),
            ("conftest.py", ""),
            ("tests/conftest.py", ""),
            ("manage.py", ""),
            ("tests/__init__.py", ""),
            ("test/__init__.py", ""),
            ("uv.lock", ""),
            ("setup.py", ""),
            ("requirements.txt", "flask"),
            ("requirements-dev.txt", "pytest"),
            (".python-version", "3.12"),
            ("pyproject.toml", "[project]\n[project.optional-dependencies]\ntest = [\"pytest\"]\n[dependency-groups]\ndev = [\"ruff\"]\n[build-system]\n"),
            ("bin/rails", ""),
            ("test/test_helper.rb", ""),
            (".rspec", ""),
            ("spec/spec_helper.rb", ""),
            ("Rakefile", "task :test"),
            ("Gemfile", ""),
            ("composer.json", r#"{"scripts":{}}"#),
            ("phpunit.xml", ""),
            ("Makefile", "all:\ncheck:\n\techo ok\n"),
            (".github/workflows/ci.yml", "- run: cargo test\n"),
        ];
        let test_candidates: &[(&str, &str)] = &[
            ("test_a.py", CLASS),
            ("a_test.py", "def test_a(): pass"),
            ("tests/test_b.py", CLASS),
            ("test/test_c.py", "import pytest\ndef test_c(): pass"),
            ("src/test_d.py", "async def test_d(): pass"),
            ("a.test.js", "import 'node:test'"),
            ("test/a.js", "import 'node:test'"),
            ("tests/a.test.js", "import 'node:test'"),
            ("spec/a_spec.rb", ""),
            ("test/test_a.rb", ""),
            ("tests/ATest.php", ""),
            ("test_data.py", "X = 1"),
        ];

        for case in 0..250 {
            let mut entries: Vec<(String, String)> = Vec::new();
            if next().is_multiple_of(3) {
                let pkg = match next() % 4 {
                    0 => VITE,
                    1 => r#"{"scripts":{"test":"echo \"Error: no test specified\"","build":"next build","typecheck":"tsc"}}"#,
                    2 => r#"{"scripts":{"lint":"eslint","build":"tsc"},"dependencies":{"vite":"1","zod":"1"}}"#,
                    _ => "not json",
                };
                entries.push(("package.json".into(), pkg.into()));
                for (lock, ..) in MANAGERS {
                    if next().is_multiple_of(4) {
                        let body = if next().is_multiple_of(2) { "vite zod" } else { "vite" };
                        entries.push((lock.into(), body.into()));
                    }
                }
            }
            for &(path, body) in static_files {
                if next() % 11 == 0 {
                    entries.push((path.into(), body.into()));
                }
            }
            for &(path, body) in test_candidates {
                if next() % 7 == 0 {
                    entries.push((path.into(), body.into()));
                }
            }
            let here: Vec<&str> = all_here.iter().copied().filter(|_| next().is_multiple_of(2)).collect();
            let repo = Repo::new(entries);
            assert_same(&format!("seed={seed:#x} case={case}"), &repo, &here);
        }
    }

    fn build_bench_workloads() -> Vec<(&'static str, Repo, Vec<&'static str>, usize)> {
        // 1. Rust repo with 500 root files and 100 test files in tests/.
        let mut rust_entries = vec![("Cargo.toml".into(), "[package]\nname = \"app\"\n".into())];
        for i in 0..500 {
            rust_entries.push((format!("file_{i:04}.txt"), "hello".into()));
        }
        for i in 0..100 {
            rust_entries.push((format!("tests/test_{i:03}.py"), format!("def test_{i}():\n    assert True\n").repeat(20)));
        }

        // 2 & 3. JS/TS monorepo with 400 deps, 2 x ~5 MB lockfiles, 100 test files.
        let mut dep_names = Vec::with_capacity(400);
        let mut deps_json = String::from("{");
        for i in 0..400 {
            let name = match i % 5 {
                0 => format!("@types/pkg-component-{i:03}"),
                1 => format!("@babel/plugin-transform-{i:03}"),
                2 => format!("eslint-plugin-feature-{i:03}"),
                3 => format!("@radix-ui/react-primitive-{i:03}"),
                _ => format!("awesome-utility-lib-{i:03}"),
            };
            if i > 0 {
                deps_json.push(',');
            }
            deps_json.push_str(&format!("\"{name}\":\"^1.0.0\""));
            dep_names.push(name);
        }
        deps_json.push('}');
        let pkg_json = format!(r#"{{"name":"monorepo","scripts":{{"typecheck":"tsc --noEmit","lint":"eslint .","test":"vitest run"}},"dependencies":{deps_json}}}"#);
        let mut lock_full = String::with_capacity(5_200_000);
        let filler = "    \"integrity\": \"sha512-abcdef0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ+/0123456789abcdef==\",\n";
        for (i, name) in dep_names.iter().enumerate() {
            lock_full.push_str(&format!("  \"node_modules/{name}\": {{\n    \"version\": \"1.0.{i}\",\n"));
            for _ in 0..145 {
                lock_full.push_str(filler);
            }
            lock_full.push_str("  },\n");
        }
        let mut lock_missing_last = lock_full.clone();
        // Remove the very last dependency so lockfile 1 is outdated.
        if let Some(pos) = lock_missing_last.rfind(&dep_names[399]) {
            lock_missing_last.truncate(pos);
        }

        let mut js_both_ok = vec![
            ("package.json".into(), pkg_json.clone()),
            ("package-lock.json".into(), lock_full.clone()),
            ("pnpm-lock.yaml".into(), lock_full.clone()),
        ];
        let mut js_outdated_first = vec![
            ("package.json".into(), pkg_json),
            ("package-lock.json".into(), lock_missing_last),
            ("pnpm-lock.yaml".into(), lock_full),
        ];
        for i in 0..50 {
            let body = format!("import {{ describe, it }} from 'vitest';\ndescribe('s{i}', () => {{}});\n").repeat(30);
            js_both_ok.push((format!("tests/mod_{i:02}.test.js"), body.clone()));
            js_both_ok.push((format!("__tests__/mod_{i:02}.test.js"), body.clone()));
            js_outdated_first.push((format!("tests/mod_{i:02}.test.js"), body.clone()));
            js_outdated_first.push((format!("__tests__/mod_{i:02}.test.js"), body));
        }

        // 4. Python pytest repo with pyproject.toml, 2 MB uv.lock, tests/conftest.py, 100 test files.
        let mut py_entries = vec![
            ("pyproject.toml".into(), "[project]\nname = \"app\"\n[project.optional-dependencies]\ntest = [\"pytest\"]\n".into()),
            ("uv.lock".into(), "version = 1\n".to_string() + &"[[package]]\nname = \"dep\"\nversion = \"1.0.0\"\n".repeat(45_000)),
            ("tests/conftest.py".into(), "import pytest\n".into()),
        ];
        for i in 0..100 {
            py_entries.push((format!("tests/test_{i:03}.py"), format!("def test_case_{i}():\n    assert 1 == 1\n").repeat(20)));
        }

        // 5. Ruby repo with Gemfile + 100 spec files.
        let mut ruby_entries = vec![("Gemfile".into(), "source 'https://rubygems.org'\n".into())];
        for i in 0..100 {
            ruby_entries.push((format!("spec/mod_{i:03}_spec.rb"), format!("RSpec.describe 'M{i}' do\nend\n").repeat(20)));
        }

        // 6. PHP repo with composer.json + 100 test files.
        let mut php_entries = vec![("composer.json".into(), r#"{"name":"acme/app"}"#.into())];
        for i in 0..100 {
            php_entries.push((format!("tests/Mod{i:03}Test.php"), format!("<?php class Mod{i:03}Test {{}}\n").repeat(20)));
        }

        // 7. Large Makefile (10,000 lines) & large workflow (5,000 lines).
        let mut big_make = String::with_capacity(300_000);
        for i in 0..9999 {
            big_make.push_str(&format!("target_{i:05}:\n\t@echo building {i}\n"));
        }
        big_make.push_str("test:\n\t@echo ok\n");
        let make_entries = vec![("Makefile".into(), big_make)];

        let mut big_wf = String::with_capacity(200_000);
        for i in 0..2495 {
            big_wf.push_str(&format!("      - name: Step {i:04}\n        run: echo step {i}\n"));
        }
        big_wf.push_str("      - run: cargo test --workspace\n");
        let wf_entries = vec![(".github/workflows/ci.yml".into(), big_wf)];

        // 8. Hostile shared-prefix 400 deps x 1 MB 'a' lockfiles.
        let mut h_deps = String::from("{");
        let mut h_lock1 = "a".repeat(1_000_000);
        for i in 0..400 {
            if i > 0 {
                h_deps.push(',');
            }
            let name = format!("{}{i:03}", "a".repeat(60));
            h_deps.push_str(&format!("\"{name}\":\"1\""));
            if i < 399 {
                h_lock1.push_str(&name);
            }
        }
        h_deps.push('}');
        let h_lock2 = format!("{h_lock1}{}399", "a".repeat(60));
        let hostile_entries = vec![
            ("package.json".into(), format!(r#"{{"scripts":{{"test":"vitest"}},"dependencies":{h_deps}}}"#)),
            ("package-lock.json".into(), h_lock1),
            ("pnpm-lock.yaml".into(), h_lock2),
        ];

        vec![
            ("rust_100_tests", Repo::new(rust_entries), vec![], 100),
            ("js_monorepo_2_locks_ok", Repo::new(js_both_ok), NODE.to_vec(), 1),
            ("js_monorepo_outdated_first", Repo::new(js_outdated_first), NODE.to_vec(), 1),
            ("python_pytest_uv_2mb", Repo::new(py_entries), vec!["uv"], 50),
            ("ruby_100_specs", Repo::new(ruby_entries), vec![], 100),
            ("php_100_tests", Repo::new(php_entries), vec![], 100),
            ("large_makefile_10k", Repo::new(make_entries), vec![], 50),
            ("large_workflow_5k", Repo::new(wf_entries), vec![], 50),
            ("hostile_prefix_400x1mb", Repo::new(hostile_entries), NODE.to_vec(), 1),
        ]
    }

    #[test]
    #[ignore]
    fn bench_guess_checks() {
        let workloads = build_bench_workloads();
        println!("| workload | current_us | ref_us | speedup | file_calls (cur/ref) | file_kb (cur/ref) | names_calls (cur/ref) | on_path (cur/ref) |");
        println!("|---|---:|---:|---:|---:|---:|---:|---:|");
        for (name, repo, here, batch) in &workloads {
            let (cur_checks, cur_counts) = repo.run_current(here);
            let (ref_checks, ref_counts) = repo.run_reference(here);
            assert_eq!(cur_checks, ref_checks, "bench mismatch in {name}");

            let measure = |f: &dyn Fn()| -> f64 {
                // Warmup
                f();
                let mut samples = Vec::with_capacity(5);
                for _ in 0..5 {
                    let start = Instant::now();
                    for _ in 0..*batch {
                        f();
                    }
                    samples.push(start.elapsed().as_secs_f64() * 1e6 / (*batch as f64));
                }
                samples.sort_by(f64::total_cmp);
                samples[2]
            };

            let cur_us = measure(&|| {
                let (out, _) = repo.run_current(here);
                std::hint::black_box(out);
            });
            let ref_us = measure(&|| {
                let (out, _) = repo.run_reference(here);
                std::hint::black_box(out);
            });
            let speedup = ref_us / cur_us.max(0.001);
            println!(
                "| {name} | {cur_us:.1} | {ref_us:.1} | {speedup:.1}x | {}/{} | {}/{} | {}/{} | {}/{} |",
                cur_counts.file_calls,
                ref_counts.file_calls,
                cur_counts.file_bytes / 1024,
                ref_counts.file_bytes / 1024,
                cur_counts.names_calls,
                ref_counts.names_calls,
                cur_counts.on_path_calls,
                ref_counts.on_path_calls,
            );
        }
    }
}
