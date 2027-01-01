//! From nothing to agents that work together: a project, and the programs that know about it.

use knujia_client::local::{self, Config};
use knujia_client::{Answer, Client, Person, Who, new_id};
use crate::bring::bring_over;
use crate::guide::SECTION;
use crate::programs::{self, Edit, Launch, PROGRAMS, Program};
use knujia_core::reply::{Reply, some};
use knujia_git::{Arrived, Link};
use knujia_hub::counts::SECTION as SECTION_MARKS;
use knujia_core::{Result, err, fail, reply};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Has the name of the project while this folder becomes one. If that was interrupted, the next one goes on.
fn unfinished(dir: &Path) -> Result<PathBuf> {
    local::note("unfinished", dir)
}

/// How much of a history goes to the hub at once.
const PIECE: usize = 16 << 20;

pub fn is_unfinished(dir: &Path) -> bool {
    unfinished(dir).is_ok_and(|file| file.exists())
}

/// `knujia init [name] [--hub address] [--yes]`: makes a project of this directory, with the
/// history it has in Git. With a link instead of the name, of what is there: see [`bring_over`].
pub fn init(words: &[String]) -> Result<Reply> {
    let mut name = None;
    let mut hub = None;
    let mut yes = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--yes" | "-y" => yes = true,
            "--hub" => hub = Some(words.next().ok_or_else(|| err!("bad_input", "--hub needs an address."))?.trim_end_matches('/').to_string()),
            word if !word.starts_with('-') && name.is_none() => name = Some(word.to_string()),
            word => fail!("bad_input", "init doesn't know \"{word}\". It takes a name or a link, --hub <address> and --yes."),
        }
    }
    if let Some(name) = &name {
        if let Some(link) = Link::read(name) {
            return bring_over(&link, hub, yes);
        }
        if name.contains("://") || name.to_lowercase().starts_with("github.com") {
            return Err(err!("bad_link", "{name} isn't the link of a project.").next("It looks like this: knujia init github.com/<owner>/<project>"));
        }
    }
    let made = make(&std::env::current_dir()?, name, hub, yes)?;
    let mut reply = made.reply;
    if let Some(remote) = made.remote {
        let how = if made.is_local { "they type knujia in this folder: it asks them" } else { "they push it from this folder with Git, as before" };
        let mut next = next_of(&reply);
        next.push(format!("From now on nothing new gets to {} by itself. If the person wants that, {how}.", knujia_git::place(&remote)));
        reply.put("next", next);
    }
    Ok(reply)
}

/// What came of [`make`].
pub(crate) struct Made {
    pub reply: Reply,
    /// How much of what Git has is the same on trunk.
    pub arrived: Option<Arrived>,
    remote: Option<String>,
    /// Its hub is on this computer.
    pub is_local: bool,
}

pub(crate) fn next_of(reply: &Reply) -> Vec<String> {
    reply.get("next").and_then(|next| next.as_array()).into_iter().flatten().filter_map(|line| line.as_str().map(String::from)).collect()
}

