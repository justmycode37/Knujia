//! What a project seems to need, from the files at its top. `file` reads one of them, if it is there.

use crate::Preview;
use knujia_core::policy::Check;
use serde_json::Value;

/// What has to pass before work lands. For the first day of a project: after that people decide.
pub fn checks(file: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    let mut checks = vec![];
    if let Some(package) = Package::read(file) {
        for name in ["typecheck", "lint", "test"].into_iter().filter(|name| package.script(name).is_some_and(|line| !line.contains("no test specified"))) {
            let install = package.install.filter(|_| checks.is_empty()).map(|line| format!("{line} && ")).unwrap_or_default();
            checks.push(Check::new(name, &format!("{install}{} run {name}", package.manager)));
        }
    }
    let mut tests = |run: &str| checks.push(Check::new("tests", run));
    let has = |name| file(name).is_some();
    if has("Cargo.toml") {
        tests("cargo test --quiet");
    } else if has("go.mod") {
        tests("go test ./...");
    } else if has("Package.swift") {
        tests("swift test --quiet");
    } else if ["pytest.ini", "conftest.py", "tests/conftest.py"].into_iter().any(has) {
        tests(if has("uv.lock") { "uv run pytest -q" } else { "python3 -m pytest -q" });
    } else if let Some(line) = file("Makefile").unwrap_or_default().lines().find(|line| line.starts_with("test:") || line.starts_with("check:")) {
        tests(&format!("make {}", line.split(':').next().unwrap_or("test")));
    }
    checks
}

/// How the product is started. What the project says itself, in a Procfile, comes first.
pub fn preview(file: &dyn Fn(&str) -> Option<String>) -> Option<Preview> {
    let procfile = file("Procfile").unwrap_or_default();
    let line = |name: &str| procfile.lines().find_map(|line| Some(line.trim().strip_prefix(name)?.trim_start().strip_prefix(':')?.trim().to_string())).filter(|line| !line.is_empty());
    if let Some(run) = line("web") {
        return Some(Preview { run, prepare: line("release") });
    }
    let package = Package::read(file)?;
    let name = ["dev", "start"].into_iter().find(|name| package.script(name).is_some())?;
    let uses = |program| package.script(name).is_some_and(|line| line.split_whitespace().any(|word| word == program));
    // These don't look at PORT.
    let port = match () {
        () if uses("vite") => " --port $PORT --strictPort",
        () if ["astro", "ng", "webpack"].into_iter().any(uses) => " --port $PORT",
        () => "",
    };
    // Only npm keeps for itself what comes after the name of a script.
    let port = if port.is_empty() || package.manager != "npm" { port.into() } else { format!(" --{port}") };
    Some(Preview { run: format!("{} run {name}{port}", package.manager), prepare: package.install.map(Into::into) })
}

/// A `package.json`, and what belongs to it.
struct Package {
    json: Value,
    manager: &'static str,
    /// `None` if there is nothing to install.
    install: Option<&'static str>,
}

impl Package {
    fn read(file: &dyn Fn(&str) -> Option<String>) -> Option<Package> {
        let json: Value = serde_json::from_str(&file("package.json")?).ok()?;
        let (manager, install) = match () {
            () if file("pnpm-lock.yaml").is_some() => ("pnpm", "pnpm install --frozen-lockfile --silent"),
            () if file("yarn.lock").is_some() => ("yarn", "yarn install --silent"),
            () if file("bun.lock").is_some() || file("bun.lockb").is_some() => ("bun", "bun install --silent"),
            () => ("npm", "npm install --no-audit --no-fund --silent --prefer-offline"),
        };
        let needs = ["dependencies", "devDependencies"].iter().any(|key| json[key].as_object().is_some_and(|needs| !needs.is_empty()));
        Some(Package { json, manager, install: needs.then_some(install) })
    }

    fn script(&self, name: &str) -> Option<&str> {
        self.json["scripts"][name].as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn read(files: Files) -> impl Fn(&str) -> Option<String> {
        |name| files.iter().find(|(file, _)| *file == name).map(|(_, text)| text.to_string())
    }

    fn checked(files: Files) -> Vec<String> {
        checks(&read(files)).into_iter().map(|check| check.run).collect()
    }

    fn started(files: Files) -> Option<(String, bool)> {
        preview(&read(files)).map(|preview| (preview.run, preview.prepare.is_some()))
    }

    const VITE: &str = r#"{ "scripts": { "test": "vitest", "lint": "eslint", "dev": "vite --host" }, "devDependencies": { "vite": "1" } }"#;

    #[test]
    fn a_project_is_checked_with_what_it_has() {
        assert_eq!(checked(&[("package.json", VITE), ("pnpm-lock.yaml", "")]), ["pnpm install --frozen-lockfile --silent && pnpm run lint", "pnpm run test"]);
        assert_eq!(checked(&[("package.json", r#"{ "scripts": { "test": "echo \"Error: no test specified\"" } }"#)]), [""; 0]);
        assert_eq!(checked(&[("package.json", "nope"), ("Cargo.toml", ""), ("Makefile", "test:")]), ["cargo test --quiet"]);
        assert_eq!(checked(&[("Makefile", "all:\n\ntest: all\n")]), ["make test"]);
        assert_eq!(checked(&[("uv.lock", ""), ("tests/conftest.py", "")]), ["uv run pytest -q"]);
    }

    #[test]
    fn a_product_starts_the_way_its_project_says() {
        let run = |run: &str, prepare| Some((run.to_string(), prepare));
        assert_eq!(started(&[("package.json", VITE), ("bun.lockb", "")]), run("bun run dev --port $PORT --strictPort", true));
        assert_eq!(started(&[("package.json", VITE), ("Procfile", "worker: ./work\nweb: ./serve $PORT\n")]), run("./serve $PORT", false));
        assert_eq!(started(&[("package.json", r#"{ "scripts": { "start": "astro dev" } }"#)]), run("npm run start -- --port $PORT", false));
        assert_eq!(started(&[("package.json", r#"{ "scripts": { "start": "node server.js", "dev": 1 } }"#)]), run("npm run start", false));
        assert_eq!(started(&[("package.json", "[]"), ("Procfile", "web:")]), None);
    }
}
