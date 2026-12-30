//! What a person gets who types `knujia` and nothing else: at most one question, and no word about
//! how it works.

use crate::cli::say;
use crate::programs::{self, PROGRAMS};
use crate::{host, setup};
use knujia_client::local;
use knujia_core::{Error, Result};
use std::io::{IsTerminal, stdin, stdout};
use std::path::Path;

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
    if local::find(&dir)?.is_none() && !make_project(&dir)? {
        return Ok(());
    }
    match host::open(false)? {
        None => say("Your project is in the browser."),
        Some(link) => say(&format!("Open this in your browser: {link}")),
    }
    Ok(())
}

fn make_project(dir: &Path) -> Result<bool> {
    if dir.parent().is_none() || std::env::home_dir().is_some_and(|home| home.starts_with(dir)) {
        say("Everything of yours is in this folder. Go to the one with your project first: cd <folder>, then knujia.");
        return Ok(false);
    }
    let here: Vec<_> = PROGRAMS.iter().filter(|program| program.is_here()).collect();
    let names = and(&here.iter().map(|program| program.title).collect::<Vec<_>>());
    let tell = if here.is_empty() { String::new() } else { format!(", and tell {names} about it") };
    if !agrees(&format!("Make this folder a project{tell}?"))? {
        say("Nothing has changed.");
        return Ok(false);
    }
    setup::init(&["--yes".into()])?;
    if here.is_empty() {
        say("Done. There is no agent on this computer yet. Install one, such as Claude Code or Codex, then type knujia connect here.");
        return Ok(true);
    }
    say(&format!("Done. Talk to {names} as always, in this folder. The first time:"));
    here.iter().filter_map(|program| program.ask).for_each(|ask| say(&format!("- {ask}")));
    Ok(true)
}

fn and(names: &[&str]) -> String {
    match names {
        [all @ .., one, last] => all.iter().map(|name| format!("{name}, ")).collect::<String>() + &format!("{one} and {last}"),
        _ => names.concat(),
    }
}

fn agrees(question: &str) -> Result<bool> {
    eprint!("{question} [Y/n] ");
    let mut answer = String::new();
    // Nothing at all, not even a line's end, is somebody who has left.
    let is_there = stdin().read_line(&mut answer)? > 0;
    Ok(is_there && matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes" | "j" | "ja"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_put_together_as_people_do() {
        assert_eq!([&["a"][..], &["a", "b"], &["a", "b", "c"]].map(and), ["a", "a and b", "a, b and c"]);
    }
}
