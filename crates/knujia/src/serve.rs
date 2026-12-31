//! Running and restoring the hub on this computer.

use crate::crew::{Computer, Keys};
use knujia_client::{Keeper, desks, local};
use knujia_core::reply::Reply;
use knujia_core::{Result, err, fail};
use knujia_hub::crew::{PASSED_ON, programs::PROGRAMS};
use knujia_hub::server::{Server, With, log};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

/// Says that the hub finds the person's keys in what it reads first.
const KEYS: &str = "KNUJIA_KEYS";

/// What the hub keeps of its environment, besides what goes on to checks and what is Knujia's own. For Git, and
/// for the person's programs when they renew their sign-in.
const KEPT: [&str; 22] = [
    "PATH", "HOME", "SHELL", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "http_proxy", "https_proxy", "no_proxy", "ALL_PROXY", "all_proxy", "SSH_AUTH_SOCK", "GIT_SSH", "GIT_SSH_COMMAND",
    "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "ANTHROPIC_BASE_URL",
];

/// Becomes the hub, in the same process. People keep passwords in their environment, and as long as a program
/// runs, everybody on this computer can read what it was started with, also a check behind its walls. So the
/// hub gets only what it needs, and the keys in a pipe.
fn begin(words: &[String], keys: &Keys) -> Result<()> {
    let (read, mut write) = std::io::pipe()?;
    write.write_all(&serde_json::to_vec(keys)?)?;
    drop(write);
    let is_kept = |name: &str| name.starts_with("KNUJIA_") || KEPT.contains(&name) || PASSED_ON.contains(&name);
    let kept = std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(is_kept));
    Err(Command::new(std::env::current_exe()?).arg("serve").args(words).env_clear().envs(kept).env(KEYS, "stdin").stdin(read).exec().into())
}

/// The keys in our environment. None is as long as this, and all of them have to fit into a pipe.
fn own_keys() -> Keys {
    let names = PROGRAMS.iter().flat_map(|program| program.keys);
    names.filter_map(|name| Some((name.to_string(), std::env::var(name).ok().filter(|key| !key.is_empty() && key.len() < 8 << 10)?))).collect()
}

/// `knujia serve [--host address] [--port number]`: is the hub, until somebody stops it. The first
/// command that needs a hub on this computer starts it, so nobody has to.
pub fn serve(words: &[String]) -> Result<()> {
    local::let_go();
    if std::env::var_os(KEYS).is_none() {
        return begin(words, &own_keys());
    }
    let mut keys = vec![];
    std::io::stdin().read_to_end(&mut keys)?;
    let keys: Keys = serde_json::from_slice(&keys).unwrap_or_default();
    let (mut host, mut port) = ("127.0.0.1", None);
    for pair in words.chunks(2) {
        match pair {
            [name, value] if name == "--host" => host = value,
            [name, value] if name == "--port" && let Ok(number) = value.parse() => port = Some(number),
            _ => fail!("bad_input", "serve takes --host <address> and --port <number>."),
        }
    }
    let home = local::home()?;
    local::private_dir(&home.join("hub"))?;
    // First the home, then the port: whoever finds the port taken knows by then whose hub that is.
    let server = Arc::new(Server::open(&home)?);
    // Nor does it belong to an agent's program that the last hub has left behind.
    desks(&home).iter().for_each(|dir| knujia_checks::sweep(dir));
    // Without a number it is where it was the last time.
    let port = port.or(local::known_hub()?.and_then(|hub| hub.rsplit_once(':')?.1.parse().ok()));
    let listeners = match port {
        Some(port) => listen(host, port)?,
        // Others on this computer may have a hub too, also one that begins at this moment.
        None => (7420..7520).find_map(|port| listen(host, port).ok()).map_or_else(|| listen(host, 7420), Ok)?,
    };
    let port = listeners[0].local_addr()?.port().to_string();
    let address = format!("http://127.0.0.1:{port}");
    server.hub.host(Arc::new(Computer { home: home.clone(), hub: address.clone(), keys: keys.clone() }));
    let before = local::person_token(&address)?;
    let token = server.person(&user(), before.as_deref())?;
    if before.as_ref() != Some(&token) {
        local::save_token(&address, &token)?;
    }
    // Whoever started it may have closed its ears since.
    _ = writeln!(std::io::stdout(), "The hub is at {address}");
    let keeper = Keeper::start(home);
    let site = knujia_site::router(server.hub.clone());
    server.clone().run(listeners, With { site, here: Some(Box::new(move |command, token, id, body| keeper.answer(command, token, id, body))) })?;
    if server.hub.goes_back() {
        drop(server);
        // The same process, so that whoever looks after it doesn't notice. If it can't, the next
        // command starts a hub.
        return begin(&["--host", host, "--port", &port].map(String::from), &keys);
    }
    // The home is ours until this process is gone. A thread may still be closing its data, and whoever has
    // stopped us copies them next.
    std::mem::forget(server);
    Ok(())
}

/// Listens at this address, and at both that mean this computer, whatever it is: anybody else there would get what
/// is meant for the hub.
fn listen(host: &str, port: u16) -> Result<Vec<TcpListener>> {
    let taken = |e: std::io::Error| err!("no_port", "Port {port} can't be used: {e}.").next("Choose another with --port.");
    let first = TcpListener::bind((host, port)).map_err(taken)?;
    let own = first.local_addr()?;
    let mut all = vec![first];
    for here in [IpAddr::from(Ipv4Addr::LOCALHOST), Ipv6Addr::LOCALHOST.into()].into_iter().filter(|here| *here != own.ip()) {
        match TcpListener::bind((here, own.port())) {
            Ok(listener) => all.push(listener),
            // On Linux "every address" is taken by ourselves.
            Err(_) if cfg!(target_os = "linux") && own.ip().is_unspecified() => {}
            Err(e) if here.is_ipv4() => return Err(taken(e)),
            // Programs ask at the other one, and not every computer has this.
            Err(e) => log(&format!("nobody gets to the hub at {here}: {e}")),
        }
    }
    Ok(all)
}

/// What others call the person who owns this hub.
fn user() -> String {
    let name: String = std::env::var("USER").unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).take(40).collect();
    if name.is_empty() { "owner".into() } else { name.to_lowercase() }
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
