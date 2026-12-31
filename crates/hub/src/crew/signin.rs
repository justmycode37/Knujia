//! What a program behind walls gets of the person's sign-in for it: what lets it in for some time,
//! and never what renews that. So nothing has to come back out of the walls.
//!
//! When it runs out, the person's own program renews it, outside of the walls, in the way it always
//! does. All that needs is a question.

use super::Host;
use super::ending::{Ending, Said};
use super::programs::Program;
use knujia_core::Result;
use knujia_core::time::{Millis, now};
use parking_lot::Mutex;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, CWD, Mode, OFlags, openat, renameat, unlinkat};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Lets a program in until its time is over.
#[derive(Clone)]
pub struct Pass {
    text: String,
    until: Millis,
    /// Where the program looks for it, in its home. Otherwise it is in a variable.
    file: Option<&'static str>,
}

/// Where a program finds what lets it in, or did in an earlier version of ours.
const FILES: [&str; 3] = [CLAUDE, CODEX, ".gemini/antigravity-cli/antigravity-oauth-token"];
const CLAUDE: &str = ".claude/.credentials.json";
const CODEX: &str = ".codex/auth.json";

/// No sign-in is longer.
const LIMIT: u64 = 1 << 20;
/// The programs renew what is good for less than five minutes, and leave everything else as it is.
const TOO_SHORT: Millis = 4 * 60_000;
/// Whoever is refused again so soon isn't helped by a new pass. And what couldn't be renewed isn't
/// tried again for each agent.
const AGAIN: Millis = 10 * 60_000;
const SOON: Millis = 60_000;

/// What the person's sign-in gives a program. Nothing, if there is none, or if it could only be had
/// with what renews it. The program itself may still know a way.
pub fn read(program: &Program, host: &dyn Host) -> Option<Pass> {
    if program.has_key() {
        return None;
    }
    match program.name {
        "claude" => claude(&keychain(host).or_else(|| file(host, CLAUDE))?),
        "codex" => codex(&file(host, CODEX)?),
        // It has nothing for a while only.
        _ => None,
    }
}

/// A file in the person's home.
pub fn file(host: &dyn Host, name: &str) -> Option<String> {
    let mut text = String::new();
    File::open(host.person().join(name)).ok()?.take(LIMIT).read_to_string(&mut text).ok()?;
    Some(text)
}

/// On a Mac, Claude Code keeps it among the person's other keys. It is only asked for this one.
fn keychain(host: &dyn Host) -> Option<String> {
    let mut command = Command::new(host.find("security")?);
    command.args(["find-generic-password", "-w", "-s", "Claude Code-credentials"]);
    if let Ok(user) = std::env::var("USER") {
        command.args(["-a", &user]);
    }
    // It may ask the person to unlock their keys, who isn't there.
    let (went_well, said) = ask(command, Duration::from_secs(30))?;
    went_well.then_some(said)
}

fn claude(text: &str) -> Option<Pass> {
    let all: Value = serde_json::from_str(text).ok()?;
    let own = &all["claudeAiOauth"];
    Some(Pass { text: own["accessToken"].as_str().filter(|token| !token.is_empty() && !token.contains('\0'))?.into(), until: own["expiresAt"].as_i64().unwrap_or(Millis::MAX), file: None })
}

fn codex(text: &str) -> Option<Pass> {
    let all: Value = serde_json::from_str(text).ok()?;
    let own = &all["tokens"];
    let token = own["access_token"].as_str().filter(|token| !token.is_empty())?;
    // It doesn't read the file if a field is missing.
    let tokens = json!({ "id_token": own["id_token"], "access_token": token, "account_id": own["account_id"], "refresh_token": "" });
    let text = json!({ "auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": tokens, "last_refresh": all["last_refresh"] }).to_string();
    Some(Pass { text, until: expires(token).unwrap_or(Millis::MAX), file: Some(CODEX) })
}

