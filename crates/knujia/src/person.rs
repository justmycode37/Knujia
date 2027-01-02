//! What a person gets who types `knujia` and nothing else: a few questions, each only once, and
//! no word about how it works.

use crate::cli::{say, typed};
use crate::programs::{self, PROGRAMS};
use crate::{host, setup};
use knujia_client::{Client, Who, local};
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::objects::Kind;
use knujia_core::paths::{command, leading, shown};
use knujia_core::{Error, Result};
use serde_json::json;
use std::io::{IsTerminal, stdin, stdout};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// Somebody sits at a terminal, and it isn't an agent's, as far as we know its program. An agent without walls runs as
/// the person, so one that wants to pass for them can: this only keeps them from answering by mistake.
pub fn is_there() -> bool {
    stdin().is_terminal() && stdout().is_terminal() && programs::from_environment().session.is_none()
}

pub fn come_in() {
    if let Err(error) = show_project() {
        eprintln!("{}", told(&error));
        std::process::exit(1);
    }
}

/// An error without its code.
fn told(error: &Error) -> String {
    error.next.iter().fold(error.message.clone(), |text, next| format!("{text}\n{}", typed(next)))
}

pub(crate) fn show_project() -> Result<()> {
    let dir = std::env::current_dir()?;
    let here: Vec<_> = PROGRAMS.iter().filter(|program| program.is_here()).collect();
    let names = and(&here.iter().map(|program| program.title).collect::<Vec<_>>());
    let is_told = match local::find(&dir)?.filter(|_| !setup::is_unfinished(&dir)) {
        None if !make_project(&dir, &names)? => return Ok(()),
        None => true,
        Some((project, _)) => here.is_empty() || programs::is_told(&project),
    };
    if !is_told && agrees(&format!("Tell {names} about this project?"))? {
        // If it can't get to trunk because of what the person has edited, agents hear that and bring both.
        setup::connect(&[])?;
        say(&talk_to(&names));
    }
    let client = Client::find(&dir, Who::default())?;
    client.is_here()?;
    // Whoever refuses what somebody else has brought may still want their own work to land.
    let_in(&client)?;
    let_run(&client)?;
    keep_up_to_date(&dir)?;
    match host::open(&[])? {
        None => say("Your project is in the browser."),
        Some(link) => say(&format!("Open this in your browser: {link}")),
    }
    say(&host::another()?);
    host::asked()?.iter().for_each(|asked| say(asked));
    Ok(())
}

fn make_project(dir: &Path, names: &str) -> Result<bool> {
    if dir.parent().is_none() || std::env::home_dir().is_some_and(|home| home.starts_with(dir)) {
        say("Everything of yours is in this folder. Go to the one with your project first: cd <folder>, then knujia.");
        return Ok(false);
    }
    let tell = if names.is_empty() { String::new() } else { format!(", and tell {names} about it") };
    let question = format!("Make this folder a project{tell}?");
    // One that is half made knows its hub, mostly.
    let elsewhere = if local::find(dir)?.is_some() { vec![] } else { local::hubs_elsewhere()? };
    let mut words = vec!["--yes".to_string()];
    let goes_on = if elsewhere.is_empty() {
        setup::is_unfinished(dir) || agrees(&question)?
    } else if let Some(hub) = which(&question, elsewhere)? {
        words.extend(["--hub".into(), hub]);
        true
    } else {
        false
    };
    if !goes_on {
        say("Nothing has changed.");
        return Ok(false);
    }
    let (done, is_done) = channel::<()>();
    let made = std::thread::scope(|scope| {
        scope.spawn(move || {
            if is_done.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Timeout) {
                say("Your files and their history are coming in. That can take a minute.");
            }
        });
        let made = setup::init(&words);
        drop(done);
        made
    })?;
    if let Some(changed) = made.get("line_endings").and_then(|text| text.as_str()) {
        say(&format!("Line endings are {changed}"));
    }
    if names.is_empty() {
        say("Done. There is no agent on this computer yet. Install one, such as Claude Code or Codex, then type knujia again.");
    } else {
        say(&talk_to(names));
    }
    Ok(true)
}

