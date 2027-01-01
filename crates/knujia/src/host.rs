//! The way to a hub on this computer or on another.

use crate::setup;
use knujia_client::{In, Person, local};
use knujia_core::reply::{Reply, some};
use knujia_core::wire::SignedOut;
use knujia_core::{Result, err, fail, reply};
use std::fs::OpenOptions;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, ExitStatus, Stdio};

pub fn stop() -> Result<Reply> {
    Ok(reply! { "hub": if local::stop()? { "stopped, and starts again when somebody needs it" } else { "wasn't running" } })
}

/// `knujia invite`: a link that lets one other person into the project here.
pub fn invite() -> Result<Reply> {
    let (_, config) = local::find(&std::env::current_dir()?)?.ok_or_else(|| err!("no_project", "This directory belongs to no project.").next("Call it in the folder of the project that somebody is invited to."))?;
    let link = Person::at(&config.hub)?.invite(&config.project)?;
    Ok(reply! { "link": link, "good_for": "one person, seven days", "next": ["Whoever gets it opens it in a browser, or gives it to their agent and says: join."] })
}

/// `knujia join <link> [username]`: takes an invitation, and has the project here a moment later.
pub fn join(words: &[String]) -> Result<Reply> {
    let bad = || err!("bad_input", "It is knujia join <link> <username>, with the link of an invitation.").next("Ask for the whole link. It looks like https://<hub>/join/<code>.");
    let (link, name) = match words {
        [link] => (link, None),
        [link, name] => (link, Some(name.clone())),
        _ => return Err(bad()),
    };
    let (hub, invitation) = link.trim_end_matches('/').split_once("/join/").ok_or_else(bad)?;
    // Afterwards the invitation is used up.
    setup::has_room()?;
    let mut name = name.unwrap_or_default();
    let mut is_asked = false;
    let come_in = loop {
        match Person::join(hub, invitation, name.trim()) {
            Err(error) if error.is("needs_name") && !std::io::stdin().is_terminal() => return Err(error.next(format!("Then: knujia join {link} <username>"))),
            Err(error) if error.is("needs_name") => is_asked = true,
            Err(error) if is_asked && (error.is("name_taken") || error.is("bad_name")) => eprintln!("{}", error.message),
            done => break done?,
        }
        eprint!("Your username, in small letters: ");
        name.clear();
        if std::io::stdin().lock().take(100).read_line(&mut name)? == 0 {
            fail!("needs_name", "Nobody said a username.");
        }
    };
    at_work(&come_in)
}

/// What somebody has who has just come in: the project they came for, or a list of them.
fn at_work(In { person, name, project }: &In) -> Result<Reply> {
    let hub = person.hub();
    // Whoever has got the line from somebody else sees here whose it was.
    let you = reply! { "this_computer_is": format!("{name}'s on {hub}") };
    if let Some(project) = project {
        return Ok(you.and(setup::have(person, project)?));
    }
    let projects = person.projects()?;
    let next = if projects.is_empty() { format!("In the folder of a project, knujia init --hub {hub} brings it there.") } else { format!("In an empty directory, knujia init <project> --hub {hub} brings one of them here. In the folder of a new one, knujia init --hub {hub} brings that there.") };
    Ok(you.and(reply! { "projects": some(projects, 20), "next": [next] }))
}

/// `knujia login <hub>`: from now on this person can use that hub from this computer. It asks for the code,
/// because everybody on a computer can read with what words a program was started. Without anything behind
/// it, it says what to type on another one.
pub fn login(words: &[String]) -> Result<Reply> {
    match words {
        [] => {
            let hub = here()?;
            if let Some(line) = line(&hub)? {
                return Ok(reply! { "on_the_other_computer": [line], "good_for": "ten minutes, once" });
            }
            let code = Person::at(&hub)?.code()?;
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
            setup::has_room()?;
            let mut code = String::new();
            std::io::stdin().lock().take(100).read_line(&mut code)?;
            at_work(&Person::log_in(&hub, code.trim())?)
        }
        _ => Err(err!("bad_input", "It is knujia login <hub>, and then it asks for the code.").next("knujia login, without anything behind it, prints both where the person has access.")),
    }
}

/// `knujia logout`: for a computer that is lost.
pub fn logout() -> Result<Reply> {
    let hub = here()?;
    let SignedOut { signed_out, left, came } = Person::at(&hub)?.sign_out_others()?;
    let mut next = vec!["knujia login says how one of them comes in again.".to_string()];
    if !local::is_local(&hub) {
        next.push(format!("New passkeys are gone as well, and so are open invitations. {hub}/account says what is left. All of it counts now. Only if the hub's own computer fails in the next two minutes, do it again."));
    }
    if left > 0 {
        next.insert(0, format!("What was here before this computer stays ({left}): the account has no passkey yet that could show who is right. On the one with which the person first came in, they type knujia logout as well."));
    }
    for project in came.chunk_by(|a, b| a.project == b.project) {
        let who: Vec<_> = project.iter().map(|one| &one.person[..]).collect();
        next.insert(0, format!("By an invitation from what is out now came into {}: {}. Ask the person whether they have invited them. Whoever doesn't belong there is sent away by the person at {hub}/{0}/team.", project[0].project, who.join(", ")));
    }
    Ok(reply! { "signed_out": format!("{signed_out} other computers and browsers, and the agents there"), "next": next })
}

/// The line that lets another computer in, if the hub is one that everybody reaches.
fn line(hub: &str) -> Result<Option<String>> {
    match Person::at(hub)?.line() {
        Err(error) if error.is("only_here") => Ok(None),
        line => line.map(Some),
    }
}

/// How another device of this person comes in, for them to read.
pub fn another() -> Result<String> {
    let hub = here()?;
    Ok(match line(&hub)? {
        Some(line) => format!("This line, typed there within ten minutes, lets another computer in: {line}"),
        None => format!("Another computer or a phone asks for this number within two minutes: {}", Person::at(&hub)?.code()?),
    })
}

/// What they have to hear about their account.
pub fn asked() -> Result<Option<String>> {
    let hub = here()?;
    if local::is_local(&hub) { Ok(None) } else { Person::at(&hub)?.asked() }
}

fn here() -> Result<String> {
    local::find(&std::env::current_dir()?)?.map_or_else(local::own_hub, |(_, config)| Ok(config.hub))
}

/// Shows the person the website, without asking who they are. Gives the link if there is no browser,
/// or it isn't wanted. It lets in whoever has it, but only once and for two minutes. With an address it is about that
/// hub, wherever this is typed.
pub fn open(words: &[String]) -> Result<Option<String>> {
    let only_print = words.iter().any(|word| word == "--print");
    let hub = words.iter().find(|word| !word.starts_with('-')).map_or_else(here, |hub| Ok(hub.trim_end_matches('/').into()))?;
    let link = Person::at(&hub)?.link()?;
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
