//! What a project seems to need, from the files at its top. `file` reads one of them, if it is there.

use crate::Preview;
use knujia_core::policy::Check;
use serde_json::Value;

/// What has to pass before work lands. For the first day of a project: after that people decide.
pub fn checks(file: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    guess_checks(&Look { file, on_path: &on_path })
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

fn guess_checks(look: &Look) -> Vec<Check> {
    let mut checks = vec![];
    if let Some(package) = Package::read(look) {
        let mut names: Vec<_> = ["typecheck", "lint", "test"].into_iter().filter(|name| package.script(name).is_some_and(|line| !line.contains("no test specified"))).collect();
        // What nobody has written tests for should at least still build. Next.js writes types that a
        // typecheck needs, and checks all of them, only when it builds.
        let build = package.script("build").unwrap_or_default();
        names.retain(|name| *name != "typecheck" || !build.contains("next build"));
        if !build.is_empty() && names.iter().all(|name| *name == "lint") {
            names.push("build");
        }
        for name in names {
            let install = package.install.as_ref().filter(|_| checks.is_empty()).map(|line| format!("{line} && ")).unwrap_or_default();
            checks.push(Check::new(name, &format!("{install}{} run {name}", package.manager)));
        }
    }
    let mut tests = |run: &str| checks.push(Check::new("tests", run));
    if look.any(&["Cargo.toml"]) {
        tests("cargo test --quiet");
    } else if look.any(&["go.mod"]) {
        tests("go test ./...");
    } else if look.any(&["Package.swift"]) {
        tests("swift test --quiet");
    } else if let Some(run) = python_tests(look) {
        tests(&run);
    } else if let Some(line) = look.read("Makefile").lines().find(|line| line.starts_with("test:") || line.starts_with("check:")) {
        tests(&format!("make {}", line.split(':').next().unwrap_or("test")));
    }
    checks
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
        return Some(Preview { run: format!("{} run {name}", package.manager), prepare: package.install });
    }
    python_app(look)
}

/// A `package.json`, and what belongs to it.
struct Package {
    json: Value,
    manager: &'static str,
    /// `None` if there is nothing to install.
    install: Option<String>,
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
        let installs = !needs.is_empty() || json["workspaces"].is_array() || json["workspaces"].is_object();
        let install = installs.then(|| format!("{manager} {install}"));
        Some(Package { json, manager, install })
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

fn python_tests(look: &Look) -> Option<String> {
    let (more, run): (&[&str], _) = match () {
        () if look.any(&["pytest.ini", "conftest.py", "tests/conftest.py"]) || look.says(&NEEDS, "pytest") => (&["pytest"], "python -m pytest -q"),
        () if look.any(&["manage.py"]) => (&["django"], "python manage.py test"),
        () if look.any(&["tests.py", "test.py", "tests/__init__.py"]) => (&[], "python -m unittest -q"),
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
        guess_checks(&Look { file: &read(files), on_path: &|name| here.contains(&name) }).into_iter().map(|check| check.run).collect()
    }

    fn started(here: &[&str], files: Files) -> Option<(String, String)> {
        guess_preview(&Look { file: &read(files), on_path: &|name| here.contains(&name) }).map(|preview| (preview.run, preview.prepare.unwrap_or_default()))
    }

    const VITE: &str = r#"{ "scripts": { "test": "vitest", "lint": "eslint", "dev": "vite --host" }, "devDependencies": { "vite": "1" } }"#;

    const NODE: &[&str] = &["npm", "pnpm", "yarn", "bun"];

    #[test]
    fn a_project_is_checked_with_what_it_has() {
        assert_eq!(checked(NODE, &[("package.json", VITE), ("pnpm-lock.yaml", "")]), ["pnpm install --frozen-lockfile && pnpm run lint", "pnpm run test"]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "test": "echo \"Error: no test specified\"" } }"#)]), [""; 0]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "build": "tsc -b", "lint": "eslint" } }"#)]), ["npm run lint", "npm run build"]);
        assert_eq!(checked(NODE, &[("package.json", r#"{ "scripts": { "build": "next build", "typecheck": "tsc --noEmit" } }"#)]), ["npm run build"]);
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
        assert_eq!(run(&[], &[("requirements.txt", "flask"), ("tests.py", "")]), format!("python3 -m venv --clear ~/venv && ~/venv/bin/pip install -q -r requirements.txt {path} unittest -q"));
        assert!(run(&["uv"], &[("requirements.txt", "flask"), ("pytest.ini", ""), (".python-version", "3.14")]).starts_with(&format!("{new}uv pip install ")));
        assert_eq!(run(&[], &[("tests/__init__.py", "")]), "python3 -m unittest -q");
        assert_eq!(run(&[], &[("requirements.txt", "flask")]), "");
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