/// Shows what programs on this computer would run by themselves, and comes from somebody else. All of it, because
/// whatever isn't shown is where somebody would hide something.
fn let_in(client: &Client) -> Result<()> {
    let (waits, edited) = client.waits()?;
    say_edited(&edited);
    if waits.is_empty() {
        return Ok(());
    }
    eprintln!("Programs on this computer run this by themselves, and it isn't you who has changed it here. Your folder still has what it had.");
    for wait in &waits {
        eprintln!("\n{} ({})", shown(&leading(&wait.path)), shown(&wait.by));
        let is_here = wait.file.is_some() && wait.file == wait.had;
        if is_here {
            eprintln!("  is here already, and would run from now on:");
        }
        let old = if is_here { vec![] } else { std::fs::read(client.project_dir().join(&wait.path)).unwrap_or_default() };
        let old = if is_text(&old) { &*old } else { b"" };
        let Some(file) = wait.file else {
            eprintln!("  is deleted in the project:");
            show(old, b"");
            continue;
        };
        let Some(data) = client.content(file)? else { continue };
        match file.kind {
            Kind::Link => eprintln!("  is another name for {}", command(&String::from_utf8_lossy(&data))),
            _ if is_text(&data) && std::str::from_utf8(&data).is_ok() => {
                if file.kind == Kind::Executable {
                    eprintln!("  is a program:");
                }
                show(old, &data);
            }
            _ => eprintln!("  can't be shown here. It has {} bytes", data.len()),
        }
    }
    eprintln!("\nIt can run other files of the project too, also when they change later.");
    if !says_yes("May it come in, and run?")? {
        say("It stays out. Your folder has what it had, and the next time you type knujia you are asked again.");
        return Ok(());
    }
    client.may_come(&waits)?;
    let (left, still_edited) = client.waits()?;
    say_edited(&still_edited.into_iter().filter(|file| !edited.contains(file)).collect::<Vec<_>>());
    say(if left.is_empty() { "Your yes is noted, and it comes in now." } else { "Your yes is noted. Meanwhile something else has come: type knujia again." });
    Ok(())
}

/// Shows what the checks want to run on this computer for a hub elsewhere.
fn let_run(client: &Client) -> Result<()> {
    let commands = client.strange_commands()?;
    if commands.is_empty() {
        return Ok(());
    }
    eprintln!("\nBefore something that you or your agents hand in can land, one of your computers tries it out. For that the project wants to run this here:");
    commands.iter().for_each(|run| eprintln!("\n{}", run.split('\n').map(|line| format!("  {}", command(line))).collect::<Vec<_>>().join("\n")));
    let sees = if cfg!(target_os = "macos") { ", but it can see what your other programs were started with, and keys may stand there. It" } else { ". It" };
    eprintln!("\nIt can't read your files{sees} reaches the internet, your own network, and what other programs on this computer offer there. It can run other files of the project too, also when they change later.");
    if !says_yes("May it run?")? {
        say("It doesn't run. Until it may, nothing of yours can land from here, and the next time you type knujia you are asked again.");
        return Ok(());
    }
    client.let_run(&commands)?;
    say("Your yes is noted. If the project wants to run something else one day, you are asked again.");
    Ok(())
}

/// Only a word that means it, as Enter alone is easily pressed.
fn says_yes(question: &str) -> Result<bool> {
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    Ok(["y", "yes", "j", "ja"].contains(&answer.trim().to_lowercase().as_str()))
}

fn say_edited(files: &[PathBuf]) {
    for file in files {
        eprintln!("You have said yes to another version of {}, but this one was changed here, so it stays. Delete it to get the other one.", shown(&file.display().to_string()));
    }
}

/// All of a file, and what isn't in it any more.
fn show(old: &[u8], new: &[u8]) {
    let (old, new) = (lines(old), lines(new));
    let say = |sign: &str, lines: &[&[u8]]| lines.iter().for_each(|line| eprintln!("{sign} {}", command(String::from_utf8_lossy(line).trim_end_matches('\n'))));
    let mut at = 0;
    for hunk in hunks(&old, &new) {
        say(" ", &new[at..hunk.b.start]);
        say("-", &old[hunk.a]);
        at = hunk.b.end;
        say("+", &new[hunk.b]);
    }
    say(" ", &new[at..]);
}

