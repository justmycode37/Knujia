//! `knujia`, the one program: command line, MCP server, hooks and setup.

mod cli;
mod client;
mod guide;
mod hook;
mod mcp;
mod programs;
mod setup;
mod shell;

use knujia_core::reply::render;
use knujia_core::{Result, VERSION, commands, err};

/// What there is besides the commands of the hub, for people and programs.
const SETUP: &[(&str, &str)] = &[
    ("init", "Make this directory a project, with the history it has in Git."),
    ("connect", "Tell the agent programs on this computer about Knujia, for this project."),
    ("disconnect", "Take that out again."),
    ("mcp", "Serve the commands to an agent's program as tools."),
    ("hook", "What an agent's program calls by itself, before and after its tools."),
    ("guide", "What agents need to know."),
];

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("{}", cli::render_error(&error));
        std::process::exit(1);
    }
}

fn run(mut words: Vec<String>) -> Result<()> {
    if words.is_empty() {
        // Where you are, and what there is to do.
        return cli::run(commands::find("show")?, words);
    }
    let name = words.remove(0).replace('-', "_");
    let command = |name: &str| commands::visible().find(|c| c.name == name);
    match name.as_str() {
        "init" => cli::say(&render(&setup::init(&words)?.into())),
        "connect" => cli::say(&render(&setup::connect(&words)?.into())),
        "disconnect" => cli::say(&render(&setup::disconnect()?.into())),
        "guide" => cli::say(guide::GUIDE),
        "mcp" => mcp::serve()?,
        "hook" => hook::run(words.first().map(String::as_str)),
        "__version" | "version" => cli::say(VERSION),
        "help" | "__help" | "_h" => cli::say(&words.first().and_then(|name| command(&name.replace('-', "_"))).map_or_else(|| cli::help(SETUP), cli::help_for)),
        _ => match command(&name) {
            Some(command) => cli::run(command, words)?,
            None => return Err(err!("unknown_command", "There is no command \"{name}\".").next("knujia help")),
        },
    }
    Ok(())
}