/// Makes a project of a folder, or goes on where that was interrupted.
pub(crate) fn make(dir: &Path, name: Option<String>, hub: Option<String>, yes: bool) -> Result<Made> {
    let unfinished = unfinished(dir)?;
    let begun = std::fs::read_to_string(&unfinished).ok();
    let found = local::find(dir)?;
    if let Some((there, _)) = found.as_ref().filter(|_| begun.is_none()) {
        return Err(err!("already_set_up", "This already is a Knujia project, in {}.", there.display()).next("knujia connect tells the agent programs about it."));
    }
    let hub = hub.or_else(|| found.map(|(_, config)| config.hub));
    // Behind the name stands what has arrived, as soon as it has.
    let (begun, arrived) = begun.map_or((None, None), |text| {
        let (name, rest) = text.split_once('\n').unwrap_or((&text, ""));
        (Some(name.to_string()), serde_json::from_str(rest).ok())
    });
    let mut arrived: Option<Arrived> = arrived;
    // Whatever can't be read is said before anything has happened.
    let repository = knujia_git::repository(dir);
    if let Some(file) = repository.as_ref().and_then(|_| knujia_git::left_out(dir)) {
        return Err(err!("not_all_here", "Git was told to leave out files in this folder, such as {file}, and to Knujia they would be deleted.").next("git sparse-checkout disable brings them here. Then do the same again."));
    }
    Edit::new(dir, "AGENTS.md")?;
    let person = Person::at(&hub.map_or_else(|| the_only_hub(name.as_deref(), yes), Ok)?)?;
    let projects = person.projects()?;
    let name = match begun.or(name) {
        Some(name) if is_unfinished(dir) => name,
        Some(name) if projects.contains(&name) => return Ok(Made { reply: bring(&person, &name, dir)?, arrived: None, remote: None, is_local: false }),
        Some(name) => name,
        None => {
            let name = project_name(dir);
            // Two folders with the same name are two projects.
            let more = (2..).map(|n| format!("{name}-{n}"));
            std::iter::once(name.clone()).chain(more).find(|name| !projects.contains(name)).unwrap_or(name)
        }
    };
    local::private_dir(unfinished.parent().unwrap_or(dir))?;
    std::fs::write(&unfinished, &name)?;
    if !projects.contains(&name) {
        person.create_project(&name)?;
    }
    person.settle_in(&name, dir)?;
    let client = Client::find(dir, Who::default())?;
    let (mut history, mut not_saved) = (None, BTreeSet::new());
    // Either of the two answers may be the only one that says it.
    let mut hear = |reply: &Reply| not_saved.extend(reply.get("not_saved").and_then(|list| list.as_array()).into_iter().flatten().filter_map(|line| line.as_str().map(String::from)));
    let other_ends = if repository.is_some() { knujia_git::with_other_ends(dir) } else { vec![] };
    if repository.is_some() {
        history = Some(match bring_history(&client, dir, &other_ends) {
            // The files come in without it too. But if it's no fault of Git's, the next try may bring it.
            Err(error) if error.code.contains("git") => format!("Git's history isn't here: {}", error.message),
            // Nobody has waited for the end of the last try, but the hub got there.
            Err(error) if !error.is("not_empty") => return Err(error),
            answer => {
                if let Ok(answer) = answer {
                    hear(&answer.reply);
                    arrived = answer.reply.get("same").map(|same| Arrived {
                        same: same.as_u64().unwrap_or(0) as usize,
                        others: answer.reply.get("others").and_then(|list| list.as_array()).into_iter().flatten().filter_map(|path| path.as_str().map(String::from)).collect(),
                    });
                    // Nobody says it a second time.
                    std::fs::write(&unfinished, format!("{name}\n{}", serde_json::to_string(&arrived)?))?;
                }
                "from Git, which stays as it is".into()
            }
        });
    }
    let here = PROGRAMS.iter().filter(|p| p.is_here()).map(|p| p.title).collect::<Vec<_>>();
    let told = if yes && !here.is_empty() { Some(connect_in(dir)?) } else { None };
    // What isn't in Git yet, or everything if there is no Git. In one step, as the hub finds out by
    // itself how the project is tested from then on, and the next one would have to wait for that.
    hear(&land(&client, &format!("{name} as it was when it came to Knujia"), "Work that wasn't committed yet, and what tells the agent programs about Knujia.")?);
    std::fs::remove_file(unfinished)?;
    let rules = client.call("policy", json!({}))?;
    let checks = rules.reply.get("policy").and_then(|policy| policy["checks"].as_array()).into_iter().flatten().filter_map(|check| check["run"].as_str());
    let line_endings = (!other_ends.is_empty()).then(|| format!("as Git keeps them for everybody, now in this folder too: {}", some(&other_ends, 3)));
    let mut reply = reply! { "project": name, "history": history, "line_endings": line_endings, "checks": some(checks, 9), "not_saved": not_saved.into_iter().collect::<Vec<_>>() };
    let mut next = vec![];
    if here.is_empty() {
        next.push("No agent program was found here. Any program that reads AGENTS.md or speaks MCP can work with knujia mcp.".to_string());
    } else if let Some(told) = told {
        next.extend(next_of(&told));
        reply = reply.and(told);
    } else {
        next.push(format!("knujia connect tells {} about Knujia. It writes only into this project, and knujia disconnect takes it back. Ask the person first.", some(&here, 9)));
    }
    reply.put("next", next);
    Ok(Made { reply, arrived, remote: repository.and_then(|repository| repository.remote), is_local: local::is_local(person.hub()) })
}

