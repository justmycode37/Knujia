//! The programs that agents run in, and how each is started without a person in front of it.
//!
//! They use the sign-in they have on this computer; nothing here looks at it. They get Knujia on
//! the command line, and not from the settings in the project: agents write the project, and what
//! stands in such settings runs outside of the sandbox.

use knujia_checks::Walls;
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
    /// It can't be told what not to read, so it runs behind our walls, with these places in the
    /// person's home as its own.
    ours: Option<&'static [&'static str]>,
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
    /// The directory that `knujia` is in.
    pub bin: &'a Path,
    /// What it may touch.
    pub walls: &'a Walls,
}

/// The hub brings in those further up first.
pub static PROGRAMS: &[Program] = &[
    Program { name: "claude", title: "Claude", product: "Claude Code", also: &["anthropic"], signed_in: &["auth", "status"], ours: None, words: claude },
    Program { name: "codex", title: "GPT", product: "Codex", also: &["gpt", "openai"], signed_in: &["login", "status"], ours: None, words: codex },
    Program { name: "agy", title: "Gemini", product: "Antigravity", also: &["gemini", "antigravity", "google"], signed_in: &["usage", "--json"], ours: Some(&[".gemini/antigravity-cli"]), words: antigravity },
];

pub fn find(name: &str) -> Option<&'static Program> {
    let name = name.to_lowercase();
    PROGRAMS.iter().find(|p| p.name == name || p.title.to_lowercase() == name || p.also.contains(&&*name))
}

/// From where programs get what they need to build something. Claude Code allows hosts by name.
const HOSTS: &[&str] = &[
    "registry.npmjs.org", "registry.yarnpkg.com", "pypi.org", "files.pythonhosted.org", "crates.io", "static.crates.io", "index.crates.io", "github.com", "*.githubusercontent.com",
    "proxy.golang.org", "sum.golang.org", "rubygems.org", "nodejs.org",
];

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

