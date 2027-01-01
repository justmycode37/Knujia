//! `knujia init github.com/pat/shop`: a project comes over with one command. First it only looks, and says what will
//! happen. After the yes it does all of it, and proves that everything is here. Whoever is interrupted says the same
//! again. Nothing here needs a model, so the website and every agent can do it too.

use crate::cli::say;
use crate::github::{self, Open};
use crate::{person, programs, setup};
use knujia_client::{Client, Who, local};
use knujia_core::reply::{Reply, some};
use knujia_core::{Hash, Error, Result, err, fail, reply};
use knujia_git::{Arrived, Link, Look, Shared};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where it goes.
enum Place {
    /// A folder that isn't there yet.
    New(PathBuf),
    /// The person has it here already, with whatever only they have.
    Theirs(PathBuf),
    /// It has begun, so somebody has said yes.
    HalfDone(PathBuf),
    /// It is a project already.
    Done(PathBuf),
}

/// The website follows the steps of a move, and somebody at a terminal hears what takes time.
fn step(number: usize, says: &str) {
    if std::env::var_os(FOR_SITE).is_some() {
        say(&json!({ "step": number }).to_string());
    } else if person::is_there() && !says.is_empty() {
        say(says);
    }
}

const FOR_SITE: &str = "KNUJIA_STEPS";

/// What the website of a hub on this computer calls: a program of its own, because all of this works in the folder that
/// it is in. Says everything as a line of JSON. Without `--yes` it only looks.
pub fn for_site(words: &[String]) {
    let done = || {
        let (link, yes) = match words {
            [link] => (link, false),
            [link, yes] if yes == "--yes" => (link, true),
            _ => fail!("bad_input", "It takes one link."),
        };
        let link = Link::read(link).ok_or_else(|| err!("bad_link", "This isn't the link of a project.").next("It looks like this: github.com/<owner>/<project>"))?;
        std::env::set_current_dir(where_projects_are()?)?;
        bring_over(&link, Some(local::own_hub()?), yes)
    };
    say(&done().map_or_else(|error: Error| json!({ "error": error.to_json() }), |reply| json!({ "reply": Value::from(reply) })).to_string());
}

/// Nobody has said where, so next to the other projects of this person: where most of them are.
fn where_projects_are() -> Result<PathBuf> {
    let mut all: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for dir in local::places(&local::home()?).into_iter().filter(|dir| dir.exists()) {
        *all.entry(setup::outside(&dir)).or_default() += 1;
    }
    let most = all.into_iter().filter(|(dir, _)| local::may_write(dir).is_ok()).max_by_key(|(_, n)| *n).map(|(dir, _)| dir);
    most.or_else(std::env::home_dir).ok_or_else(|| err!("no_place", "Nobody knows where the person's folders are."))
}

/// The folder of this repository that is here already, or a free name next to where somebody is.
fn place(link: &Link) -> Result<Place> {
    let here = std::env::current_dir()?;
    let at = setup::outside(&here);
    let names = std::iter::once(link.name.clone()).chain((2..).map(|n| format!("{}-{n}", link.name))).map(|name| at.join(name));
    let is_free = |dir: &Path| dir.symlink_metadata().is_err();
    let dir = here.ancestors().map(PathBuf::from).chain(names).find(|dir| is_free(dir) || link.is_origin_of(dir)).expect("names never end");
    Ok(match dir {
        dir if is_free(&dir) => Place::New(dir),
        dir if setup::is_unfinished(&dir) => Place::HalfDone(dir),
        dir if local::find(&dir)?.is_some() => Place::Done(dir),
        dir => Place::Theirs(dir),
    })
}

