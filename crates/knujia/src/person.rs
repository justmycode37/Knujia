//! What a person gets who types `knujia` and nothing else: at most two questions, each only once, and
//! no word about how it works.

use crate::cli::say;
use crate::programs::{self, PROGRAMS};
use crate::{host, setup};
use knujia_client::{Client, Who, local};
use knujia_core::{Error, Result};
use serde_json::json;
use std::io::{IsTerminal, stdin, stdout};
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// Somebody sits at a terminal, and it isn't an agent's.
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
    error.next.iter().fold(error.message.clone(), |text, next| format!("{text}\n{next}"))
}

fn show_project() -> Result<()> {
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
    keep_up_to_date(&dir)?;
    match host::open(false)? {
        None => say("Your project is in the browser."),
        Some(link) => say(&format!("Open this in your browser: {link}")),
    }
    say(&format!("Another computer or a phone asks for this number within two minutes: {}", host::code()?));
    Ok(())
}

fn make_project(dir: &Path, names: &str) -> Result<bool> {
    if dir.parent().is_none() || std::env::home_dir().is_some_and(|home| home.starts_with(dir)) {
        say("Everything of yours is in this folder. Go to the one with your project first: cd <folder>, then knujia.");
        return Ok(false);
    }
    let tell = if names.is_empty() { String::new() } else { format!(", and tell {names} about it") };
    if !setup::is_unfinished(dir) && !agrees(&format!("Make this folder a project{tell}?"))? {
        say("Nothing has changed.");
        return Ok(false);
    }
    let (done, is_done) = channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if is_done.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Timeout) {
                say("Your files and their history are coming in. That can take a minute.");
            }
        });
        let made = setup::init(&["--yes".into()]);
        drop(done);
        made
    })?;
    if names.is_empty() {
        say("Done. There is no agent on this computer yet. Install one, such as Claude Code or Codex, then type knujia again.");
    } else {
        say(&talk_to(names));
    }
    Ok(true)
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
    client.call("policy", json!({ "set": { "mirror": { "remote": there.remote, "branch": there.branch, "as": there.person } } }))?;
    say(&format!("From now on {place} has whatever is new, in your name. What changes there comes in here, too."));
    Ok(())
}

fn talk_to(names: &str) -> String {
    format!("Done. Talk to {names} as always, in this folder. If one of them asks whether it may use Knujia, say yes.")
}

fn and(names: &[&str]) -> String {
    match names {
        [all @ .., one, last] => all.iter().map(|name| format!("{name}, ")).collect::<String>() + &format!("{one} and {last}"),
        _ => names.concat(),
    }
}

fn agrees(question: &str) -> Result<bool> {
    Ok(answer(question)? == Some(true))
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