fn claude(l: &Launch) -> Vec<String> {
    let hook = json!([{ "hooks": [{ "type": "command", "command": format!("{} hook", l.knujia), "timeout": 5 }] }]);
    let w = l.walls;
    // The sandbox is only for commands. These rules are for its own tools, and know no exceptions.
    let outside = w.closed.iter().filter(|closed| !w.own.iter().any(|own| own.starts_with(closed)));
    let unread: Vec<String> = outside.flat_map(|path| [format!("Read(/{})", path.display()), format!("Read(/{}/**)", path.display())]).collect();
    let seen = [&w.open[..], &w.own].concat();
    let settings = json!({
        // Every command is in the sandbox. Without "Bash", those it can't read well enough are refused.
        "permissions": { "allow": ["mcp__knujia", "Bash", "WebSearch", "WebFetch"], "deny": unread },
        "sandbox": {
            "enabled": true, "failIfUnavailable": true, "autoAllowBashIfSandboxed": true, "allowUnsandboxedCommands": false,
            "filesystem": { "denyRead": w.closed, "allowRead": seen }, "network": { "allowedDomains": HOSTS, "allowLocalBinding": true },
        },
        "hooks": { "SessionStart": hook, "PreToolUse": hook, "PostToolUse": hook, "Stop": hook, "SubagentStop": hook },
    });
    let server = json!({ "mcpServers": { "knujia": { "command": "/bin/sh", "args": ["-c", format!("{} mcp", l.knujia)] } } });
    let mut all = words(&["-p", l.prompt, "--output-format", "stream-json", "--verbose", "--permission-mode", "acceptEdits", "--permission-prompts", "none"]);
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
    // JSON texts and lists are valid TOML, objects aren't.
    let text = |text: &str| json!(text).to_string();
    // What is named more exactly counts.
    let rule = |paths: &[PathBuf], may: &str| paths.iter().map(|path| format!("{}=\"{may}\"", text(&path.to_string_lossy()))).collect::<Vec<_>>();
    let files = [rule(&l.walls.closed, "deny"), rule(&l.walls.open, "read"), rule(&l.walls.own, "write")].concat();
    let mut settings = vec![
        "approval_policy=\"never\"".to_string(),
        "default_permissions=\"crew\"".into(),
        "permissions.crew.extends=\":workspace\"".into(),
        format!("permissions.crew.filesystem={{{}}}", files.join(",")),
        // Without it, not even a server of one's own can be tried.
        "permissions.crew.network.enabled=true".into(),
        "mcp_servers.knujia.command=\"/bin/sh\"".into(),
        format!("mcp_servers.knujia.args=[\"-c\",{}]", text(&format!("{} mcp", l.knujia))),
        "mcp_servers.knujia.tool_timeout_sec=300".into(),
        "mcp_servers.knujia.default_tools_approval_mode=\"approve\"".into(),
    ];
    let hook = format!("[{{hooks=[{{type=\"command\",command={},timeout=5}}]}}]", text(&format!("{} hook", l.knujia)));
    settings.extend(["SessionStart", "PreToolUse", "PostToolUse", "Stop"].map(|event| format!("hooks.{event}={hook}")));
    let mut all = words(if l.session.is_empty() { &["exec"] } else { &["exec", "resume"] });
    // These hooks are the ones above and the person's own: a project's count only if it is trusted.
    all.extend(words(&["--json", "--skip-git-repo-check", "--dangerously-bypass-hook-trust"]));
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

/// The only one that takes Knujia from the project alone, where `knujia connect` puts it. Its own
/// sandbox can't be inside of ours, and a server that it shares with others would be outside.
fn antigravity(l: &Launch) -> Vec<String> {
    let settings = json!({ "permissions": { "allow": ["mcp(knujia/*)", "command(*)"] } });
    let mut all = words(&["--print", l.prompt, "--output-format", "json", "--mode", "accept-edits", "--no-server", "--settings", &settings.to_string()]);
    if !l.model.is_empty() {
        all.extend(words(&["--model", l.model]));
    }
    if !l.session.is_empty() {
        all.extend(words(&["--conversation", l.session]));
    }
    all
}

/// Whether a variable belongs to a conversation. The hub may have been started in the shell of an
/// agent, which must not be passed on. How the person signs in, and where, has to stay.
fn is_of_a_conversation(name: &str) -> bool {
    let set_by_people = ["CLAUDE_CONFIG_DIR", "CLAUDE_CODE_OAUTH_TOKEN", "CODEX_HOME", "CODEX_API_KEY", "CODEX_ACCESS_TOKEN"];
    let of_programs = ["AI_AGENT", "ANTIGRAVITY_", "CLAUDE_", "CLAUDECODE", "CODEX_", "GEMINI_SESSION_ID"];
    of_programs.iter().any(|start| name.starts_with(start)) && !set_by_people.contains(&name) && !name.starts_with("CLAUDE_CODE_USE_")
}

impl Program {
    pub fn command(&self, path: &Path, launch: &Launch) -> Command {
        // A computer that falls asleep because nobody touches it would do nothing all night.
        let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/caffeinate" } else { "/usr/bin/env" });
        if cfg!(target_os = "macos") {
            command.arg("-i");
        }
        self.confine(&mut command, path, launch.walls);
        command.arg(path).args((self.words)(launch));
        std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(is_of_a_conversation)).for_each(|(name, _)| _ = command.env_remove(name));
        // So that agents can run knujia themselves, such as for its guides.
        let path = std::env::var_os("PATH").unwrap_or_default();
        command.env("PATH", std::env::join_paths(std::env::split_paths(&path).chain([launch.bin.into()])).unwrap_or(path));
        command
    }

    /// Puts it behind our walls, if it has none of its own that are good enough.
    fn confine(&self, command: &mut Command, path: &Path, walls: &Walls) {
        let Some(own) = self.ours else { return };
        let person = std::env::home_dir().unwrap_or_default();
        let person = person.canonicalize().unwrap_or(person);
        let mut walls = walls.clone();
        if let Some(dir) = walls.own.first() {
            command.env("TMPDIR", dir.join(".knujia/tmp"));
        }
        walls.own.extend(own.iter().map(|name| person.join(name)));
        walls.open.extend(knujia_checks::tools(&person));
        walls.open.push(path.into());
        walls.closed.push(person);
        knujia_checks::confine(command, &walls);
    }

    /// Whether it can work here: somebody is signed in, and it gets along behind the walls. Takes
    /// up to a few seconds.
    pub fn readiness(&self, path: &Path, walls: &Walls) -> Readiness {
        let mut inside = Command::new("/usr/bin/env");
        self.confine(&mut inside, path, walls);
        if self.answers(inside.arg(path)) {
            Readiness::Ready
        } else if self.ours.is_some() && self.answers(&mut Command::new(path)) {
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

    #[test]
    fn nobody_gets_to_read_what_is_closed() {
        let walls = Walls { closed: vec!["/a b/keys".into(), "/p/.knujia".into()], open: vec!["/k".into()], own: vec!["/p/.knujia/me".into()], ..Walls::default() };
        let launch = Launch { model: "", session: "s", prompt: "go on", knujia: "knujia", bin: Path::new("/bin"), walls: &walls };
        let claude = claude(&launch).join(" ");
        for part in ["\"denyRead\":[\"/a b/keys\",\"/p/.knujia\"]", "\"allowRead\":[\"/k\",\"/p/.knujia/me\"]", "\"deny\":[\"Read(//a b/keys)\",\"Read(//a b/keys/**)\"]"] {
            assert!(claude.contains(part), "{part} isn't in {claude}");
        }
        let codex = codex(&launch);
        assert!(codex.contains(&"permissions.crew.filesystem={\"/a b/keys\"=\"deny\",\"/p/.knujia\"=\"deny\",\"/k\"=\"read\",\"/p/.knujia/me\"=\"write\"}".into()));
        assert_eq!((&codex[..2], &codex[codex.len() - 2..]), (&words(&["exec", "resume"])[..], &words(&["s", "go on"])[..]));
    }

    #[test]
    fn a_program_does_not_think_it_is_part_of_another_conversation() {
        for name in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_MESSAGING_TOKEN", "CODEX_THREAD_ID", "ANTIGRAVITY_CONVERSATION_ID"] {
            assert!(is_of_a_conversation(name), "{name}");
        }
        for name in ["PATH", "HOME", "ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "CLAUDE_CODE_USE_BEDROCK", "CODEX_HOME", "GEMINI_API_KEY"] {
            assert!(!is_of_a_conversation(name), "{name}");
        }
    }
}