/// The one on this computer, if the person has no account on another. Nobody takes a folder to a place where others
/// are, or leaves it where they can't see it, without having said so.
pub(crate) fn the_only_hub(name: Option<&str>, yes: bool) -> Result<String> {
    let (own, elsewhere) = (local::own_hub()?, local::hubs_elsewhere()?);
    if elsewhere.is_empty() {
        return Ok(own);
    }
    let line = |hub: &str| format!("knujia init {}{}--hub {hub}", name.map(|name| format!("{} ", local::quoted(name))).unwrap_or_default(), if yes { "--yes " } else { "" });
    let error = err!("which_hub", "Where does this project belong? The person has an account elsewhere, too.");
    let error = elsewhere.iter().fold(error, |error, hub| error.next(format!("There, where they can invite others: {}", line(hub))));
    Err(error.next(format!("Only on this computer: {}", line(&own))))
}

fn bring_history(client: &Client, dir: &Path, other_ends: &[String]) -> Result<Answer> {
    // Nobody else knows it, so whoever tells it to the hub has this folder.
    let (slip, there) = (new_id(), dir.join(".knujia/slip"));
    std::fs::write(&there, &slip)?;
    let done = client.import(json!({ "other_ends": other_ends, "addresses": knujia_git::addresses(dir) }), &slip, |send| {
        let mut packed = knujia_git::pack(dir)?;
        let head = packed.head.clone();
        packed.each(PIECE, |at, piece| send(&head, at, piece))?;
        Ok(json!({ "head": packed.head, "shallow": packed.shallow }))
    });
    std::fs::remove_file(there)?;
    done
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

/// Whether [`have`] can make a folder. Whoever comes in without being able to has used up what let them in.
pub fn has_room() -> Result<()> {
    let at = outside(&std::env::current_dir()?);
    local::may_write(&at).map_err(|e| err!("no_place", "No folder can be made in {}: {e}.", at.display()).next("Do the same in another folder, such as the person's home. Nothing is used up yet."))
}

/// Where a new folder goes: here, or next to the project that this is in.
pub(crate) fn outside(here: &Path) -> PathBuf {
    here.ancestors().filter(|dir| Config::read(dir).is_ok_and(|config| config.is_some())).last().and_then(Path::parent).unwrap_or(here).into()
}

/// A folder with a project in it, for somebody who has just come in: a new one where they are, or next to the
/// project that they are in.
pub fn have(person: &Person, project: &str) -> Result<Reply> {
    // Only a plain name becomes a folder, whatever the hub says.
    let name = project.rsplit('/').next().unwrap_or(project);
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        fail!("bad_name", "The hub says that the project is called {name:?}, and that can't be a folder.");
    }
    let here = std::env::current_dir()?;
    let mut above = here.ancestors().map(|dir| Ok(Config::read(dir)?.map(|config| (dir, config)))).collect::<Result<Vec<_>>>()?.into_iter().flatten();
    let last = above.next_back();
    let is_it = |config: &Config| config.hub == person.hub() && config.project == project;
    let at = last.as_ref().map_or(&*here, |(dir, _)| dir.parent().unwrap_or(dir));
    let mut names = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name}-{n}")))
        // Other programs run what is in these.
        .filter(|name| !["bin", "node_modules"].iter().any(|taken| name.eq_ignore_ascii_case(taken)))
        .map(|name| at.join(name));
    let is_free = |dir: &Path| std::fs::read_dir(dir).map_or_else(|e| e.kind() == ErrorKind::NotFound, |mut files| files.next().is_none());
    let dir = match last {
        Some((dir, config)) if is_it(&config) => dir.into(),
        _ => names.find(|dir| is_free(dir) || Config::read(dir).ok().flatten().is_some_and(|config| is_it(&config))).unwrap_or_default(),
    };
    if Config::read(&dir)?.is_none() {
        std::fs::create_dir_all(&dir)?;
        person.settle_in(project, &dir)?;
    }
    Client::find(&dir, Who::default())?.call("keep", json!({}))?;
    let told = alone(&dir, "Tell the agent programs about Knujia", "Somebody has come in with programs that nobody here had.", connect_in)?;
    let next = told.get("connected").is_none().then(|| "No agent program was found here. Any program that reads AGENTS.md or speaks MCP can work with knujia mcp.".to_string());
    let mut reply = reply! { "project": project, "folder": dir.display().to_string() }.and(told);
    reply.put("next", next.into_iter().chain([format!("Everybody works in this folder from now on: cd {}. There, knujia guide says to an agent how.", local::quoted(&dir.to_string_lossy()))]).collect::<Vec<_>>());
    Ok(reply)
}

