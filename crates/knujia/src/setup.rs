//! From nothing to agents that work together: a project, and the programs that know about it.

use knujia_client::local;
use knujia_client::{Client, Person, Who};
use crate::guide::SECTION;
use crate::programs::{self, Edit, Launch, PROGRAMS, Program};
use knujia_core::reply::{Reply, some};
use knujia_core::{Result, err, fail, reply};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const BEGIN: &str = "<!-- knujia: written by \"knujia connect\", removed by \"knujia disconnect\" -->\n";
const END: &str = "<!-- end of knujia -->\n";

/// `knujia init [name] [--hub address] [--yes]`: makes a project of this directory, with the
/// history it has in Git.
pub fn init(words: &[String]) -> Result<Reply> {
    let dir = std::env::current_dir()?;
    if let Some((there, _)) = local::find(&dir)? {
        return Err(err!("already_set_up", "This already is a Knujia project, in {}.", there.display()).next("knujia connect tells the agent programs about it."));
    }
    let mut name = None;
    let mut hub = None;
    let mut yes = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--yes" | "-y" => yes = true,
            "--hub" => hub = Some(words.next().ok_or_else(|| err!("bad_input", "--hub needs an address."))?.trim_end_matches('/').to_string()),
            word if !word.starts_with('-') && name.is_none() => name = Some(word.to_string()),
            word => fail!("bad_input", "init doesn't know \"{word}\". It takes a name, --hub <address> and --yes."),
        }
    }
    // Whatever can't be read is said before anything has happened.
    let repository = knujia_git::repository(&dir);
    let hidden = repository.is_some().then(|| hidden_from_git(&dir)).transpose()?.flatten();
    Edit::new(&dir, "AGENTS.md")?;
    let person = Person::at(&hub.map_or_else(local::own_hub, Ok)?)?;
    let projects = person.projects()?;
    let name = match name {
        Some(name) if projects.contains(&name) => return bring(&person, &name, &dir),
        Some(name) => name,
        None => {
            let name = project_name(&dir);
            // Two folders with the same name are two projects.
            let more = (2..).map(|n| format!("{name}-{n}"));
            std::iter::once(name.clone()).chain(more).find(|name| !projects.contains(name)).unwrap_or(name)
        }
    };
    person.create_project(&name)?;
    person.settle_in(&name, &dir)?;
    let client = Client::find(&dir, Who::default())?;
    let mut history = None;
    if repository.is_some() {
        hidden.map(Edit::write).transpose()?;
        // The files come in without it too.
        history = Some(match client.call("import", json!({ "from": dir })) {
            Ok(_) => "from Git, which stays as it is".into(),
            Err(error) => format!("Git's history isn't here: {}", error.message),
        });
    }
    // What isn't in Git yet, or everything if there is no Git.
    land(&client, &format!("{name} as it was when it came to Knujia"), "Work that wasn't committed yet.")?;
    let rules = guess(&dir);
    if rules.as_object().is_some_and(|rules| !rules.is_empty()) {
        client.call("policy", json!({ "set": rules }))?;
    }
    let here = PROGRAMS.iter().filter(|p| p.is_here()).map(|p| p.title).collect::<Vec<_>>();
    let mut reply = reply! { "project": name, "history": history, "rules": rules };
    if here.is_empty() {
        reply.put("next", ["No agent program was found here. Any program that reads AGENTS.md or speaks MCP can work with knujia mcp."]);
    } else if yes {
        reply = reply.and(connect(&[])?);
        land(&client, "Tell the agent programs about Knujia", "So that every agent finds it.")?;
    } else {
        reply.put("next", [format!("knujia connect tells {} about Knujia. It writes only into this project, and knujia disconnect takes it back. Ask the person first.", some(&here, 9))]);
    }
    Ok(reply)
}

/// A project that the hub has already, for another computer or another directory.
fn bring(person: &Person, name: &str, dir: &Path) -> Result<Reply> {
    if std::fs::read_dir(dir)?.next().is_some() {
        return Err(err!("exists", "There is a project \"{name}\" already.").next("Give this one another name: knujia init <name>.").next("Or call it in an empty directory to have that project there too."));
    }
    person.settle_in(name, dir)?;
    install()?;
    Client::find(dir, Who::default())?.call("keep", json!({}))?;
    Ok(reply! { "project": name, "next": ["Its files are here, and so are its agents as soon as you start one."] })
}