pub fn bring_over(link: &Link, hub: Option<String>, yes: bool) -> Result<Reply> {
    let place = place(link)?;
    if let Place::Done(dir) = &place {
        return done_before(link, dir);
    }
    setup::has_room()?;
    let is_asked = person::is_there() && !yes && !matches!(place, Place::HalfDone(_));
    // Somebody with an account elsewhere says where it goes, before anything takes time.
    let hub = match hub {
        None if is_asked && !local::hubs_elsewhere()?.is_empty() => match person::which(&format!("Bring {} to Knujia?", link.title), local::hubs_elsewhere()?)? {
            Some(hub) => hub,
            None => return Ok(nothing()),
        },
        None if matches!(place, Place::HalfDone(_)) => String::new(),
        None => setup::the_only_hub(Some(&link.title_to_type()), yes)?,
        Some(hub) => hub,
    };
    let (dir, looked_at) = match &place {
        Place::New(dir) => (dir, Some(waiting(link, dir)?)),
        Place::Theirs(dir) | Place::HalfDone(dir) | Place::Done(dir) => (dir, None),
    };
    if let Some(waiting) = &looked_at
        && knujia_git::is_newest(waiting) != Some(true)
    {
        step(0, &format!("Looking at {} on {}. A large one takes a minute.", link.title, link.place()));
        // Git may still be at work for one that was interrupted, so each has a place of its own until all of it is here.
        let own = waiting.with_extension(std::process::id().to_string());
        link.bring(&own).inspect_err(|_| _ = std::fs::remove_dir_all(&own))?;
        if waiting.exists() {
            std::fs::remove_dir_all(waiting)?;
        }
        std::fs::rename(&own, waiting)?;
    }
    let at = looked_at.as_deref().unwrap_or(dir);
    let look = knujia_git::look(at)?;
    let goes_there = if hub.is_empty() || local::is_local(&hub) { link.shared(at, looked_at.is_some()) } else { None };
    let open = github::open(link);
    let plan = plan(link, &look, open.as_ref(), dir, goes_there.as_ref(), &hub, looked_at.is_none());
    if is_asked {
        plan.iter().for_each(|(_, line)| say(line));
        if !person::agrees("Bring it over?")? {
            looked_at.map(std::fs::remove_dir_all).transpose()?;
            return Ok(nothing());
        }
    } else if !yes && !matches!(place, Place::HalfDone(_)) {
        let mut reply = Reply::default();
        plan.iter().for_each(|(key, line)| reply.put(key, line.clone()));
        let to = if local::hubs_elsewhere()?.is_empty() { String::new() } else { format!(" --hub {hub}") };
        reply.put("next", [format!("Nothing has changed yet. Tell the person what will happen, and if they want it: knujia init {}{to} --yes", link.title_to_type())]);
        return Ok(reply);
    }
    if let Some(waiting) = &looked_at {
        std::fs::rename(waiting, dir)?;
    }
    step(1, "Its history is coming in.");
    std::env::set_current_dir(dir)?;
    let made = setup::make(dir, None, Some(hub).filter(|hub| !hub.is_empty()), true)?;
    step(2, "");
    // Before anything new goes there.
    let proof = made.arrived.map(|arrived| proof(link, &look, &arrived, knujia_git::is_newest(dir)));
    let client = Client::find(dir, Who::default())?;
    if let Some(there) = &goes_there {
        person::mirror(&client, there)?;
    }
    let checks = made.reply.get("checks").and_then(|checks| checks.as_str()).filter(|checks| !checks.is_empty());
    let tests = tests(link, checks.is_some(), workflows(dir), goes_there.is_some());
    step(3, "");
    let tasks = open.and_then(|open| take_over(&client, link, dir, open).transpose()).transpose()?;
    if is_asked {
        proof.iter().chain(&tasks).chain([&tests]).for_each(|line| say(line));
        say(&format!("It is in {}.", dir.display()));
        person::show_project()?;
        return Ok(Reply::default());
    }
    let mut reply = reply! { "folder": dir.display().to_string(), "proof": proof, "stays_there": kept(link, goes_there.as_ref(), &look, made.is_local), "tasks": tasks, "tests": tests }.and(made.reply);
    let mut next = setup::next_of(&reply);
    next.push(format!("Everybody works in this folder from now on: cd {}. There, knujia guide says to an agent how, and knujia open shows the project to the person.", local::quoted(&dir.to_string_lossy())));
    reply.put("next", next);
    Ok(reply)
}

