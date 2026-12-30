//! The programs that agents run in: how to tell them apart, and how a project tells them about
//! Knujia. Everything here was tried with the programs themselves (December 2026), except Gemini
//! CLI and Cursor, where it follows their documentation.

use knujia_client::Who;
use knujia_core::{Result, err};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub struct Program {
    pub name: &'static str,
    pub title: &'static str,
    /// The variable in which its shells say which conversation they belong to.
    session: Option<&'static str>,
    /// It is on this computer if one of these is there: commands, or paths from the home directory or the root.
    signs: &'static [&'static str],
    /// The files that tell it about Knujia, and what has to be in them.
    files: fn(&Launch) -> Vec<(&'static str, Part)>,
    /// What only the person can do.
    pub ask: Option<&'static str>,
}

/// A part of a configuration file that is ours.
enum Part {
    Json(Value),
    Toml(String),
}

/// A program started from the shell of another one inherits its variables. Claude Code is the one
/// that starts others, so it comes last.
pub static PROGRAMS: &[Program] = &[
    Program {
        name: "antigravity",
        title: "Antigravity",
        session: Some("ANTIGRAVITY_CONVERSATION_ID"),
        signs: &["agy", "/Applications/Antigravity.app"],
        files: |launch| {
            let hook = json!({ "type": "command", "command": launch.hook(), "timeout": 5 });
            let tool = |matcher| json!([{ "matcher": matcher, "hooks": [hook] }]);
            let hooks = json!({ "SessionStart": [hook], "PreToolUse": tool("^(run_command|write_file|edit_file|call_mcp_tool)$"), "PostToolUse": tool(""), "Stop": [hook] });
            vec![(".agents/mcp_config.json", Part::Json(launch.servers(json!({ "timeoutSeconds": 300 })))), (".agents/hooks.json", Part::Json(json!({ "knujia": hooks })))]
        },
        ask: Some("Antigravity asks before it uses Knujia's tools. Allow mcp(knujia/*) there to end that."),
    },
    Program {
        name: "codex",
        title: "Codex",
        session: Some("CODEX_THREAD_ID"),
        signs: &["codex"],
        files: |launch| {
            let events = ["SessionStart", "PreToolUse", "PostToolUse", "Stop"];
            let hook = Value::from(launch.hook());
            let hooks: String = events.iter().map(|e| format!("\n[[hooks.{e}]]\n[[hooks.{e}.hooks]]\ntype = \"command\"\ncommand = {hook}\ntimeout = 5\n")).collect();
            let server = format!("[mcp_servers.knujia]\ncommand = \"/bin/sh\"\nargs = {}\ntool_timeout_sec = 300\ndefault_tools_approval_mode = \"approve\"\n", json!(launch.server()));
            vec![(".codex/config.toml", Part::Toml(server + &hooks))]
        },
        ask: Some("Codex reads this only in a project you trust: say yes when it asks, and look at the hooks once with /hooks."),
    },
    Program {
        name: "gemini",
        title: "Gemini CLI",
        session: Some("GEMINI_SESSION_ID"),
        signs: &["gemini"],
        files: |launch| {
            let hooks = json!([{ "hooks": [{ "name": "knujia", "type": "command", "command": launch.hook(), "timeout": 5000 }] }]);
            let mut all = launch.servers(json!({ "trust": true, "timeout": 300_000 }));
            all["hooks"] = json!({ "SessionStart": hooks, "BeforeTool": hooks, "AfterTool": hooks, "AfterAgent": hooks });
            vec![(".gemini/settings.json", Part::Json(all))]
        },
        ask: None,
    },
    Program {
        name: "cursor",
        title: "Cursor",
        session: None,
        signs: &["cursor-agent", "cursor", "/Applications/Cursor.app"],
        files: |launch| {
            let hook = json!([{ "command": format!("{} cursor", launch.hook()), "timeout": 5 }]);
            let hooks = json!({ "version": 1, "hooks": { "sessionStart": hook, "preToolUse": hook, "postToolUse": hook, "stop": hook } });
            vec![(".cursor/mcp.json", Part::Json(launch.servers(json!({ "type": "stdio" })))), (".cursor/hooks.json", Part::Json(hooks))]
        },
        ask: None,
    },
    Program {
        name: "claude",
        title: "Claude Code",
        session: Some("CLAUDE_CODE_SESSION_ID"),
        signs: &["claude"],
        files: |launch| {
            let hooks = json!([{ "hooks": [{ "type": "command", "command": launch.hook(), "timeout": 5 }] }]);
            let mut before = hooks.clone();
            before[0]["matcher"] = "^(Bash|Edit|Write|NotebookEdit|mcp__knujia__.*)$".into();
            let settings = json!({
                "permissions": { "allow": ["mcp__knujia"] },
                "hooks": { "SessionStart": hooks, "PreToolUse": before, "PostToolUse": hooks, "Stop": hooks, "SubagentStop": hooks },
            });
            vec![(".mcp.json", Part::Json(launch.servers(json!({})))), (".claude/settings.json", Part::Json(settings))]
        },
        ask: Some("Claude Code asks once whether it may use Knujia here: say yes."),
    },
];