/// When a token of the kind that says so itself runs out: three texts in base64 with dots between
/// them, and the second is JSON.
fn expires(token: &str) -> Option<Millis> {
    let mut bytes = vec![];
    let (mut bits, mut count) = (0u32, 0);
    for c in token.split('.').nth(1)?.bytes() {
        let six = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".iter().position(|known| *known == c)?;
        (bits, count) = (bits << 6 | six as u32, count + 6);
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    serde_json::from_slice::<Value>(&bytes).ok()?["exp"].as_i64()?.checked_mul(1000)
}

/// Gives a program its pass, and takes away what an earlier start has left. `home` is below `dir`,
/// the directory of its agent.
pub fn hand_over(command: &mut Command, dir: &Path, home: &str, pass: Option<&Pass>) -> Result<()> {
    for name in FILES {
        if let Ok((at, name)) = below(dir, &Path::new(home).join(name), false) {
            _ = unlinkat(at, &*name, AtFlags::empty());
        }
    }
    let Some(pass) = pass else { return Ok(()) };
    let Some(file) = pass.file else {
        command.env("CLAUDE_CODE_OAUTH_TOKEN", &pass.text);
        return Ok(());
    };
    put(dir, &Path::new(home).join(file), &pass.text)
}

/// Writes a file into the directory of an agent, in one step.
pub fn put(dir: &Path, name: &Path, text: &str) -> Result<()> {
    let (at, name) = below(dir, name, true)?;
    let new = format!(".{}.knujia", name.display());
    _ = unlinkat(&at, &*new, AtFlags::empty());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    File::from(openat(&at, &*new, flags, Mode::RUSR | Mode::WUSR)?).write_all(text.as_bytes())?;
    Ok(renameat(&at, &*new, &at, &*name)?)
}

/// Opens the directory that a file is in without following any link: the agent could have made one
/// that leads out of its directory.
fn below(dir: &Path, name: &Path, make: bool) -> Result<(OwnedFd, PathBuf)> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut at = openat(CWD, dir, flags, Mode::empty())?;
    for part in name.parent().into_iter().flatten() {
        if make {
            _ = rustix::fs::mkdirat(&at, part, Mode::RWXU);
        }
        at = openat(&at, part, flags, Mode::empty())?;
    }
    Ok((at, name.file_name().unwrap_or_default().into()))
}

/// Whether a program can start.
pub enum Access {
    Now(Option<Pass>),
    /// Its pass is being renewed.
    Soon,
    /// It couldn't be renewed.
    Not(Ending),
}

#[derive(Default)]
struct Known {
    is_renewed: bool,
    failed: Option<(Ending, Millis)>,
    /// The last pass that was refused.
    refused: Option<(String, Millis)>,
}