/// How many of both there are, in words.
fn counted(open: &Open) -> Option<String> {
    let issues = open.all.len() - open.pulls;
    let parts = [(issues, "open issue", "open issues"), (open.pulls, "open pull request", "open pull requests")].into_iter().filter(|(n, ..)| *n > 0).map(|(n, one, more)| many(n, one, more)).collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(" and "))
}

fn will_be_tasks(open: &Open) -> Option<String> {
    let more = if open.has_more { ", the newest ones; the others stay there" } else { "" };
    Some(format!("{} will be here as tasks{more}. Nothing changes there because of that.", counted(open)?))
}

/// What is open there becomes tasks, each only once, however often somebody says it.
fn take_over(client: &Client, link: &Link, dir: &Path, open: Open) -> Result<Option<String>> {
    let Some(all) = counted(&open) else { return Ok(None) };
    // The way on which Git got the rest.
    let from = knujia_git::origin(dir).unwrap_or_else(|| link.address().into());
    let done = client.call("take_over", json!({ "from": from, "open": open.all }))?.reply;
    let number = |key: &str| done.get(key).and_then(|n| n.as_u64()).unwrap_or(0) as usize;
    if number("tasks") == 0 {
        return Ok(None);
    }
    let edits = match number("with_work") {
        0 => String::new(),
        n => format!(" {} what was changed in the pull request with it, so an agent can go on from there.", if n == 1 { "One has".into() } else { format!("{n} have") }),
    };
    let left = if open.has_more { format!(" Older ones stay on {}.", link.place()) } else { String::new() };
    Ok(Some(format!("{} here now, from {all}.{edits}{left} No agent begins one by itself, because anybody can write there: say which one you want.", many(number("tasks"), "task is", "tasks are"))))
}

fn nothing() -> Reply {
    reply! { "done": "nothing has changed" }
}

/// Whoever says it again when all of it is done may have been interrupted just before the end.
fn done_before(link: &Link, dir: &Path) -> Result<Reply> {
    let is_local = local::find(dir)?.is_some_and(|(_, config)| local::is_local(&config.hub));
    let client = Client::find(dir, Who::default())?;
    let has_rule = client.call("policy", json!({}))?.reply.get("policy").is_some_and(|policy| policy.get("mirror").is_some());
    let may_ask = is_local && !has_rule && !dir.join(".knujia/no-mirror").exists();
    if let Some(there) = may_ask.then(|| link.shared(dir, false)).flatten() {
        person::mirror(&client, &there)?;
    }
    let tasks = github::open(link).and_then(|open| take_over(&client, link, dir, open).transpose()).transpose()?;
    if person::is_there() {
        say(&format!("{} is here already, in {}.", link.title, dir.display()));
        tasks.iter().for_each(|line| say(line));
        std::env::set_current_dir(dir)?;
        person::show_project()?;
        return Ok(Reply::default());
    }
    Ok(reply! { "project": client.project(), "folder": dir.display().to_string(), "tasks": tasks, "next": [format!("It is here already. Go there: cd {}. Then knujia open shows it to the person.", local::quoted(&dir.to_string_lossy()))] })
}

/// Where it lies while somebody thinks about it. On the same disk as its folder, so that it only has to be renamed.
fn waiting(link: &Link, dir: &Path) -> Result<PathBuf> {
    let (home, at) = (local::home()?, dir.parent().unwrap_or(dir));
    local::private_dir(&home)?;
    let is_near = std::fs::metadata(&home)?.dev() == std::fs::metadata(at)?.dev();
    let all = if is_near { home.join("coming") } else { at.join(".knujia-coming") };
    local::private_dir(&all)?;
    // What nobody has wanted after all.
    for old in std::fs::read_dir(&all)?.flatten() {
        if old.metadata().and_then(|old| old.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(86400))) {
            _ = std::fs::remove_dir_all(old.path());
        }
    }
    Ok(all.join(&Hash::of(format!("{}\n{}", link.title_to_type(), dir.display()).as_bytes()).to_string()[..16]))
}