/// Who is calling, if this process runs in the shell of an agent.
pub fn from_environment() -> Who {
    let found = PROGRAMS.iter().find_map(|p| Some((p, std::env::var(p.session?).ok().filter(|s| !s.is_empty())?)));
    found.map_or_else(Who::default, |(p, session)| Who { client: Some(p.name.into()), session: Some(session), ..Who::default() })
}

impl Program {
    pub fn is_here(&self) -> bool {
        let path = std::env::var_os("PATH").unwrap_or_default();
        self.signs.iter().any(|sign| if sign.starts_with('/') { Path::new(sign).exists() } else { std::env::split_paths(&path).any(|dir| dir.join(sign).is_file()) })
    }
}

/// How the programs start us. The files are shared with everyone who works on the project, so
/// nothing in them may be true for this computer only.
pub struct Launch(String);

impl Launch {
    pub fn new() -> Launch {
        Launch(match std::env::var("KNUJIA_HOME") {
            Ok(home) => format!("KNUJIA_HOME={0} {0}/bin/knujia", quoted(&home)),
            Err(_) => "~/.knujia/bin/knujia".into(),
        })
    }

    fn hook(&self) -> String {
        format!("{} hook", self.0)
    }

    fn server(&self) -> [String; 2] {
        ["-c".into(), format!("{} mcp", self.0)]
    }

    fn servers(&self, more: Value) -> Value {
        let mut server = json!({ "command": "/bin/sh", "args": self.server() });
        merge(&mut server, more);
        json!({ "mcpServers": { "knujia": server } })
    }
}

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

// --- Files ---

const BEGIN: &str = "# knujia: written by \"knujia connect\", removed by \"knujia disconnect\"\n";
const END: &str = "# end of knujia\n";

/// Brings every file of the program up to date, or takes our part out of it again. Gives those
/// that changed.
pub fn configure(program: &Program, project: &Path, launch: Option<&Launch>) -> Result<Vec<String>> {
    let mut changed = vec![];
    // To take something out it doesn't matter how it was started.
    for (name, part) in (program.files)(launch.unwrap_or(&Launch(String::new()))) {
        let path = project.join(name);
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        let after = match part {
            Part::Json(part) => with_json(&before, launch.map(|_| part)),
            Part::Toml(part) => Ok(with_section(&before, BEGIN, END, launch.map(|_| part.as_str()))),
        };
        let after = after.map_err(|e| err!("unreadable", "{name} can't be read, so it was left alone: {e}").next("Repair it, then run knujia connect again."))?;
        if write(&path, &before, &after)? {
            changed.push(name.to_string());
        }
    }
    Ok(changed)
}

/// Writes a file whose content changed, and removes it if nothing is left in it.
pub fn write(path: &PathBuf, before: &str, after: &str) -> Result<bool> {
    if before == after {
        return Ok(false);
    }
    if after.trim().is_empty() {
        std::fs::remove_file(path)?;
        // Only goes if it is empty.
        _ = path.parent().map(std::fs::remove_dir);
        return Ok(true);
    }
    path.parent().map(std::fs::create_dir_all).transpose()?;
    let new = path.with_extension("knujia-new");
    std::fs::write(&new, after)?;
    std::fs::rename(new, path)?;
    Ok(true)
}

/// A text with our section at its end, or without it. Everything else stays as it is.
pub fn with_section(text: &str, begin: &str, end: &str, section: Option<&str>) -> String {
    let mut rest = text.to_string();
    if let Some((before, after)) = text.split_once(begin)
        && let Some((_, after)) = after.split_once(end)
    {
        rest = format!("{}{after}", before.strip_suffix('\n').filter(|b| b.is_empty() || b.ends_with('\n')).unwrap_or(before));
    }
    match section {
        None => rest,
        Some(section) => {
            let gap = if rest.is_empty() { "" } else if rest.ends_with('\n') { "\n" } else { "\n\n" };
            format!("{rest}{gap}{begin}{section}{end}")
        }
    }
}

