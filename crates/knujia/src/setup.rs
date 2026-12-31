//! From nothing to agents that work together: a project, and the programs that know about it.

use knujia_checks::guess;
use knujia_client::local;
use knujia_client::{Client, Person, Who};
use crate::guide::SECTION;
use crate::programs::{self, Edit, Launch, PROGRAMS, Program};
use knujia_core::reply::{Reply, some};
use knujia_core::{Result, err, fail, reply};
use serde_json::json;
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
    let checks = guess::checks(&|file| Some(String::from_utf8_lossy(&std::fs::read(dir.join(file)).ok()?).into_owned()));
    if !checks.is_empty() {
        client.call("policy", json!({ "set": { "checks": checks } }))?;
    }
    let here = PROGRAMS.iter().filter(|p| p.is_here()).map(|p| p.title).collect::<Vec<_>>();
    let mut reply = reply! { "project": name, "history": history, "checks": some(checks.iter().map(|check| &check.run), 9) };
    if here.is_empty() {
        reply.put("next", ["No agent program was found here. Any program that reads AGENTS.md or speaks MCP can work with knujia mcp."]);
    } else if yes {
        reply = reply.and(introduce(&client)?);
    } else {
        reply.put("next", [format!("knujia connect tells {} about Knujia. It writes only into this project, and knujia disconnect takes it back. Ask the person first.", some(&here, 9))]);
    }
    Ok(reply)
}

/// Tells every program that is here, in a way that all agents of the project get.
pub fn introduce(client: &Client) -> Result<Reply> {
    let reply = connect(&[])?;
    land(client, "Tell the agent programs about Knujia", "So that every agent finds it.")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_gives_its_name() {
        for (dir, name) in [("/x/My app", "my-app"), ("/x/.config", "config"), ("/", "project"), ("/x/über", "ber")] {
            assert_eq!(project_name(Path::new(dir)), name);
        }
    }
}
