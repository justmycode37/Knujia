//! The programs that agents run in, and how each is started without a person in front of it.
//!
//! Nobody sits next to them, so what they can reach is all behind one wall, ours: the program, its
//! tools, its hooks and whatever the project's settings make it run. It has a home of its own, in
//! the directory of its agent. Of the person's home it sees the tools, and of their sign-in it gets
//! what is good for a while ([`signin`]). Its own rules and sandboxes are off: they would be second ones, and each
//! has another idea of what to guard.

use super::Host;
use super::signin::{self, Pass};
use knujia_checks::{Group, Walls};
use knujia_core::Result;
use knujia_folder::Own;
use serde_json::Value;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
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
    /// The variables that people sign it in with. The first that is there counts. It gets none of them:
    /// everybody could read it there ([`signin`]).
    pub keys: &'static [&'static str],
    words: fn(&Launch) -> Vec<String>,
}

/// What an agent thinks with, in the words of its program. Empty is what the program itself takes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Model {
    pub name: String,
    /// How hard it thinks.
    pub effort: String,
}

/// One start of a program.
pub struct Launch<'a> {
    pub model: &'a Model,
    /// The conversation to go on with, or empty.
    pub session: &'a str,
    pub prompt: &'a str,
    /// [`Host::settings`]
    pub settings: &'a [String],
}

/// The home of a program, in the directory of its agent.
const HOME: &str = ".knujia/home";
/// And its temporary files.
const TMP: &str = ".knujia/tmp";

const ASK_CLAUDE: &[&str] = &["-p", "Say ok.", "--output-format", "json", "--model", "haiku", "--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"];
const ASK_CODEX: &[&str] = &[
    "exec", "--json", "--model", "gpt-6-luna", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check", "--sandbox", "read-only", "--disable", "shell_tool", "--disable", "unified_exec",
    "--disable", "apps", "--disable", "plugins", "--disable", "browser_use", "--disable", "computer_use", "Say ok.",
];

/// The hub brings in those further up first.
pub static PROGRAMS: &[Program] = &[
    Program { name: "claude", title: "Claude", product: "Claude Code", also: &["anthropic"], signed_in: &["auth", "status"], question: ASK_CLAUDE, keys: &["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"], words: claude },
    Program { name: "codex", title: "GPT", product: "Codex", also: &["gpt", "openai"], signed_in: &["login", "status"], question: ASK_CODEX, keys: &["CODEX_API_KEY", "CODEX_ACCESS_TOKEN"], words: codex },
    Program { name: "agy", title: "Gemini", product: "Antigravity", also: &["gemini", "antigravity", "google"], signed_in: &["usage", "--json"], question: &[], keys: &[], words: antigravity },
];

pub fn find(name: &str) -> Option<&'static Program> {
    let name = name.to_lowercase();
    PROGRAMS.iter().find(|p| p.name == name || p.title.to_lowercase() == name || p.also.contains(&&*name))
}

/// Clears away the temporary files of an agent. Every look at a page with Chrome leaves 50 MB there.
pub fn tidy_up(dir: &Path) {
    if let Some((at, name)) = TMP.rsplit_once('/')
        && let Ok(own) = Own::open(dir, at.as_ref())
    {
        own.remove_all(name);
    }
}

