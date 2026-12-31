//! The programs that agents run in, and how each is started without a person in front of it.
//!
//! Nobody sits next to them, so what they can reach is all behind one wall, ours: the program, its
//! tools, its hooks and whatever the project's settings make it run. It has a home of its own, in
//! the directory of its agent. Of the person's home it sees the tools, and gets a copy of its
//! sign-in ([`signin`]). Its own rules and sandboxes are off: they would be second ones, and each
//! has another idea of what to guard.

use super::signin::{self, Keychain};
use knujia_checks::Walls;
use knujia_core::Result;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Program {
    /// Its command.
    pub name: &'static str,
    /// What people call who is in it.
    pub title: &'static str,
    /// Its name in full, for whoever has to open it.
    pub product: &'static str,
    /// What else somebody may ask for.
    also: &'static [&'static str],
    /// Says with its exit code whether it is signed in, without costing anything.
    signed_in: &'static [&'static str],
    /// The file with its sign-in, in a person's home.
    sign_in: &'static str,
    /// How the variables begin that people sign it in with.
    variables: &'static [&'static str],
    words: fn(&Launch) -> Vec<String>,
}

/// One start of a program.
pub struct Launch<'a> {
    pub model: &'a str,
    /// The conversation to go on with, or empty.
    pub session: &'a str,
    pub prompt: &'a str,
    /// How the shell starts Knujia.
    pub knujia: &'a str,
}

/// Where a program works.
pub struct Place {
    /// The home of the person.
    pub person: PathBuf,
    /// The directory of its agent.
    pub dir: PathBuf,
    /// The directory that `knujia` is in.
    pub bin: PathBuf,
    pub walls: Walls,
}

/// The home of a program, in the directory of its agent.
const HOME: &str = ".knujia/home";

/// A program that is ready to be started. What stands in for the keychain has to stay as long as it runs.
pub struct Ready {
    pub command: Command,
    pub keychain: Option<Keychain>,
}

