//! `knujia`, the one program: command line, MCP server, hooks and setup.

mod serve;

use knujia::{bring, cli, github, guide, hook, host, mcp, person, programs, setup};

use knujia_core::commands::{self, Command};
use knujia_core::{Result, VERSION, reply};

fn main() {
    _ = knujia_client::OURS.set(programs::ours);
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
        "init" => cli::reply(setup::init(&words)?),
        "connect" => cli::reply(setup::connect(&words)?),
        "disconnect" => cli::reply(setup::disconnect()?),
        "open" => cli::reply(match host::open(&words)? {
            None => reply! { "open": "in the browser" },
            Some(link) => reply! { "open_this": link },
        }),
        "login" => cli::reply(host::login(&words)?),
        "invite" => cli::reply(host::invite()?),
        "join" => cli::reply(host::join(&words)?),
        "logout" => cli::reply(host::logout()?),
        "restore" => cli::reply(serve::restore(&words)?),
        "stop" => cli::reply(host::stop()?),
        "serve" => serve::serve(&words)?,
        "guide" => cli::say(&if words.first().is_some_and(|w| w == "proof") { guide::PROOF.into() } else { format!("{}\n{}", guide::GUIDE, guide::BRING) }),
        "__bring" => bring::for_site(&words),
        "__mine" => cli::say(&serde_json::to_string(&github::mine())?),
        "mcp" => mcp::serve()?,
        "hook" => hook::run(),
        "__version" | "version" => cli::say(VERSION),
        "help" | "__help" | "_h" => cli::say(&help(&words.first().map_or(String::new(), |name| name.replace('-', "_")))),
        _ => match command(&name) {
            Some(command) => cli::run(command, words)?,
            None => return Err(commands::unknown(&typed).next("knujia help")),
        },
    }
    Ok(())
}

fn command(name: &str) -> Option<&'static Command> {
    commands::visible().find(|c| c.name == name)
}

/// About one word, or about all of them.
fn help(name: &str) -> String {
    let rare = cli::SETUP.iter().find(|(rare, _)| *rare == name).map(|(name, about)| format!("knujia {name}\n\n{about}"));
    command(name).map(cli::help_for).or(rare).unwrap_or_else(cli::help)
}
