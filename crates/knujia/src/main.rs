//! `knujia`, the one program: command line, MCP server, hooks and setup.

mod cli;
mod crew;
mod guide;
mod hook;
mod host;
mod mcp;
mod person;
mod programs;
mod setup;
mod shell;

use knujia_core::commands::{self, Command};
use knujia_core::reply::render;
use knujia_core::{Result, VERSION, err, reply};

/// What there is besides the commands of the hub. A person needs none of it: for them it is
/// `knujia` and nothing else. And `mcp` and `hook` are called by programs.
const SETUP: &[(&str, &str)] = &[
    ("init", "Make this directory a project, with the history it has in Git. With --yes also connect."),
    ("connect", "Tell the agent programs on this computer about Knujia, for this project, and land that."),
    ("disconnect", "Take that out again, and land that."),
    ("open", "Show the website to the person. --print gives its address instead."),
    ("guide", "What agents need to know. knujia guide proof: how to show a person what became better."),
    ("login", "Use the same hub on another computer. It says how."),
    ("logout", "Sign out every other computer and browser of this person, when one is lost."),
    ("serve", "Be the hub. Needed only for one that others reach: --host 0.0.0.0."),
    ("restore", "Go back to the last good copy of a project, when its data is damaged."),
    ("stop", "Stop the hub on this computer. It starts again when somebody needs it."),
];

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("{}", cli::render_error(&error));
        std::process::exit(1);
    }
}

fn run(mut words: Vec<String>) -> Result<()> {
    if words.is_empty() && person::is_there() {
        person::come_in();
        return Ok(());
    }
    let options = cli::in_front(&words);
    if options == words.len() {
        // Where you are, and what there is to do.
        return cli::run(commands::find("show")?, words);
    }
    let typed = words.remove(options);
    let name = typed.replace('-', "_");
    // Some of the others would begin, and wait.
    if command(&name).is_none() && words.iter().any(|word| word == "--help" || word == "-h") {
        cli::say(&help(&name));
        return Ok(());
    }
    match name.as_str() {
        "init" => cli::say(&render(&setup::init(&words)?.into())),
        "connect" => cli::say(&render(&setup::connect(&words)?.into())),
        "disconnect" => cli::say(&render(&setup::disconnect()?.into())),
        "open" => cli::say(&render(&match host::open(words.iter().any(|w| w == "--print"))? {
            None => reply! { "open": "in the browser" },
            Some(link) => reply! { "open_this": link },
        }.into())),
        "login" => cli::say(&render(&host::login(&words)?.into())),
        "logout" => cli::say(&render(&host::logout()?.into())),
        "restore" => cli::say(&render(&host::restore(&words)?.into())),
        "stop" => cli::say(&render(&host::stop()?.into())),
        "serve" => host::serve(&words)?,
        "guide" => cli::say(if words.first().is_some_and(|w| w == "proof") { guide::PROOF } else { guide::GUIDE }),
        "mcp" => mcp::serve()?,
        "hook" => hook::run(),
        "__version" | "version" => cli::say(VERSION),
        "help" | "__help" | "_h" => cli::say(&help(&words.first().map_or(String::new(), |name| name.replace('-', "_")))),
        _ => match command(&name) {
            Some(command) => cli::run(command, words)?,
            None => return Err(err!("unknown_command", "There is no command \"{typed}\".").next("knujia help")),
        },
    }
    Ok(())
}

fn command(name: &str) -> Option<&'static Command> {
    commands::visible().find(|c| c.name == name)
}

/// About one word, or about all of them.
fn help(name: &str) -> String {
    let rare = SETUP.iter().find(|(rare, _)| *rare == name).map(|(name, about)| format!("knujia {name}\n\n{about}"));
    command(name).map(cli::help_for).or(rare).unwrap_or_else(|| cli::help(SETUP))
}