/// The hub brings in those further up first.
pub static PROGRAMS: &[Program] = &[
    Program { name: "claude", title: "Claude", product: "Claude Code", also: &["anthropic"], signed_in: &["auth", "status"], sign_in: ".claude/.credentials.json", variables: &["ANTHROPIC_", "CLAUDE_CODE_OAUTH_TOKEN"], words: claude },
    Program { name: "codex", title: "GPT", product: "Codex", also: &["gpt", "openai"], signed_in: &["login", "status"], sign_in: ".codex/auth.json", variables: &["OPENAI_", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"], words: codex },
    Program { name: "agy", title: "Gemini", product: "Antigravity", also: &["gemini", "antigravity", "google"], signed_in: &["usage", "--json"], sign_in: ".gemini/antigravity-cli/antigravity-oauth-token", variables: &["GEMINI_API_KEY", "GOOGLE_API_KEY"], words: antigravity },
];

pub fn find(name: &str) -> Option<&'static Program> {
    let name = name.to_lowercase();
    PROGRAMS.iter().find(|p| p.name == name || p.title.to_lowercase() == name || p.also.contains(&&*name))
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

fn claude(l: &Launch) -> Vec<String> {
    let hook = json!([{ "hooks": [{ "type": "command", "command": format!("{} hook", l.knujia), "timeout": 5 }] }]);
    let settings = json!({
        "hooks": { "SessionStart": hook, "PreToolUse": hook, "PostToolUse": hook, "Stop": hook, "SubagentStop": hook },
    });
    let server = json!({ "mcpServers": { "knujia": { "command": "/bin/sh", "args": ["-c", format!("{} mcp", l.knujia)] } } });
    let mut all = words(&["-p", l.prompt, "--output-format", "stream-json", "--verbose", "--permission-mode", "bypassPermissions", "--permission-prompts", "none"]);
    // Agents in the cloud and messages to the person's phone go past the walls.
    all.extend(words(&["--disallowedTools", "RemoteTrigger,PushNotification,SavePlugin"]));
    all.extend(words(&["--setting-sources", "user", "--strict-mcp-config", "--mcp-config", &server.to_string(), "--settings", &settings.to_string()]));
    if !l.model.is_empty() {
        all.extend(words(&["--model", l.model]));
    }
    if !l.session.is_empty() {
        all.extend(words(&["--resume", l.session]));
    }
    all
}

fn codex(l: &Launch) -> Vec<String> {
    // JSON texts are valid TOML, objects aren't.
    let text = |text: &str| json!(text).to_string();
    let mut settings = vec![
        "mcp_servers.knujia.command=\"/bin/sh\"".to_string(),
        format!("mcp_servers.knujia.args=[\"-c\",{}]", text(&format!("{} mcp", l.knujia))),
        "mcp_servers.knujia.tool_timeout_sec=300".into(),
        "mcp_servers.knujia.default_tools_approval_mode=\"approve\"".into(),
    ];
    let hook = format!("[{{hooks=[{{type=\"command\",command={},timeout=5}}]}}]", text(&format!("{} hook", l.knujia)));
    settings.extend(["SessionStart", "PreToolUse", "PostToolUse", "Stop"].map(|event| format!("hooks.{event}={hook}")));
    let mut all = words(if l.session.is_empty() { &["exec"] } else { &["exec", "resume"] });
    // All of that is dangerous only without walls.
    all.extend(words(&["--json", "--skip-git-repo-check", "--dangerously-bypass-hook-trust", "--dangerously-bypass-approvals-and-sandbox"]));
    // What the person has connected to their account, or lets it do on their screen, is for them.
    ["apps", "plugins", "browser_use", "browser_use_external", "computer_use"].iter().for_each(|feature| all.extend(words(&["--disable", feature])));
    settings.into_iter().for_each(|setting| all.extend(["-c".into(), setting]));
    if !l.model.is_empty() {
        all.extend(words(&["--model", l.model]));
    }
    if !l.session.is_empty() {
        all.push(l.session.into());
    }
    all.push(l.prompt.into());
    all
}

/// The only one that takes Knujia from the project alone, where `knujia connect` puts it. A server
/// that it shares with others would be outside of the walls.
fn antigravity(l: &Launch) -> Vec<String> {
    let mut all = words(&["--print", l.prompt, "--output-format", "json", "--no-server", "--dangerously-skip-permissions"]);
    if !l.model.is_empty() {
        all.extend(words(&["--model", l.model]));
    }
    if !l.session.is_empty() {
        all.extend(words(&["--conversation", l.session]));
    }
    all
}

impl Program {
    pub fn start(&self, path: &Path, launch: &Launch, place: &Place) -> Result<Ready> {
        // A computer that falls asleep because nobody touches it would do nothing all night.
        let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/caffeinate" } else { "/usr/bin/env" });
        if cfg!(target_os = "macos") {
            command.arg("-i");
        }
        let mut ready = self.settle_in(command, path, place)?;
        ready.command.args((self.words)(launch));
        Ok(ready)
    }

    /// Gives it a home, its sign-in and the walls. `command` is what starts it.
    fn settle_in(&self, mut command: Command, path: &Path, place: &Place) -> Result<Ready> {
        let (home, tmp) = (place.dir.join(HOME), place.dir.join(".knujia/tmp"));
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(&tmp)?;
        knujia_checks::lay_out(&home, &place.person);
        self.share_sign_in(place);
        let keychain = if cfg!(target_os = "macos") && self.name == "claude" { Some(Keychain::open("/usr/bin/security".into())?) } else { None };
        let mut walls = Walls { no_sockets: true, ..place.walls.clone() };
        walls.own.extend(keychain.iter().map(|keychain| keychain.dir.clone()));
        walls.open.extend(knujia_checks::tools(&place.person));
        let real = path.canonicalize()?;
        // One that npm has installed is in several packages next to each other.
        walls.open.push(real.ancestors().filter(|dir| dir.ends_with("node_modules")).last().unwrap_or(&real).into());
        knujia_checks::confine(&mut command, &walls);
        command.arg(path);
        knujia_checks::live_in(&mut command, &home, &tmp);
        let is_for_it = |name: &std::ffi::OsString| name.to_str().is_some_and(|name| self.variables.iter().any(|start| name.starts_with(start)));
        command.envs(std::env::vars_os().filter(|(name, _)| is_for_it(name)));
        // It would put them where all users have theirs, and renew itself in this home.
        command.env("CLAUDE_CODE_TMPDIR", &tmp).env("DISABLE_AUTOUPDATER", "1");
        // So that agents can run knujia themselves, such as for its guides.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = keychain.iter().map(|keychain| keychain.dir.clone()).chain(std::env::split_paths(&path)).chain([place.bin.clone()]);
        command.env("PATH", std::env::join_paths(dirs).unwrap_or(path));
        Ok(Ready { command, keychain })
    }

    /// Gives a sign-in that was renewed on one side of the walls to the other.
    pub fn share_sign_in(&self, place: &Place) {
        // It works without, only one of them may have to sign in again.
        _ = signin::share(&place.person, &place.dir, HOME, self.sign_in);
    }

    /// Whether it can work here: somebody is signed in, and it gets along behind the walls. Takes
    /// up to a few seconds.
    pub fn readiness(&self, path: &Path, place: &Place) -> Readiness {
        let inside = self.settle_in(Command::new("/usr/bin/env"), path, place);
        let is_in = knujia_checks::holds() && inside.is_ok_and(|mut ready| self.answers(ready.command.current_dir(&place.dir)));
        self.share_sign_in(place);
        if is_in {
            Readiness::Ready
        } else if self.answers(&mut Command::new(path)) {
            Readiness::Exposed
        } else {
            Readiness::SignedOut
        }
    }

    fn answers(&self, command: &mut Command) -> bool {
        let Ok(mut asked) = command.args(self.signed_in).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(20) {
            match asked.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        _ = asked.kill();
        _ = asked.wait();
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Readiness {
    Ready,
    SignedOut,
    /// It is signed in, but only works if it can also read what is none of its business.
    Exposed,
}

/// Where a command is.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Where some of them install themselves, whether a shell knows it or not.
    let own = std::env::home_dir().unwrap_or_default().join(".local/bin");
    std::env::split_paths(&path).chain([own]).map(|dir| dir.join(name)).find(|file| file.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_found_by_every_name() {
        for (name, program) in [("claude", "claude"), ("Claude", "claude"), ("GPT", "codex"), ("codex", "codex"), ("gemini", "agy"), ("Antigravity", "agy")] {
            assert_eq!(find(name).map(|p| p.name), Some(program));
        }
        assert!(find("").is_none() && find("bob").is_none());
    }
}