fn with_json(text: &str, part: Option<Value>) -> Result<String> {
    let mut all: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text)? };
    let as_it_was = all.clone();
    forget(&mut all);
    if let Some(part) = part {
        merge(&mut all, part);
    }
    if all == as_it_was {
        return Ok(text.into());
    }
    if all == json!({}) || all == json!({ "version": 1 }) {
        return Ok(String::new());
    }
    // As the person has it: two spaces, four, a tab.
    let indent = text.lines().find_map(|l| l.find(|c: char| !c.is_whitespace()).filter(|n| *n > 0).map(|n| &l[..n])).unwrap_or("  ");
    let mut out = vec![];
    let format = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    serde::Serialize::serialize(&all, &mut serde_json::Serializer::with_formatter(&mut out, format))?;
    Ok(String::from_utf8(out)? + "\n")
}

/// Takes out everything that is ours, whichever version wrote it, and what is empty without it.
/// Says whether anything was.
fn forget(value: &mut Value) -> bool {
    let is_ours = |v: &Value| match v {
        Value::String(text) => text == "mcp__knujia",
        Value::Object(map) => map.get("command").and_then(Value::as_str).is_some_and(|c| c.contains("bin/knujia hook")),
        _ => false,
    };
    let is_empty = |v: &Value| v.as_object().is_some_and(Map::is_empty) || v.as_array().is_some_and(Vec::is_empty);
    match value {
        Value::Object(map) => {
            let mut found = map.shift_remove("knujia").is_some();
            map.retain(|_, v| {
                let ours = forget(v);
                found |= ours;
                !(ours && is_empty(v))
            });
            found
        }
        Value::Array(list) => {
            let mut found = false;
            list.retain_mut(|v| {
                // A group of hooks that lost its hooks has only its matcher left.
                let ours = is_ours(v) || forget(v) && v.get("hooks").is_none();
                found |= ours;
                !ours
            });
            found
        }
        _ => false,
    }
}

/// Puts `part` into `all`: objects grow, lists get longer, the rest is replaced.
fn merge(all: &mut Value, part: Value) {
    match (all, part) {
        (Value::Object(all), Value::Object(part)) => {
            for (key, value) in part {
                match all.get_mut(&key) {
                    Some(there) => merge(there, value),
                    None => _ = all.insert(key, value),
                }
            }
        }
        (Value::Array(all), Value::Array(part)) => all.extend(part),
        (all, part) => *all = part,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(program: &Program, dir: &Path) -> Vec<String> {
        configure(program, dir, Some(&Launch("~/.knujia/bin/knujia".into()))).unwrap()
    }

    #[test]
    fn disconnecting_leaves_no_trace() {
        for program in PROGRAMS {
            let dir = tempfile::tempdir().unwrap();
            assert!(!connected(program, dir.path()).is_empty());
            assert!(connected(program, dir.path()).is_empty(), "{} is written twice", program.name);
            configure(program, dir.path(), None).unwrap();
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{}", program.name);
        }
    }

    #[test]
    fn what_others_wrote_stays() {
        let theirs = [
            (".mcp.json", "{\n    \"mcpServers\": {\n        \"other\": {\n            \"command\": \"x\"\n        }\n    }\n}\n"),
            (".claude/settings.json", "{\n\t\"hooks\": {\n\t\t\"Stop\": [\n\t\t\t{\n\t\t\t\t\"hooks\": [\n\t\t\t\t\t{\n\t\t\t\t\t\t\"command\": \"mine\"\n\t\t\t\t\t}\n\t\t\t\t]\n\t\t\t}\n\t\t],\n\t\t\"Empty\": []\n\t}\n}\n"),
            (".codex/config.toml", "model = \"x\"\n\n[mcp_servers.other]\ncommand = \"y\""),
            (".cursor/hooks.json", "{\n  \"version\": 1,\n  \"hooks\": {\n    \"stop\": [\n      {\n        \"command\": \"mine\"\n      }\n    ]\n  }\n}\n"),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in theirs {
            write(&dir.path().join(name), "", text).unwrap();
        }
        for launch in [Some(Launch("KNUJIA_HOME='/old' '/old'/bin/knujia".into())), Some(Launch("~/.knujia/bin/knujia".into())), None] {
            PROGRAMS.iter().for_each(|p| _ = configure(p, dir.path(), launch.as_ref()).unwrap());
            let settings = std::fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap();
            assert_eq!(settings.matches("bin/knujia hook").count(), if launch.is_some() { 5 } else { 0 }, "{settings}");
        }
        for (name, text) in theirs {
            assert_eq!(std::fs::read_to_string(dir.path().join(name)).unwrap().trim_end(), text.trim_end(), "{name}");
        }
    }

    #[test]
    fn a_file_we_cannot_read_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".mcp.json");
        std::fs::write(&file, "{ // mine\n}").unwrap();
        let claude = PROGRAMS.iter().find(|p| p.name == "claude").unwrap();
        assert!(configure(claude, dir.path(), Some(&Launch::new())).unwrap_err().is("unreadable"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ // mine\n}");
    }
}