/// Takes away what lets a program in.
pub fn lock_out(dir: &Path) {
    _ = signin::hand_over(dir, HOME, None);
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

fn option(name: &str, value: &str) -> Vec<String> {
    if value.is_empty() { vec![] } else { words(&[name, value]) }
}

fn claude(l: &Launch) -> Vec<String> {
    let mut all = words(&["-p", l.prompt, "--output-format", "stream-json", "--verbose", "--permission-mode", "bypassPermissions", "--permission-prompts", "none"]);
    // Agents in the cloud and messages to the person's phone go past the walls.
    all.extend(words(&["--disallowedTools", "RemoteTrigger,PushNotification,SavePlugin"]));
    all.extend(words(&["--setting-sources", "user", "--strict-mcp-config"]));
    if let [servers, settings] = l.settings {
        all.extend(words(&["--mcp-config", servers, "--settings", settings]));
    }
    all.extend(option("--model", &l.model.name));
    all.extend(option("--resume", l.session));
    all
}

fn codex(l: &Launch) -> Vec<String> {
    let mut all = words(if l.session.is_empty() { &["exec"] } else { &["exec", "resume"] });
    // All of that is dangerous only without walls.
    all.extend(words(&["--json", "--skip-git-repo-check", "--dangerously-bypass-hook-trust", "--dangerously-bypass-approvals-and-sandbox"]));
    // What the person has connected to their account, or lets it do on their screen, is for them.
    ["apps", "plugins", "browser_use", "browser_use_external", "computer_use"].iter().for_each(|feature| all.extend(words(&["--disable", feature])));
    all.extend(option("--model", &l.model.name));
    all.extend([l.session, l.prompt].into_iter().filter(|word| !word.is_empty()).map(String::from));
    all
}

/// The only one that takes Knujia from the project alone, where `knujia connect` puts it. A server
/// that it shares with others would be outside of the walls.
fn antigravity(l: &Launch) -> Vec<String> {
    let mut all = words(&["--print", l.prompt, "--output-format", "json", "--no-server", "--dangerously-skip-permissions"]);
    all.extend(option("--model", &l.model.name));
    all.extend(option("--conversation", l.session));
    all
}

impl Program {
    /// `dir` is the directory of its agent.
    pub fn start(&self, path: &Path, launch: &Launch, host: &dyn Host, dir: &Path, pass: Option<&Pass>) -> Result<Command> {
        // A computer that falls asleep because nobody touches it would do nothing all night.
        let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/caffeinate" } else { "/usr/bin/env" });
        if cfg!(target_os = "macos") {
            command.arg("-i");
        }
        let mut command = self.settle_in(command, path, host, dir, pass)?;
        command.args((self.words)(launch));
        // It has no word for all of its settings. In a Git repository it would also look for some in
        // all directories above, and end because the person's folder is closed to it.
        if let ("codex", [settings]) = (self.name, launch.settings) {
            let effort = &launch.model.effort;
            let effort = if effort.is_empty() { String::new() } else { format!("model_reasoning_effort = \"{effort}\"\n") };
            signin::put(dir, &format!("{HOME}/.codex/config.toml"), &format!("project_root_markers = []\n{effort}{settings}"))?;
        }
        Ok(command)
    }

    /// Gives it a home, its sign-in and the walls. `command` is what starts it.
    fn settle_in(&self, mut command: Command, path: &Path, host: &dyn Host, dir: &Path, pass: Option<&Pass>) -> Result<Command> {
        let mut walls = Walls { whose: Some(dir.into()), no_sockets: true, asks_hub: true, ..host.walls(dir) };
        walls.open.extend(knujia_checks::tools(&host.person()));
        let real = path.canonicalize()?;
        // One that npm has installed is in several packages next to each other.
        walls.open.push(real.ancestors().filter(|dir| dir.ends_with("node_modules")).last().unwrap_or(&real).into());
        knujia_checks::confine(&mut command, &walls, dir, HOME, TMP)?;
        knujia_checks::lay_out(&dir.join(HOME), &host.person());
        command.arg(path).current_dir(dir);
        // Where people have a server of their own between them and Claude.
        command.envs(std::env::var_os("ANTHROPIC_BASE_URL").map(|address| ("ANTHROPIC_BASE_URL", address)));
        signin::hand_over(dir, HOME, pass)?;
        // It would put them where all users have theirs, and renew itself in this home.
        command.env("CLAUDE_CODE_TMPDIR", dir.join(TMP)).env("DISABLE_AUTOUPDATER", "1");
        // So that agents can run knujia themselves, such as for its guides.
        let path = command.get_envs().find(|(name, _)| *name == "PATH").and_then(|(_, path)| path).unwrap_or_default().to_os_string();
        let dirs = std::env::split_paths(&path).chain([host.bin()]);
        command.env("PATH", std::env::join_paths(dirs).unwrap_or(path));
        Ok(command)
    }

    /// The model that the person has chosen in their own program. Nothing else of their settings
    /// comes along: hooks and servers would run behind the walls, where they don't belong.
    pub fn chosen(&self, host: &dyn Host) -> Model {
        let word = |word: Option<&str>| word.filter(|word| is_plain(word)).unwrap_or_default().to_string();
        match self.name {
            "claude" => {
                let all: Value = signin::file(host, ".claude/settings.json").and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
                Model { name: word(all["model"].as_str()), effort: String::new() }
            }
            "codex" => {
                let all = signin::file(host, ".codex/config.toml").unwrap_or_default();
                Model { name: word(top(&all, "model")), effort: word(top(&all, "model_reasoning_effort")) }
            }
            _ => Model::default(),
        }
    }

    /// Whether it can work here: somebody is signed in, and it gets along behind the walls. Takes
    /// up to a few seconds.
    pub fn readiness(&self, path: &Path, host: &dyn Host, dir: &Path) -> Readiness {
        let inside = self.settle_in(Command::new("/usr/bin/env"), path, host, dir, signin::read(self, host).as_ref());
        let inside = inside.ok().and_then(|command| self.answers(command, dir));
        match (inside, || self.answers(Command::new(path), dir)) {
            (Some(true), _) => Readiness::Ready,
            (None, _) => Readiness::Silent,
            (Some(false), outside) => outside().map_or(Readiness::Silent, |is_in| if is_in { Readiness::Exposed } else { Readiness::SignedOut }),
        }
    }

    /// None if it says nothing, as on a computer that is too busy. That isn't a no.
    fn answers(&self, mut command: Command, dir: &Path) -> Option<bool> {
        command.args(self.signed_in);
        let mut asked = Group::start(command, dir, |mut read| _ = std::io::copy(&mut read, &mut std::io::sink())).ok()?;
        let begun = Instant::now();
        let mut pause = Duration::from_millis(1);
        while begun.elapsed() < Duration::from_secs(20) {
            match asked.ended() {
                Ok(Some(status)) => return Some(status.success()),
                Ok(None) => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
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

/// An empty directory to ask a program something in, until it is dropped. On Linux all users of a
/// computer share the place it lies in, so they can neither know its name before nor look into it. Below
/// the hub's home, a socket in there could get a path that is too long.
pub struct Lobby(pub PathBuf);

impl Lobby {
    pub fn new() -> Result<Lobby> {
        let mut name = [0; 16];
        getrandom::fill(&mut name).map_err(std::io::Error::other)?;
        let dir = std::env::temp_dir().join(format!("knujia-{:032x}", u128::from_ne_bytes(name)));
        // Fails if there is anything.
        DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Lobby(dir))
    }
}

impl Drop for Lobby {
    fn drop(&mut self) {
        knujia_checks::remove_all(&self.0);
    }
}

/// It becomes a word of a command, and a part of a file.
fn is_plain(word: &str) -> bool {
    word.len() <= 100 && word.starts_with(|c: char| c.is_ascii_alphanumeric()) && word.chars().all(|c| c.is_ascii_alphanumeric() || ".-[]".contains(c))
}

/// A text in TOML that belongs to no table.
fn top<'a>(all: &'a str, key: &str) -> Option<&'a str> {
    let mut lines = all.lines().map(str::trim).take_while(|line| !line.starts_with('['));
    let value = lines.find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('='))?.trim_start();
    let quote = value.chars().next().filter(|c| ['"', '\''].contains(c))?;
    value[1..].split_once(quote).map(|(text, _)| text)
}

/// Where a command is.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Where some of them install themselves, whether a shell knows it or not.
    let own = [".local/bin", ".claude/local"].map(|dir| std::env::home_dir().unwrap_or_default().join(dir));
    std::env::split_paths(&path).chain(own).map(|dir| dir.join(name)).find(|file| file.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_else_knows_or_reads_the_place_where_a_program_is_asked() {
        use std::os::unix::fs::PermissionsExt;
        let [one, two] = [(); 2].map(|()| Lobby::new().unwrap());
        assert_eq!(std::fs::metadata(&one.0).unwrap().permissions().mode() & 0o777, 0o700);
        let name = |lobby: &Lobby| lobby.0.file_name().unwrap().to_str().unwrap()["knujia-".len()..].to_string();
        // Neither says anything about the other.
        let same = name(&one).bytes().zip(name(&two).bytes()).filter(|(a, b)| a == b).count();
        assert!(name(&one).len() == 32 && same < 16, "{:?} {:?}", one.0, two.0);
        let dir = one.0.clone();
        std::fs::write(dir.join("left"), "x").unwrap();
        drop(one);
        assert!(!dir.exists());
    }

    #[test]
    fn of_a_file_in_toml_only_the_top_counts() {
        let all = "# model = \"a\"\nmodel_reasoning_effort='high' # hard\n  model = \"gpt-6.2\"\n\n[profiles.x]\nmodel = \"b\"\nother = \"c\"";
        assert_eq!((top(all, "model"), top(all, "model_reasoning_effort"), top(all, "other")), (Some("gpt-6.2"), Some("high"), None));
        for odd in ["", "model", "model =", "model = 5", "model = \"open", "model = é", "[model]"] {
            assert_eq!(top(odd, "model"), None, "{odd}");
        }
        assert!(["opus[1m]", "claude-opus-5-6", "gpt-6.2"].iter().all(|word| is_plain(word)));
        assert!(!["", "--settings", "a b", "a\"\nb", "é", &"a".repeat(101)].iter().any(|word| is_plain(word)));
    }

    #[test]
    fn people_are_found_by_every_name() {
        for (name, program) in [("claude", "claude"), ("Claude", "claude"), ("GPT", "codex"), ("codex", "codex"), ("gemini", "agy"), ("Antigravity", "agy")] {
            assert_eq!(find(name).map(|p| p.name), Some(program));
        }
        assert!(find("").is_none() && find("bob").is_none());
    }
}
