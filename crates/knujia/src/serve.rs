//! Running and restoring the hub on this computer.

use knujia_checks::PASSED_ON;
use knujia_client::line::Line;
use knujia_client::{Keeper, local};
use knujia_core::reply::Reply;
use knujia_core::{Result, err, fail};
use knujia_hub::kiwi::GOOGLE;
use knujia_hub::server::{Here, Server, With, log};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Says that the environment has nothing in it but this and what the hub needs.
const CLEAN: &str = "KNUJIA_CLEAN";

/// What the hub keeps of its environment, besides what goes on to checks and what is Knujia's own. For Git.
const KEPT: [&str; 21] = [
    "PATH", "HOME", "SHELL", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "http_proxy", "https_proxy", "no_proxy", "ALL_PROXY", "all_proxy", "SSH_AUTH_SOCK", "GIT_SSH", "GIT_SSH_COMMAND",
    "GIT_SSL_CAINFO", "GIT_CONFIG_GLOBAL", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS",
];

/// A hub for others keeps no more than this, because nothing of whoever runs it is theirs.
const NEEDED: [&str; 8] = ["PATH", "HOME", "TMPDIR", "TZ", "LANG", "SSL_CERT_FILE", "SSL_CERT_DIR", "GIT_SSL_CAINFO"];

fn is_public(words: &[String]) -> bool {
    words.iter().step_by(2).any(|word| word == "--public")
}

fn is_kept(name: &str, is_public: bool) -> bool {
    name.starts_with("KNUJIA_") || if is_public { NEEDED.contains(&name) } else { KEPT.contains(&name) || PASSED_ON.contains(&name) }
}

/// Becomes the hub, in the same process. People keep passwords in their environment, and as long as a program
/// runs, everybody on this computer can read what it was started with, also a check behind its walls. So the
/// hub gets only what it needs.
fn begin(words: &[String]) -> Result<()> {
    let kept = std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(|name| is_kept(name, is_public(words))));
    Err(Command::new(std::env::current_exe()?).arg("serve").args(words).env_clear().envs(kept).env(CLEAN, "1").exec().into())
}

/// `knujia serve [--port number]`: is the hub, until somebody stops it. The first command that needs a hub on this
/// computer starts it, so nobody has to. Nobody else reaches it.
///
/// With `--public <address> --front <file>` it is a hub for others, who find it at that address: see
/// [`Server::publish`]. Nobody is let in there because of the computer that it runs on. With `--until <second>` it
/// ends when nothing happens, and at the latest then: see [`Server::lasts`]. A time and not how long, because it may begin
/// again on its own.
pub fn serve(words: &[String]) -> Result<()> {
    local::let_go();
    if std::env::var_os(CLEAN).is_none() {
        return begin(words);
    }
    let (mut host, mut port, mut public, mut front, mut lasts) = ("127.0.0.1", None, None, None, None);
    for pair in words.chunks(2) {
        match pair {
            [name, value] if name == "--host" => host = value,
            [name, value] if name == "--port" && let Ok(number) = value.parse() => port = Some(number),
            [name, value] if name == "--public" => public = Some(value),
            [name, value] if name == "--front" => front = Some(std::fs::read_to_string(value).map_err(|e| err!("bad_input", "{value} can't be read: {e}."))?),
            [name, value] if name == "--until" && let Ok(second) = value.parse::<u32>() => lasts = Some((UNIX_EPOCH + Duration::from_secs(second.into())).duration_since(SystemTime::now()).unwrap_or_default()),
            _ => fail!("bad_input", "serve takes --port <number>. A hub for others also takes --public <address>, --front <file with a secret>, --host <address> and --until <second since 1970>."),
        }
    }
    let public = match (public, front) {
        (Some(public), Some(front)) => Some((public, front)),
        (None, None) if host == "127.0.0.1" && lasts.is_none() => None,
        _ => return Err(err!("bad_input", "A hub that others reach needs --public and --front.").next("knujia serve --public https://hub.example.org --front <file>. The file has a long secret in it, and a proxy that speaks HTTPS sends that along as the header knujia-front. For only one other computer of yours, knujia login says how.")),
    };
    let home = local::home()?;
    local::private_dir(&home.join("hub"))?;
    // First the home, then the port: whoever finds the port taken knows by then whose hub that is.
    let server = Arc::new(Server::open(&home)?);
    if let Some((origin, front)) = &public {
        server.publish(origin, front.trim())?;
        // Only whoever has set it up can read this.
        if let Some(code) = server.hub.people.invite_first()? {
            log(&format!("nobody is here yet. The first person comes in with {origin}/join/{code}"));
        }
        // Whatever stands in front of it has to find it.
        port = port.or(Some(7420));
    }
    if let Some(time) = lasts {
        server.lasts(time);
    }
    // Without a number it is where it was the last time.
    let was = local::known_hub()?.filter(|_| port.is_none());
    let known = was.as_ref().and_then(|hub| hub.rsplit_once(':')?.1.parse::<u16>().ok());
    // Others on this computer may have a hub too, also one that begins at this moment. Only the folders of its own
    // projects have the address written down. If there are none, it can move.
    let first = port.or(known).unwrap_or(7420);
    let last = if port.is_none() && (known.is_none() || server.hub.projects()?.is_empty()) { first.saturating_add(99) } else { first };
    let listeners = (first..=last).find_map(|port| listen(host, port).ok()).map_or_else(|| listen(host, first), Ok)?;
    let port = listeners[0].local_addr()?.port().to_string();
    let address = format!("http://127.0.0.1:{port}");
    let (mut here, mut keeper) = (None, None);
    if public.is_none() {
        let was = was.unwrap_or(address.clone());
        let before = local::person_token(&was)?;
        let token = server.person(&user(), before.as_deref())?;
        if was != address || before.as_ref() != Some(&token) {
            local::save_moved(&was, &address, &token)?;
        }
        local::make_key()?;
        let all = keeper.insert(Arc::new(Keeper::start(home))).clone();
        here = Some(Box::new(move |command: &str, token: &str, id: &str, body: &[u8]| all.answer(command, token, id, body)) as Here);
    }
    // Whoever started it may have closed its ears since.
    _ = writeln!(std::io::stdout(), "The hub is at {address}");
    server.hub.kiwi.reach(GOOGLE, |to| Ok(Box::new(Line::to_others(to)?)));
    let site = knujia_site::router(server.hub.clone());
    let served = server.clone().run(listeners, With { site, here });
    // Checks are programs, and none may go on when this one is gone, or becomes the next hub.
    keeper.iter().for_each(|keeper| keeper.end());
    served?;
    if server.hub.goes_back() {
        drop(server);
        // The same process, so that whoever looks after it doesn't notice. If it can't, the next
        // command starts a hub.
        return begin(&[words, &["--port".into(), port]].concat());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_for_others_takes_nothing_of_whoever_runs_it_along() {
        let words = |all: &[&str]| all.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert!(is_public(&words(&["--port", "1", "--public", "https://hub.example"])) && !is_public(&words(&["--front", "--public"])));
        for (name, own, for_others) in [
            ("PATH", true, true), ("KNUJIA_HOME", true, true), ("SSH_AUTH_SOCK", true, false), ("GIT_SSH_COMMAND", true, false), ("ANTHROPIC_BASE_URL", false, false),
            ("HTTPS_PROXY", true, false), ("ANTHROPIC_API_KEY", false, false), ("VERCEL_OIDC_TOKEN", false, false),
        ] {
            assert_eq!((is_kept(name, false), is_kept(name, true)), (own, for_others), "{name}");
        }
    }
}