fn land(client: &Client, summary: &str, why: &str) -> Result<Reply> {
    match client.call("land", json!({ "summary": summary, "why": why })) {
        Err(error) if error.is("nothing_to_land") => Ok(Reply::default()),
        answer => Ok(answer?.reply),
    }
}

fn project_name(dir: &Path) -> String {
    let name = knujia_hub::people::project_name(&dir.file_name().unwrap_or_default().to_string_lossy());
    if name.is_empty() { "project".into() } else { name }
}

/// `knujia connect`: tells the agent programs on this computer about Knujia, for this project only.
/// Calling it is the person's yes.
pub fn connect(words: &[String]) -> Result<Reply> {
    if let Some(word) = words.first() {
        fail!("bad_input", "connect doesn't know \"{word}\". It tells all agent programs that are here.");
    }
    alone(&std::env::current_dir()?, "Tell the agent programs about Knujia", "So that every agent finds it.", connect_in)
}

fn connect_in(project: &Path) -> Result<Reply> {
    install()?;
    let here = PROGRAMS.iter().filter(|p| p.is_here()).collect::<Vec<_>>();
    let mut reply = reply! { "connected": some(here.iter().map(|p| p.title), 9) }.and(tell(project, &here, Some(&Launch::here()))?);
    reply.put("next", here.iter().filter_map(|p| p.ask).collect::<Vec<_>>());
    Ok(reply)
}

pub fn disconnect() -> Result<Reply> {
    alone(&std::env::current_dir()?, "Take Knujia out of the settings of the agent programs", "Somebody typed knujia disconnect.", |project| tell(project, &PROGRAMS.iter().collect::<Vec<_>>(), None))
}

/// Lands what `write` changes in the person's folder, and nothing else: every agent works in a
/// directory of its own and has only what is on trunk.
fn alone(dir: &Path, summary: &str, why: &str, write: impl FnOnce(&Path) -> Result<Reply>) -> Result<Reply> {
    let anybody = Client::find(dir, Who::default())?;
    let person = Client::find(anybody.project_dir(), Who::default())?;
    let has_edits = person.call("show", json!({ "what": "me" }))?.reply.get("edits").is_some();
    let mut reply = write(person.project_dir())?;
    if reply.get("changed").is_none() {
        return Ok(reply);
    }
    if has_edits {
        reply.put("not_landed", "This stays in the project's folder for now, because there are other edits in it that haven't landed: a person lands all of it by typing there knujia land \"<what is new>\" \"<why>\".");
        return Ok(reply);
    }
    let landed = land(&person, summary, why)?;
    ["landed", "handed_in", "not_landed"].iter().for_each(|key| reply.put(key, landed.get(key)));
    Ok(reply)
}

/// Tells the programs about us, or takes that back. Also a few lines in AGENTS.md, which every
/// program reads. Says which files changed, and why others were left alone.
fn tell(project: &Path, programs: &[&Program], launch: Option<&Launch>) -> Result<Reply> {
    let mut agents = Edit::new(project, "AGENTS.md")?;
    let [begin, end] = SECTION_MARKS.map(|mark| format!("{mark}\n"));
    agents.after = programs::with_section(&agents.before, &begin, &end, launch.map(|_| format!("{SECTION}\n")).as_deref());
    let (mut edits, mut left_alone) = (vec![agents], vec![]);
    for program in programs {
        match programs::configure(program, project, launch) {
            Ok(more) => edits.extend(more),
            Err(error) => left_alone.push(error.message.clone()),
        }
    }
    let changed = edits.into_iter().filter_map(|edit| edit.write().transpose()).collect::<Result<Vec<_>>>()?;
    Ok(reply! { "changed": some(changed, 99), "left_alone": left_alone })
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