fn land(client: &Client, summary: &str, why: &str) -> Result<()> {
    match client.call("land", json!({ "summary": summary, "why": why })) {
        Err(error) if !error.is("nothing_to_land") => Err(error),
        _ => Ok(()),
    }
}

fn project_name(dir: &Path) -> String {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c.to_ascii_lowercase() } else { '-' }).take(50).collect();
    Some(name.trim_matches(['-', '.', '_'])).filter(|n| !n.is_empty()).unwrap_or("project").to_string()
}

/// Git shouldn't see our files. This list of Git's isn't part of the project.
fn hidden_from_git(dir: &Path) -> Result<Option<Edit>> {
    let git = dir.join(".git");
    if !git.is_dir() {
        return Ok(None);
    }
    let mut edit = Edit::new(&git, "info/exclude")?;
    if !edit.before.lines().any(|l| l == ".knujia/") {
        edit.after += if edit.before.is_empty() || edit.before.ends_with('\n') { ".knujia/\n" } else { "\n.knujia/\n" };
    }
    Ok(Some(edit))
}

/// `knujia connect [program …]`: tells the agent programs on this computer about Knujia, for this
/// project only. Calling it is the person's yes.
pub fn connect(words: &[String]) -> Result<Reply> {
    let project = project()?;
    let chosen = PROGRAMS.iter().filter(|p| if words.is_empty() { p.is_here() } else { words.iter().any(|w| w == p.name) }).collect::<Vec<_>>();
    if let Some(unknown) = words.iter().find(|w| PROGRAMS.iter().all(|p| p.name != **w)) {
        fail!("unknown_program", "There is no program \"{unknown}\". Programs: {}.", some(PROGRAMS.iter().map(|p| p.name), 99));
    }
    install()?;
    let launch = Launch::new();
    let (changed, left_alone) = tell(&project, &chosen, Some(&launch))?;
    let title = |p: &&Program| p.title;
    Ok(reply! {
        "connected": some(chosen.iter().map(title), 9),
        "not_found_here": some(PROGRAMS.iter().filter(|p| words.is_empty() && !p.is_here()).map(|p| p.title), 9),
        "written": changed,
        "left_alone": left_alone,
        "next": chosen.iter().filter_map(|p| p.ask).collect::<Vec<_>>(),
    })
}

pub fn disconnect() -> Result<Reply> {
    let project = project()?;
    let (changed, left_alone) = tell(&project, &PROGRAMS.iter().collect::<Vec<_>>(), None)?;
    Ok(reply! { "changed": if changed.is_empty() { json!("nothing, no program was connected") } else { json!(changed) }, "left_alone": left_alone })
}

fn project() -> Result<PathBuf> {
    Ok(Client::find(&std::env::current_dir()?, Who::default())?.project_dir().to_path_buf())
}

/// Tells the programs about us, or takes that back. Also a few lines in AGENTS.md, which every
/// program reads. Gives the files that changed, and why others were left alone.
fn tell(project: &Path, programs: &[&Program], launch: Option<&Launch>) -> Result<(Vec<String>, Vec<String>)> {
    let mut agents = Edit::new(project, "AGENTS.md")?;
    agents.after = programs::with_section(&agents.before, BEGIN, END, launch.map(|_| format!("{SECTION}\n")).as_deref());
    let (mut edits, mut left_alone) = (vec![agents], vec![]);
    for program in programs {
        match programs::configure(program, project, launch) {
            Ok(more) => edits.extend(more),
            Err(error) => left_alone.push(error.message.clone()),
        }
    }
    let changed = edits.into_iter().filter_map(|edit| edit.write().transpose()).collect::<Result<_>>()?;
    Ok((changed, left_alone))
}

/// Puts this program where the configuration expects it, on every computer in the same place. A
/// link, so that there is only one to update.
fn install() -> Result<()> {
    let place = local::home()?.join("bin/knujia");
    let me = std::env::current_exe()?.canonicalize()?;
    if place.canonicalize().is_ok_and(|there| there == me) {
        return Ok(());
    }
    std::fs::create_dir_all(place.parent().unwrap_or(&place))?;
    let new = place.with_extension("new");
    _ = std::fs::remove_file(&new);
    std::os::unix::fs::symlink(me, &new)?;
    std::fs::rename(new, place)?;
    Ok(())
}