fn many(n: usize, one: &str, more: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {more}") }
}

/// What will happen, a sentence for each thing.
fn plan(link: &Link, look: &Look, open: Option<&Open>, dir: &Path, goes_there: Option<&Shared>, hub: &str, is_theirs: bool) -> Vec<(&'static str, String)> {
    let programs = person::and(&programs::PROGRAMS.iter().filter(|program| program.is_here()).map(|program| program.title).collect::<Vec<_>>());
    let mut plan = vec![("found", format!("{} has {} by {} and {}.", link.title, many(look.commits, "commit", "commits"), many(look.people, "person", "people"), many(look.files, "file", "files")))];
    plan.extend(open.and_then(will_be_tasks).map(|line| ("tasks", line)));
    if look.submodules > 0 {
        plan.push(("stays_behind", format!("{} in it can't come along: Git only names them.", many(look.submodules, "other repository", "other repositories"))));
    }
    if look.notes > 0 {
        plan.push(("only_as_notes", format!("{} in Git LFS, which isn't on this computer. Without it only a note comes in place of each.", many(look.notes, "file is", "files are"))));
    }
    let folder = if is_theirs { format!("The folder {} is used as it is, with what only it has", dir.display()) } else { format!("All of it comes to {}", dir.display()) };
    let told = if programs.is_empty() { String::new() } else { format!(", and {programs} will hear about it, in this project only") };
    plan.push(("will_happen", format!("{folder}{told}.")));
    plan.push(("stays_there", kept(link, goes_there, look, hub.is_empty() || local::is_local(hub))));
    plan
}

/// What becomes of the place where it is from.
fn kept(link: &Link, goes_there: Option<&Shared>, look: &Look, is_local: bool) -> String {
    let place = link.place();
    if let Some(there) = goes_there {
        let name = there.person.as_deref().and_then(|person| person.split(" <").next()).map(|name| format!(", in the name of {name}")).unwrap_or_default();
        return format!("{place} keeps everything and stays up to date: whatever is finished here goes there too{name}. So one can go back on any day.");
    }
    let why = if !is_local {
        "the other hub talks to nobody, so push from the folder with Git"
    } else if look.submodules + look.notes > 0 {
        "it has something else there than what is in the folder"
    } else {
        "this computer may not change anything there"
    };
    format!("{place} stays as it is, and gets nothing new from here: {why}.")
}

fn workflows(dir: &Path) -> usize {
    std::fs::read_dir(dir.join(".github/workflows")).into_iter().flatten().flatten().filter(|file| file.path().extension().is_some_and(|end| end == "yml" || end == "yaml")).count()
}

/// What is tried before something lands, and what becomes of whatever runs on GitHub.
fn tests(link: &Link, has_checks: bool, workflows: usize, goes_there: bool) -> String {
    let here = if has_checks { "Its tests run on this computer before anything lands, and now for the first time." } else { "Nobody found out how it is tested, so work lands without a check until the person sets one in the project's rules." };
    let there = match workflows {
        0 => String::new(),
        n if goes_there => format!(" {} on {} as before, with everything that gets there.", many(n, "workflow runs", "workflows run"), link.place()),
        n => format!(" {} on {}, without what is new here.", many(n, "workflow stays", "workflows stay"), link.place()),
    };
    format!("{here}{there}")
}

/// Whether everything is here, in one sentence.
fn proof(link: &Link, look: &Look, arrived: &Arrived, is_newest: Option<bool>) -> String {
    let at = if is_newest == Some(true) { format!("as on {}'s main branch now, commit {}", link.place(), look.newest) } else { format!("as in Git's commit {}", look.newest) };
    let history = many(look.commits, "commit is", "commits are");
    if arrived.others.is_empty() {
        return format!("All {} are the same {at}, and {history} in the history.", many(arrived.same, "file", "files"));
    }
    format!("{} the same {at}, and {history} in the history. Not the same: {}.", many(arrived.same, "file is", "files are"), some(&arrived.others, 9))
}
