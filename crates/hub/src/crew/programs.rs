//! The programs that agents run in, and how each is started without a person in front of it.
//!
//! Nobody sits next to them, so what they can reach is all behind one wall, ours: the program, its
//! tools, its hooks and whatever the project's settings make it run. It has a home of its own, in
//! the directory of its agent. Of the person's home it sees the tools, and of their sign-in it gets
//! what is good for a while ([`signin`]). Its own rules and sandboxes are off: they would be second ones, and each
//! has another idea of what to guard.

use super::signin::{self, Pass};
use knujia_checks::Walls;
use knujia_core::Result;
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
    /// What makes it renew its sign-in, if that is needed: a question that costs next to nothing, to
    /// a model without tools.
    pub question: &'static [&'static str],
    /// The variables that people sign it in with.
    variables: &'static [&'static str],
    words: fn(&Launch) -> Vec<String>,
}

/// One start of a program.
pub struct Launch<'a> {
    pub model: &'a str,
    /// The conversation to go on with, or empty.
    pub session: &'a str,
    pub prompt: &'a str,
    /// [`super::Host::settings`]
    pub settings: &'a [String],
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
    pub pass: Option<Pass>,
}

/// The home of a program, in the directory of its agent.
const HOME: &str = ".knujia/home";

const ASK_CLAUDE: &[&str] = &["-p", "Say ok.", "--output-format", "json", "--model", "haiku", "--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"];
const ASK_CODEX: &[&str] = &[
    "exec", "--json", "--model", "gpt-6-luna", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check", "--sandbox", "read-only", "--disable", "shell_tool", "--disable", "unified_exec",
    "--disable", "apps", "--disable", "plugins", "--disable", "browser_use", "--disable", "computer_use", "Say ok.",
];

/// The hub brings in those further up first.
pub static PROGRAMS: &[Program] = &[
    Program { name: "claude", title: "Claude", product: "Claude Code", also: &["anthropic"], signed_in: &["auth", "status"], question: ASK_CLAUDE, variables: &["ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"], words: claude },
    Program { name: "codex", title: "GPT", product: "Codex", also: &["gpt", "openai"], signed_in: &["login", "status"], question: ASK_CODEX, variables: &["CODEX_API_KEY", "CODEX_ACCESS_TOKEN"], words: codex },
    Program { name: "agy", title: "Gemini", product: "Antigravity", also: &["gemini", "antigravity", "google"], signed_in: &["usage", "--json"], question: &[], variables: &[], words: antigravity },
];

pub fn find(name: &str) -> Option<&'static Program> {
    let name = name.to_lowercase();
    PROGRAMS.iter().find(|p| p.name == name || p.title.to_lowercase() == name || p.also.contains(&&*name))
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

fn claude(l: &Launch) -> Vec<String> {
    let mut all = words(&["-p", l.prompt, "--output-format", "stream-json", "--verbose", "--permission-mode", "bypassPermissions", "--permission-prompts", "none"]);
    // Agents in the cloud and messages to the person's phone go past the walls.
    all.extend(words(&["--disallowedTools", "RemoteTrigger,PushNotification,SavePlugin"]));
    all.extend(words(&["--setting-sources", "user", "--strict-mcp-config"]));
    if let [servers, settings] = l.settings {
        all.extend(words(&["--mcp-config", servers, "--settings", settings]));
    }
    if !l.model.is_empty() {
        all.extend(words(&["--model", l.model]));
    }
    if !l.session.is_empty() {
        all.extend(words(&["--resume", l.session]));
    }
    all
}

fn codex(l: &Launch) -> Vec<String> {
    let mut all = words(if l.session.is_empty() { &["exec"] } else { &["exec", "resume"] });
    // All of that is dangerous only without walls.
    all.extend(words(&["--json", "--skip-git-repo-check", "--dangerously-bypass-hook-trust", "--dangerously-bypass-approvals-and-sandbox"]));
    // What the person has connected to their account, or lets it do on their screen, is for them.
    ["apps", "plugins", "browser_use", "browser_use_external", "computer_use"].iter().for_each(|feature| all.extend(words(&["--disable", feature])));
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
    pub fn start(&self, path: &Path, launch: &Launch, place: &Place) -> Result<Command> {
        // A computer that falls asleep because nobody touches it would do nothing all night.
        let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/caffeinate" } else { "/usr/bin/env" });
        if cfg!(target_os = "macos") {
            command.arg("-i");
        }
        let mut command = self.settle_in(command, path, place)?;
        command.args((self.words)(launch));
        // It has no word for all of its settings.
        if let ("codex", [settings]) = (self.name, launch.settings) {
            signin::put(&place.dir, &Path::new(HOME).join(".codex/config.toml"), settings)?;
        }
        Ok(command)
    }

    /// Gives it a home, its sign-in and the walls. `command` is what starts it.
    fn settle_in(&self, mut command: Command, path: &Path, place: &Place) -> Result<Command> {
        let (home, tmp) = (place.dir.join(HOME), place.dir.join(".knujia/tmp"));
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(&tmp)?;
        knujia_checks::lay_out(&home, &place.person);
        let mut walls = Walls { no_sockets: true, ..place.walls.clone() };
        walls.open.extend(knujia_checks::tools(&place.person));
        let real = path.canonicalize()?;
        // One that npm has installed is in several packages next to each other.
        walls.open.push(real.ancestors().filter(|dir| dir.ends_with("node_modules")).last().unwrap_or(&real).into());
        knujia_checks::confine(&mut command, &walls);
        command.arg(path);
        knujia_checks::live_in(&mut command, &home, &tmp);
        command.envs(self.variables.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
        signin::hand_over(&mut command, &place.dir, HOME, place.pass.as_ref())?;
        // It would put them where all users have theirs, and renew itself in this home.
        command.env("CLAUDE_CODE_TMPDIR", &tmp).env("DISABLE_AUTOUPDATER", "1");
        // So that agents can run knujia themselves, such as for its guides.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path).chain([place.bin.clone()]);
        command.env("PATH", std::env::join_paths(dirs).unwrap_or(path));
        Ok(command)
    }

    /// The person signs it in with a variable, which is all it takes.
    pub fn has_key(&self) -> bool {
        self.variables.iter().any(|name| !name.ends_with("_URL") && std::env::var_os(name).is_some_and(|key| !key.is_empty()))
    }

    /// Whether it can work here: somebody is signed in, and it gets along behind the walls. Takes
    /// up to a few seconds.
    pub fn readiness(&self, path: &Path, place: &Place) -> Readiness {
        let inside = self.settle_in(Command::new("/usr/bin/env"), path, place);
        let inside = match inside {
            Ok(mut command) if knujia_checks::holds() => self.answers(command.current_dir(&place.dir)),
            _ => Some(false),
        };
        match (inside, || self.answers(&mut Command::new(path))) {
            (Some(true), _) => Readiness::Ready,
            (None, _) => Readiness::Silent,
            (Some(false), outside) => outside().map_or(Readiness::Silent, |is_in| if is_in { Readiness::Exposed } else { Readiness::SignedOut }),
        }
    }

    /// None if it says nothing, as on a computer that is too busy. That isn't a no.
    fn answers(&self, command: &mut Command) -> Option<bool> {
        let Ok(mut asked) = command.args(self.signed_in).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return None };
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(20) {
            match asked.try_wait() {
                Ok(Some(status)) => return Some(status.success()),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        _ = asked.kill();
        _ = asked.wait();
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Readiness {
    Ready,
    SignedOut,
    /// It didn't answer in time.
    Silent,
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
