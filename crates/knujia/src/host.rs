//! The way to a hub on this computer or on another.

use knujia_client::{Person, local};
use knujia_core::reply::{Reply, some};
use knujia_core::{Result, err, fail, reply};
use std::fs::OpenOptions;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, ExitStatus, Stdio};

pub fn stop() -> Result<Reply> {
    Ok(reply! { "hub": if local::stop()? { "stopped, and starts again when somebody needs it" } else { "wasn't running" } })
}

/// `knujia login <hub>`: from now on this person can use that hub from this computer. It asks for the code,
/// because everybody on a computer can read with what words a program was started. Without anything behind
/// it, it says what to type on another one.
pub fn login(words: &[String]) -> Result<Reply> {
    match words {
        [] => {
            let (hub, code) = (here()?, code()?);
            // Nobody else can reach a hub on this computer, but whoever may log in here can make a tunnel.
            let port = hub.rsplit(':').next().filter(|_| local::is_local(&hub));
            let tunnel = port.map(|port| format!("ssh -NL 7400:127.0.0.1:{port} <this computer>, in a terminal that stays open"));
            let address = if tunnel.is_some() { "http://localhost:7400" } else { &hub };
            Ok(reply! { "on_the_other_computer": tunnel.into_iter().chain([format!("knujia login {address}")]).collect::<Vec<_>>(), "the_code_it_asks_for": code, "good_for": "two minutes, once" })
        }
        [hub] => {
            let mut hub = hub.trim_end_matches('/').to_string();
            // Behind this number is only the hub that this computer may start. Any other is the end of a tunnel.
            if local::is_local(&hub) && local::known_hub()?.as_ref() != Some(&hub) {
                hub = hub.replacen("127.0.0.1", "localhost", 1);
            }
            if std::io::stdin().is_terminal() {
                eprint!("The code: ");
            }
            let mut code = String::new();
            std::io::stdin().lock().take(100).read_line(&mut code)?;
            let projects = Person::log_in(&hub, code.trim())?.projects()?;
            Ok(reply! { "hub": &hub, "projects": some(&projects, 20), "next": [format!("In an empty directory, knujia init <project> --hub {hub} brings one of them here.")] })
        }
        _ => Err(err!("bad_input", "It is knujia login <hub>, and then it asks for the code.").next("knujia login, without anything behind it, prints both where the person has access.")),
    }
}

/// `knujia logout`: for a computer that is lost.
pub fn logout() -> Result<Reply> {
    let count = Person::at(&here()?)?.sign_out_others()?;
    Ok(reply! { "signed_out": format!("{count} other computers and browsers, and the agents there"), "next": ["knujia login says how one of them comes in again."] })
}

/// The number that lets another device in.
pub fn code() -> Result<String> {
    Person::at(&here()?)?.code()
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
