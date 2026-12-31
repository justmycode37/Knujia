//! What a project seems to need, from the files at its top and its first tests. `file` reads one of
//! them, if it is there.

use crate::Preview;
use knujia_core::policy::Check;
use serde_json::Value;

/// What has to pass before work lands. For the first day of a project: after that people decide.
/// `names` lists the files right in a directory, such as "" or "src/".
pub fn checks(file: &dyn Fn(&str) -> Option<String>, names: &dyn Fn(&str) -> Vec<String>) -> Vec<Check> {
    guess_checks(&Look { file, on_path: &on_path }, names)
}

/// How the product is started. What the project says itself, in a Procfile, comes first.
pub fn preview(file: &dyn Fn(&str) -> Option<String>) -> Option<Preview> {
    guess_preview(&Look { file, on_path: &on_path })
}

/// The files of a project, and the programs of this computer.
struct Look<'a> {
    file: &'a dyn Fn(&str) -> Option<String>,
    on_path: &'a dyn Fn(&str) -> bool,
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

fn on_path(program: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| dir.join(program).is_file())
}

fn guess_checks(look: &Look, names: &dyn Fn(&str) -> Vec<String>) -> Vec<Check> {
    // Where small projects have their tests, with what is in them. A name alone says too little.
    let tests: Vec<(String, String)> = ["", "test/", "tests/", "spec/", "src/", "lib/", "__tests__/"].iter()
        .flat_map(|dir| names(dir).into_iter().filter(|name| is_test(name)).map(move |name| format!("{dir}{name}")))
        .take(100).map(|path| (path.clone(), look.read(&path))).collect();
    let mut checks = vec![];
    // Node finds these by itself.
    let node = tests.iter().any(|(path, text)| (path.contains(".test.") || path.starts_with("test")) && !path.starts_with("tests/") && text.contains("node:test"));
    let package = Package::read(look);
    if package.is_none() && node {
        checks.push(Check::new("test", "node --test"));
    }
    if let Some(package) = package {
        let is_written = |name: &str| package.script(name).is_some_and(|line| !line.contains("no test specified"));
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
    }
    let run = match () {
        () if look.any(&["Cargo.toml"]) => Some("cargo test --quiet".into()),
        () if look.any(&["go.mod"]) => Some("go test ./...".into()),
        () if look.any(&["Package.swift"]) => Some("swift test --quiet".into()),
        // Not every computer has kept the wrapper's right to be started.
        () if look.any(&["pom.xml"]) => Some(format!("{} -B -ntp test", if look.any(&["mvnw"]) { "sh mvnw" } else { "mvn" })),
        () if look.any(&["build.gradle", "build.gradle.kts"]) => Some(format!("{} test", if look.any(&["gradlew"]) { "sh gradlew" } else { "gradle" })),
        () if names("").iter().any(|name| [".sln", ".slnx", ".csproj", ".fsproj"].iter().any(|end| name.ends_with(end))) => Some("dotnet test".into()),
        () => python_tests(look, &tests).or_else(|| ruby_tests(look, &tests)).or_else(|| php_tests(look, &tests)),
    };
    let make = || look.read("Makefile").lines().find_map(|line| ["test", "check"].into_iter().find(|name| line.starts_with(&format!("{name}:")))).map(|name| format!("make {name}"));
    checks.extend(run.or_else(make).map(|run| Check::new("tests", &run)));
    checks
}

/// `test_sum.py`, `sum_test.rb`, `sum.test.js`, `sum_spec.rb`, `SumTest.php`.
fn is_test(name: &str) -> bool {
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    ["py", "rb", "php", "js", "mjs", "cjs"].contains(&end) && (stem.starts_with("test") || ["test", "Test", "spec"].iter().any(|word| stem.ends_with(word)))
}

fn guess_preview(look: &Look) -> Option<Preview> {
    let procfile = look.read("Procfile");
    let line = |name: &str| procfile.lines().find_map(|line| Some(line.trim().strip_prefix(name)?.trim_start().strip_prefix(':')?.trim().to_string())).filter(|line| !line.is_empty());
    if let Some(run) = line("web") {
        let release = line("release");
        return Some(match python(look, &[]) {
            Some(install) => in_python(&install, release, &run),
            None => Preview { run, prepare: release },
        });
    }
    if look.any(&["manage.py"]) {
        return Some(in_python(&python(look, &["django"])?, Some("python manage.py migrate".into()), "python manage.py runserver $PORT"));
    }
    if let Some(package) = Package::read(look)
        && let Some(name) = ["dev", "start"].into_iter().find(|name| package.script(name).is_some())
    {
        return Some(Preview { run: format!("{} run {name}", package.manager), prepare: package.needs_any.then_some(package.install) });
    }
    python_app(look)
}

/// A `package.json`, and what belongs to it.
struct Package {
    json: Value,
    manager: &'static str,
    install: String,
    needs_any: bool,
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

impl Package {
    fn read(look: &Look) -> Option<Package> {
        let json: Value = serde_json::from_str(&(look.file)("package.json")?).ok()?;
        let needs: Vec<_> = ["dependencies", "devDependencies"].iter().filter_map(|key| json[key].as_object()).flat_map(|all| all.keys()).collect();
        // Of several, one that is kept up to date, and if there is a choice, for a program that is here.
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
        let needs_any = !needs.is_empty() || json["workspaces"].is_array() || json["workspaces"].is_object();
        Some(Package { manager, install: format!("{manager} {install}"), needs_any, json })
    }