/// How a project seems to test and run itself, as settings of its policy.
fn guess(dir: &Path) -> Value {
    let has = |file: &str| dir.join(file).exists();
    let check = |name: &str, run: String| json!({ "name": name, "run": run });
    let mut checks = vec![];
    let mut preview = None;
    let package: Value = std::fs::read(dir.join("package.json")).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    if package.is_object() {
        let (install, run) = match () {
            () if has("pnpm-lock.yaml") => ("pnpm install --frozen-lockfile --silent", "pnpm"),
            () if has("yarn.lock") => ("yarn install --silent", "yarn"),
            () if has("bun.lock") || has("bun.lockb") => ("bun install --silent", "bun"),
            () => ("npm install --no-audit --no-fund --silent --prefer-offline", "npm"),
        };
        let needs_install = ["dependencies", "devDependencies"].iter().any(|key| package[key].as_object().is_some_and(|d| !d.is_empty()));
        let script = |name: &str| package["scripts"][name].as_str().filter(|s| !s.contains("no test specified"));
        for name in ["typecheck", "lint", "test"] {
            if script(name).is_some() {
                let first = if needs_install && checks.is_empty() { format!("{install} && ") } else { String::new() };
                checks.push(check(name, format!("{first}{run} run {name}")));
            }
        }
        preview = ["dev", "start"].into_iter().find(|name| script(name).is_some()).map(|name| {
            // Vite is the one that doesn't look at PORT.
            let port = if script(name).is_some_and(|s| s.split_whitespace().any(|w| w == "vite")) { " -- --port $PORT --strictPort" } else { "" };
            let mut preview = json!({ "run": format!("{run} run {name}{port}") });
            if needs_install {
                preview["prepare"] = install.into();
            }
            preview
        });
    }
    if has("Cargo.toml") {
        checks.push(check("tests", "cargo test --quiet".into()));
    }
    if has("go.mod") {
        checks.push(check("tests", "go test ./...".into()));
    }
    if ["pytest.ini", "conftest.py", "tests/conftest.py"].into_iter().any(has) {
        checks.push(check("tests", if has("uv.lock") { "uv run pytest -q" } else { "python3 -m pytest -q" }.into()));
    }
    if has("Package.swift") {
        checks.push(check("tests", "swift test --quiet".into()));
    }
    let is_make_test = |line: &str| line.starts_with("test:") || line.starts_with("check:");
    if checks.is_empty() && let Some(line) = std::fs::read_to_string(dir.join("Makefile")).unwrap_or_default().lines().find(|l| is_make_test(l)) {
        checks.push(check("tests", format!("make {}", line.split(':').next().unwrap_or("test"))));
    }
    reply! { "checks": checks, "preview": preview }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guessed(files: &[(&str, &str)]) -> String {
        let dir = tempfile::tempdir().unwrap();
        files.iter().for_each(|(name, text)| std::fs::write(dir.path().join(name), text).unwrap());
        let guess = guess(dir.path());
        // Whatever we guess must be a valid policy.
        knujia_core::policy::Policy::default().with(guess.as_object().unwrap()).unwrap();
        guess.to_string()
    }

    #[test]
    fn a_directory_gives_its_name() {
        for (dir, name) in [("/x/My app", "my-app"), ("/x/.config", "config"), ("/", "project"), ("/x/über", "ber")] {
            assert_eq!(project_name(Path::new(dir)), name);
        }
    }

    #[test]
    fn it_guesses_checks_and_how_to_run_it() {
        let vite = guessed(&[("package.json", r#"{"scripts":{"test":"vitest","dev":"vite"},"devDependencies":{"vite":"1"}}"#), ("pnpm-lock.yaml", "")]);
        assert_eq!(vite, r#"{"checks":[{"name":"test","run":"pnpm install --frozen-lockfile --silent && pnpm run test"}],"preview":{"run":"pnpm run dev -- --port $PORT --strictPort","prepare":"pnpm install --frozen-lockfile --silent"}}"#);
        assert_eq!(guessed(&[("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\""}}"#)]), "{}");
        assert_eq!(guessed(&[("package.json", "nope"), ("Cargo.toml", "")]), r#"{"checks":[{"name":"tests","run":"cargo test --quiet"}]}"#);
        assert_eq!(guessed(&[("Makefile", "all:\n\ntest: all\n"), ("index.html", "")]), r#"{"checks":[{"name":"tests","run":"make test"}]}"#);
    }
}