/// For each person and program, because all projects of a hub share them.
static KNOWN: Mutex<BTreeMap<(PathBuf, &'static str), Known>> = Mutex::new(BTreeMap::new());

fn known<T>(person: PathBuf, program: &Program, look: impl FnOnce(&mut Known) -> T) -> T {
    look(KNOWN.lock().entry((person, program.name)).or_default())
}

/// A pass that is good for now. If there is none any more it is renewed, which takes some seconds,
/// so nobody waits here.
pub fn access(program: &'static Program, path: &Path, host: &Arc<dyn Host>) -> Access {
    let is_good = |pass: &Pass, known: &Known| pass.until > now() + TOO_SHORT && known.refused.as_ref().is_none_or(|(text, _)| *text != pass.text);
    known(host.person(), program, |known| {
        // Until that is over, there may be nothing where the pass was. So nobody looks before it is.
        if known.is_renewed {
            return Access::Soon;
        }
        let Some(pass) = read(program, &**host) else { return Access::Now(None) };
        if is_good(&pass, known) {
            return Access::Now(Some(pass));
        }
        if let Some((ending, _)) = known.failed.as_ref().filter(|(_, at)| *at > now() - SOON) {
            return Access::Not(ending.clone());
        }
        known.is_renewed = true;
        let (path, host, ran_out) = (path.to_path_buf(), host.clone(), pass.until <= now() + TOO_SHORT);
        std::thread::spawn(move || {
            let begun = Instant::now();
            let ending = renew(program, &path);
            let new = read(program, &*host);
            self::known(host.person(), program, |known| {
                known.is_renewed = false;
                let failed = !new.is_some_and(|pass| is_good(&pass, known));
                known.failed = failed.then(|| (if ending == Ending::Fine { Ending::SignedOut } else { ending }, now()));
                eprintln!("{}", report(program, ran_out, begun.elapsed(), known.failed.as_ref().map(|(ending, _)| ending)));
            });
        });
        Access::Soon
    })
}

/// How a renewal went, for the log. What the program said stays out of it: nobody knows what is in there.
fn report(program: &Program, ran_out: bool, took: Duration, failed: Option<&Ending>) -> String {
    let how = match failed {
        None => "it was renewed".into(),
        Some(Ending::Broken(_) | Ending::NoModel(_)) => "it wasn't renewed, because the program failed".into(),
        Some(ending) => format!("it wasn't renewed ({ending:?})"),
    };
    format!("The sign-in for {} {}: after {:.1} s {how}.", program.product, if ran_out { "ran out" } else { "was refused" }, took.as_secs_f32())
}

/// Notes that a pass was refused. Says whether a new one may help.
pub fn refuse(program: &Program, host: &dyn Host, pass: &Pass) -> bool {
    known(host.person(), program, |known| {
        if known.refused.as_ref().is_some_and(|(text, _)| *text == pass.text) {
            return true;
        }
        let last = known.refused.replace((pass.text.clone(), now()));
        last.is_none_or(|(_, at)| at < now() - AGAIN)
    })
}

/// Has the person's own program renew its sign-in.
fn renew(program: &Program, path: &Path) -> Ending {
    let dir = std::env::temp_dir().join(format!("knujia-asks-{}-{}-{}", program.name, std::process::id(), now()));
    _ = std::fs::create_dir(&dir);
    let mut command = Command::new(path);
    command.args(program.question).current_dir(&dir);
    let answer = ask(command, Duration::from_secs(120));
    _ = std::fs::remove_dir_all(dir);
    let Some((went_well, said)) = answer else { return Ending::Unreachable };
    let mut all = Said::default();
    said.lines().for_each(|line| all.hear(line));
    all.ending(went_well)
}

/// What a program of the person says outside of the walls, and whether it went well. `None` if it
/// takes too long.
fn ask(mut command: Command, limit: Duration) -> Option<(bool, String)> {
    let (read, write) = std::io::pipe().ok()?;
    let mut asked = command.stdin(Stdio::null()).stdout(write.try_clone().ok()?).stderr(write).process_group(0).spawn().ok()?;
    // It holds the other end of the pipe.
    drop(command);
    let (say, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = vec![];
        _ = read.take(LIMIT).read_to_end(&mut text);
        _ = say.send(String::from_utf8_lossy(&text).into_owned());
    });
    let begun = Instant::now();
    while begun.elapsed() < limit {
        if let Ok(Some(status)) = asked.try_wait() {
            // Something that it has left running may still hold the pipe.
            return Some((status.success(), said.recv_timeout(Duration::from_secs(5)).unwrap_or_default()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    _ = rustix::process::Pid::from_raw(asked.id() as i32).map(|group| rustix::process::kill_process_group(group, rustix::process::Signal::KILL));
    _ = asked.wait();
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// Says that it runs out in the year 2100.
    const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.eyJleHAiOjQxMDI0NDQ4MDB9.c2ln";

    #[test]
    fn a_pass_has_nothing_that_renews_it_or_never_runs_out() {
        let theirs = json!({ "auth_mode": "chatgpt", "OPENAI_API_KEY": "KEEP", "last_refresh": "x", "new": "KEEP", "tokens": { "id_token": "id", "access_token": TOKEN, "refresh_token": "KEEP", "account_id": "a" } });
        let pass = codex(&theirs.to_string()).unwrap();
        assert!(pass.text.contains(TOKEN) && !pass.text.contains("KEEP"), "{}", pass.text);
        assert_eq!(serde_json::from_str::<Value>(&pass.text).unwrap()["tokens"]["refresh_token"], "");
        assert_eq!(pass.until, 4_102_444_800_000);
        let pass = claude(r#"{"claudeAiOauth":{"accessToken":"a","refreshToken":"KEEP","expiresAt":5},"mcpOAuth":"KEEP"}"#).unwrap();
        assert_eq!((&*pass.text, pass.until), ("a", 5));
    }

    #[test]
    fn whatever_else_a_sign_in_is_lets_nobody_in() {
        for text in ["", "{", "[]", "null", r#"{"tokens":null,"claudeAiOauth":7,"OPENAI_API_KEY":"KEEP"}"#, r#"{"tokens":{"access_token":""},"claudeAiOauth":{"accessToken":""}}"#] {
            assert!(claude(text).is_none() && codex(text).is_none(), "{text}");
        }
        for token in ["", "a", "a.b.c", "a.ü.c", "..", "a.eyJleHAiOiJ4In0.c", "a.eyJleHAiOjkyMjMzNzIwMzY4NTQ3NzU4MDd9.c"] {
            assert_eq!(expires(token), None, "{token}");
        }
    }

    #[test]
    fn an_old_copy_goes_and_no_link_leads_a_pass_out_of_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let (dir, out) = (root.path().join("agent"), root.path().join("out"));
        let pass = Pass { text: "pass".into(), until: 0, file: Some(CODEX) };
        let give = |pass: Option<&Pass>| hand_over(&mut Command::new("x"), &dir, "home", pass);
        for dir in [&dir, &out] {
            fs::create_dir(dir).unwrap();
        }
        give(None).unwrap();
        assert!(!dir.join("home").exists());
        fs::create_dir_all(dir.join("home/.claude")).unwrap();
        fs::write(dir.join("home").join(CLAUDE), "old").unwrap();
        give(Some(&pass)).unwrap();
        assert!(!dir.join("home").join(CLAUDE).exists());
        let own = dir.join("home").join(CODEX);
        assert_eq!(fs::read_to_string(&own).unwrap(), "pass");
        assert_eq!(fs::metadata(&own).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(out.join("auth.json"), "theirs").unwrap();
        for (link, to) in [("home/.codex/auth.json", out.join("auth.json")), ("home/.codex", out.clone()), ("home", root.path().into())] {
            fs::remove_dir_all(dir.join("home")).unwrap();
            fs::create_dir_all(dir.join(link).parent().unwrap()).unwrap();
            symlink(to, dir.join(link)).unwrap();
            _ = give(Some(&pass));
            assert_eq!(fs::read_to_string(out.join("auth.json")).unwrap(), "theirs", "{link}");
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "{link}");
            if link.starts_with("home/") {
                continue;
            }
            fs::remove_file(dir.join(link)).unwrap();
        }
    }

    #[test]
    fn whoever_takes_too_long_is_ended() {
        let mut slow = Command::new("/bin/sh");
        slow.args(["-c", "sleep 1000 & sleep 1000"]);
        assert!(ask(slow, Duration::from_millis(50)).is_none());
        let mut quick = Command::new("/bin/sh");
        quick.args(["-c", "echo yes; exit 3"]);
        assert_eq!(ask(quick, Duration::from_secs(60)), Some((false, "yes\n".into())));
    }

    #[test]
    fn the_log_says_how_a_renewal_went_and_never_what_the_program_said() {
        let claude = super::super::programs::find("claude").unwrap();
        let says = |ran_out, failed: Option<Ending>| report(claude, ran_out, Duration::from_millis(3440), failed.as_ref());
        assert_eq!(says(true, None), "The sign-in for Claude Code ran out: after 3.4 s it was renewed.");
        assert_eq!(says(false, Some(Ending::SignedOut)), "The sign-in for Claude Code was refused: after 3.4 s it wasn't renewed (SignedOut).");
        assert_eq!(says(true, Some(Ending::Broken("a-token".into()))), "The sign-in for Claude Code ran out: after 3.4 s it wasn't renewed, because the program failed.");
    }
}