/// Whoever has their project on GitHub may have a website that is made from it there. It would stop
/// changing without a word, so they are asked. It is a question of its own because others may see
/// what is there.
fn keep_up_to_date(dir: &Path) -> Result<()> {
    let Some((project, config)) = local::find(dir)? else { return Ok(()) };
    let said_no = project.join(".knujia/no-mirror");
    // Another computer would push from there, and what works here says nothing about it.
    if said_no.exists() || config.hub != local::own_hub()? {
        return Ok(());
    }
    let client = Client::find(&project, Who::default())?;
    if client.call("policy", json!({}))?.reply.get("policy").is_none_or(|policy| policy.get("mirror").is_some()) {
        return Ok(());
    }
    let Some(there) = knujia_git::shared(&project) else { return Ok(()) };
    let place = knujia_git::place(&there.remote);
    match answer(&format!("Keep {place} up to date, too? What is in this folder now goes there, and whatever your agents finish."))? {
        Some(true) => {}
        // It is never asked again.
        Some(false) => return Ok(std::fs::write(said_no, "")?),
        None => return Ok(()),
    }
    mirror(&client, &there)?;
    say(&format!("From now on {place} has whatever is new, in your name. What changes there comes in here, too."));
    Ok(())
}

/// From now on that place gets what lands.
pub(crate) fn mirror(client: &Client, there: &knujia_git::Shared) -> Result<()> {
    client.call("policy", json!({ "set": { "mirror": { "remote": there.remote, "branch": there.branch, "as": there.person } } })).map(drop)
}

fn talk_to(names: &str) -> String {
    format!("Done. Talk to {names} as always, in this folder. If one of them asks whether it may use Knujia, say yes.")
}

pub(crate) fn and(names: &[&str]) -> String {
    match names {
        [all @ .., one, last] => all.iter().map(|name| format!("{name}, ")).collect::<String>() + &format!("{one} and {last}"),
        _ => names.concat(),
    }
}

pub(crate) fn agrees(question: &str) -> Result<bool> {
    Ok(answer(question)? == Some(true))
}

/// The same question for somebody who has an account elsewhere too: a yes says where.
pub(crate) fn which(question: &str, elsewhere: Vec<String>) -> Result<Option<String>> {
    eprintln!("{question}");
    elsewhere.iter().enumerate().for_each(|(n, hub)| eprintln!("  {}  Yes, at {hub}, where you can invite others", n + 1));
    let last = elsewhere.len() + 1;
    eprintln!("  {last}  Yes, only on this computer\n  n  No");
    loop {
        eprint!("Which one? ");
        let mut answer = String::new();
        if stdin().read_line(&mut answer)? == 0 {
            return Ok(None);
        }
        match answer.trim().to_lowercase().as_str() {
            "n" | "no" | "nein" => return Ok(None),
            n => match n.parse::<usize>() {
                Ok(n) if n == last => return local::own_hub().map(Some),
                Ok(n) if (1..last).contains(&n) => return Ok(Some(elsewhere[n - 1].clone())),
                // A yes alone doesn't say where.
                _ => {}
            },
        }
    }
}

/// `None` if it is neither a yes nor a no.
fn answer(question: &str) -> Result<Option<bool>> {
    eprint!("{question} [Y/n] ");
    let mut answer = String::new();
    // Nothing at all, not even a line's end, is somebody who has left.
    let is_there = stdin().read_line(&mut answer)? > 0;
    Ok(match answer.trim().to_lowercase().as_str() {
        "" | "y" | "yes" | "j" | "ja" if is_there => Some(true),
        "n" | "no" | "nein" => Some(false),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_put_together_as_people_do() {
        assert_eq!([&["a"][..], &["a", "b"], &["a", "b", "c"]].map(and), ["a", "a and b", "a, b and c"]);
    }
}
