//! The hub on this computer, and the way to one on another.

use crate::crew::Computer;
use knujia_client::{Keeper, Person, local};
use knujia_core::reply::{Reply, some};
use knujia_core::{Result, err, fail, reply};
use knujia_hub::server::{Server, With};
use std::fs::OpenOptions;
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;

/// `knujia serve [--host address] [--port number]`: is the hub, until somebody stops it. The first
/// command that needs a hub on this computer starts it, so nobody has to.
pub fn serve(words: &[String]) -> Result<()> {
    let (mut host, mut port) = ("127.0.0.1", 7420);
    for pair in words.chunks(2) {
        match pair {
            [name, value] if name == "--host" => host = value,
            [name, value] if name == "--port" => port = value.parse()?,
            _ => fail!("bad_input", "serve takes --host <address> and --port <number>."),
        }
    }
    let listener = TcpListener::bind((host, port)).map_err(|e| err!("no_port", "Port {port} can't be used: {e}.").next("Choose another with --port."))?;
    let home = local::home()?;
    local::private_dir(&home.join("hub"))?;
    let address = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let server = Arc::new(Server::open(&home)?);
    server.hub.host(Arc::new(Computer { home: home.clone(), hub: address.clone() }));
    let before = local::person_token(&address)?;
    let token = server.person(&user(), before.as_deref())?;
    if before.as_ref() != Some(&token) {
        local::save_token(&address, &token)?;
    }
    println!("The hub is at {address}");
    let keeper = Keeper::start(home, address);
    let site = knujia_site::router(server.hub.clone());
    server.run(listener, With { site, here: Some(Box::new(move |command, token, id, body| keeper.answer(command, token, id, body))) })
}

/// What others call the person who owns this hub.
fn user() -> String {
    let name: String = std::env::var("USER").unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).take(40).collect();
    if name.is_empty() { "owner".into() } else { name.to_lowercase() }
}

pub fn stop() -> Result<Reply> {
    Ok(reply! { "hub": if local::stop()? { "stopped, and starts again when somebody needs it" } else { "wasn't running" } })
}

/// `knujia restore <project>`: the last good copy of a project, in place of one that is damaged.
pub fn restore(words: &[String]) -> Result<Reply> {
    let [project] = words else { fail!("bad_input", "It is knujia restore <project>.") };
    let home = local::home()?;
    // Agents that are at work start the hub again right after it has stopped.
    for _ in 0..20 {
        local::stop()?;
        match knujia_hub::server::restore(&home, project) {
            Err(e) if e.is("already_running") => {}
            done => return done,
        }
    }
    fail!("busy", "The hub starts again and again, because agents are at work.")
}

/// `knujia login <hub> <code>`: from now on this person can use that hub from this computer.
/// Without anything behind it, it says what to type on another one.
pub fn login(words: &[String]) -> Result<Reply> {
    match words {
        [] => {
            let hub = here()?;
            let code = Person::at(&hub)?.code()?;
            // Nobody else can reach a hub on this computer, but whoever may log in here can make a tunnel.
            let port = hub.rsplit(':').next().filter(|_| local::is_local(&hub));
            let tunnel = port.map(|port| format!("ssh -NL 7400:127.0.0.1:{port} <this computer>, in a terminal that stays open"));
            let address = if tunnel.is_some() { "http://localhost:7400" } else { &hub };
            Ok(reply! { "on_the_other_computer": tunnel.into_iter().chain([format!("knujia login {address} {code}")]).collect::<Vec<_>>(), "the_code": "is good for two minutes, once" })
        }
        [hub, code] => {
            let hub = hub.trim_end_matches('/');
            let projects = Person::log_in(hub, code)?.projects()?;
            Ok(reply! { "hub": hub, "projects": some(&projects, 20), "next": [format!("In an empty directory, knujia init <project> --hub {hub} brings one of them here.")] })
        }
        _ => Err(err!("bad_input", "It is knujia login <hub> <code>.").next("knujia login, without anything behind it, prints both where the person has access.")),
    }
}

fn here() -> Result<String> {
    local::find(&std::env::current_dir()?)?.map_or_else(local::own_hub, |(_, config)| Ok(config.hub))
}

/// Shows the person the website, without asking who they are. Gives the link if there is no browser,
/// or it isn't wanted. It lets in whoever has it, but only once and for two minutes.
pub fn open(only_print: bool) -> Result<Option<String>> {
    let link = Person::at(&here()?)?.link()?;
    let is_open = !only_print && show(&link).is_ok_and(|status| status.success());
    Ok((!is_open).then_some(link))
}

/// Everybody on this computer can read with what words a program was started, and this link lets in
/// whoever has it. So it goes another way.
fn show(link: &str) -> Result<ExitStatus> {
    // Some of it is what the hub said, and what it is put into would run it.
    if link.contains(|c: char| c.is_control() || " \"'\\<>".contains(c)) {
        fail!("bad_address", "The hub gave a link that is none.");
    }
    let browser = std::env::var_os("BROWSER").filter(|browser| !browser.is_empty());
    if cfg!(target_os = "macos") && browser.is_none() {
        // Unlike a file, it always opens in the browser and not in an editor.
        let mut child = Command::new("/usr/bin/osascript").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        child.stdin.take().map(|mut to| write!(to, "open location \"{link}\"")).transpose()?;
        return Ok(child.wait()?);
    }
    let page = local::home()?.join("open.html");
    _ = std::fs::remove_file(&page);
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&page)?;
    write!(file, "<!doctype html><meta http-equiv=\"refresh\" content=\"0;url={link}\">")?;
    Ok(Command::new(browser.unwrap_or_else(|| "xdg-open".into())).arg(page).stdout(Stdio::null()).stderr(Stdio::null()).status()?)
}