    fn script(&self, name: &str) -> Option<&str> {
        self.json["scripts"][name].as_str()
    }
}

// --- Python ---

/// Where a Python project says what it needs.
const NEEDS: [&str; 9] = ["pyproject.toml", "requirements.txt", "requirements-dev.txt", "dev-requirements.txt", "setup.py", "setup.cfg", "tox.ini", "Pipfile", "pytest.ini"];

/// Its packages are in the home of the slot. The environment is a new one every time, because a slot
/// may be the copy of another one, and an environment knows where it was made. The packages come
/// from the cache.
const PATH: &str = "PATH=~/venv/bin:$PATH";

fn python_tests(look: &Look, tests: &[(String, String)]) -> Option<String> {
    let tests: Vec<_> = tests.iter().filter(|(path, text)| path.ends_with(".py") && text.contains("def test")).collect();
    let (more, run): (&[&str], _) = match () {
        () if look.any(&["pytest.ini", "conftest.py", "tests/conftest.py"]) || look.says(&NEEDS, "pytest") => (&["pytest"], "python -m pytest -q"),
        () if look.any(&["manage.py"]) => (&["django"], "python manage.py test"),
        // Python's own runner finds neither functions without a class nor these names.
        () if tests.iter().any(|(path, text)| path.ends_with("_test.py") || text.contains("import pytest") || text.lines().any(|line| line.starts_with("def test") || line.starts_with("async def test"))) => (&["pytest"], "python -m pytest -q"),
        () if look.any(&["tests/__init__.py", "test/__init__.py"]) || tests.iter().any(|(path, _)| !path.contains('/')) => (&[], "python -m unittest -q"),
        // It doesn't look into a directory that is no package, unless it is told to.
        () if tests.iter().any(|(path, _)| path.starts_with("tests/")) => (&[], "python -m unittest discover -q -s tests"),
        () if tests.iter().any(|(path, _)| path.starts_with("test/")) => (&[], "python -m unittest discover -q -s test"),
        () => return None,
    };
    Some(python(look, more).map_or_else(|| run.replacen("python", "python3", 1), |install| format!("{install} && {PATH} {run}")))
}

/// Installs what the project needs, and what we need to run it. `None` if that is nothing.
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
    // Without a word about the version, packages of a few years ago may only fit an older one.
    let is_said = project.contains("requires-python") || look.any(&[".python-version"]);
    Some(if is_said { install("") } else { format!("for v in 3.12 3.10; do {} && break; done", install(" -p $v")) })
}

// --- Ruby and PHP ---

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

fn in_python(install: &str, release: Option<String>, run: &str) -> Preview {
    let release = release.map(|line| format!(" && export {PATH} && {line}")).unwrap_or_default();
    Preview { run: format!("export {PATH}; {run}"), prepare: Some(format!("{install}{release}")) }
}

/// A page made by one file, with one of the libraries that most are made with.
fn python_app(look: &Look) -> Option<Preview> {
    ["app", "main", "streamlit_app", "server", "wsgi"].into_iter().find_map(|name| {
        let text = look.read(&format!("{name}.py"));
        let (needs, run) = match () {
            () if text.contains("import streamlit") => ("streamlit", format!("streamlit run {name}.py --server.port $PORT --server.headless true")),
            () if text.contains("FastAPI(") => ("uvicorn", format!("uvicorn {name}:app --port $PORT")),
            () if text.contains("Flask(") || text.contains("import create_app") => ("flask", format!("flask --app {name} run --port $PORT")),
            () => return None,
        };
        Some(in_python(&python(look, &[needs])?, None, &run))
    })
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
        let names = |dir: &str| files.iter().filter_map(|(path, _)| path.strip_prefix(dir)).filter(|name| !name.contains('/')).map(String::from).collect();
        guess_checks(&Look { file: &read(files), on_path: &|name| here.contains(&name) }, &names).into_iter().map(|check| check.run).collect()
    }

    fn started(here: &[&str], files: Files) -> Option<(String, String)> {
        guess_preview(&Look { file: &read(files), on_path: &|name| here.contains(&name) }).map(|preview| (preview.run, preview.prepare.unwrap_or_default()))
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

    #[test]
    fn a_product_starts_the_way_its_project_says() {
        let run = |run: &str, prepare: &str| Some((run.to_string(), prepare.to_string()));
        assert_eq!(started(NODE, &[("package.json", VITE), ("bun.lockb", "")]), run("bun run dev", "bun install"));
        assert_eq!(started(NODE, &[("package.json", VITE), ("Procfile", "worker: ./work\nweb: ./serve $PORT\n")]), run("./serve $PORT", ""));
        assert_eq!(started(NODE, &[("package.json", r#"{ "scripts": { "start": "node server.js", "dev": 1 } }"#)]), run("npm run start", ""));
        assert_eq!(started(NODE, &[("package.json", "[]"), ("Procfile", "web:")]), None);
    }

    #[test]
    fn a_product_in_python_has_its_packages() {
        fn run(files: Files) -> (String, String) {
            started(&["uv"], files).unwrap()
        }
        let install = "for v in 3.12 3.10; do uv venv -q --clear -p $v ~/venv && uv pip install -q -p ~/venv -r requirements.txt && break; done";
        let needs = ("requirements.txt", "flask");
        assert_eq!(run(&[needs, ("Procfile", "web: gunicorn app:app\nrelease: ./migrate")]), ("export PATH=~/venv/bin:$PATH; gunicorn app:app".into(), format!("{install} && export PATH=~/venv/bin:$PATH && ./migrate")));
        assert!(run(&[needs, ("manage.py", "")]).0.ends_with("; python manage.py runserver $PORT"));
        for (text, start) in [("app = Flask(__name__)", "flask --app app run"), ("app = FastAPI()", "uvicorn app:app"), ("import streamlit as st", "streamlit run app.py")] {
            assert!(run(&[needs, ("app.py", text)]).0.contains(start), "{start}");
        }
        assert_eq!(started(&["uv"], &[needs, ("app.py", "print(1)")]), None);
    }
}
