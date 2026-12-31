//! The programs that agents run in: how to tell them apart, and how a project tells them about
//! Knujia. Everything here was tried with the programs themselves (December 2026). Any other one
//! gets in through AGENTS.md and `knujia mcp`.

use knujia_client::Who;
use knujia_core::{Result, err, fail};
use serde_json::{Map, Value, json};
use std::io;
use std::path::{Path, PathBuf};

pub struct Program {
    pub name: &'static str,
    pub title: &'static str,
    /// The variable in which its shells say which conversation they belong to.
    session: &'static str,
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
        session: "ANTIGRAVITY_CONVERSATION_ID",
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
        session: "CODEX_THREAD_ID",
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
        name: "claude",
        title: "Claude Code",
        session: "CLAUDE_CODE_SESSION_ID",
        signs: &["claude"],
        files: |launch| {
            let hooks = json!([{ "hooks": [{ "type": "command", "command": launch.hook(), "timeout": 5 }] }]);
            let mut before = hooks.clone();
            before[0]["matcher"] = "^(Bash|Read|Edit|Write|NotebookEdit|mcp__knujia__.*)$".into();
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
    let found = PROGRAMS.iter().find_map(|p| Some((p, std::env::var(p.session).ok().filter(|s| !s.is_empty())?)));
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
    pub fn here() -> Launch {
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
        let mut server = more;
        server["command"] = "/bin/sh".into();
        server["args"] = json!(self.server());
        json!({ "mcpServers": { "knujia": server } })
    }
}

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The same for an agent that the hub starts, which knows us only by this way.
pub fn settings(program: &str, knujia: String) -> Vec<String> {
    let files = PROGRAMS.iter().find(|p| p.name == program).map(|p| (p.files)(&Launch(knujia))).unwrap_or_default();
    files.into_iter().map(|(_, part)| match part { Part::Json(part) => part.to_string(), Part::Toml(part) => part }).collect()
}

/// Whether one of the programs knows about us already.
pub fn is_told(project: &Path) -> bool {
    PROGRAMS.iter().any(|p| configure(p, project, Some(&Launch::here())).is_ok_and(|edits| edits.iter().all(|edit| edit.before == edit.after)))
}

// --- Files ---

const BEGIN: &str = "# knujia: written by \"knujia connect\", removed by \"knujia disconnect\"\n";
const END: &str = "# end of knujia\n";

/// A file of the project as it is, and as it should be.
pub struct Edit {
    name: String,
    /// Where it really is: AGENTS.md may be a link to CLAUDE.md, and stays one.
    place: PathBuf,
    pub before: String,
    pub after: String,
}

impl Edit {
    /// Only what isn't there is empty. Whatever else we can't read is somebody's, and we don't write
    /// over it.
    pub fn new(project: &Path, name: &str) -> Result<Edit> {
        let path = project.join(name);
        let fails = |what: &str| err!("unreadable", "{} can't be read, so it was left alone: {what}.", path.display()).next("Repair it, then try again.");
        let is_missing = |e: &io::Error| matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory);
        let (place, before) = match path.canonicalize() {
            Err(e) if is_missing(&e) && path.symlink_metadata().is_err() => (path, String::new()),
            Err(e) => return Err(fails(&e.to_string())),
            Ok(place) if !place.starts_with(project.canonicalize()?) => return Err(fails("it is a link out of the project")),
            Ok(place) => {
                let text = std::fs::read_to_string(&place).map_err(|e| fails(&e.to_string()))?;
                (place, text)
            }
        };
        Ok(Edit { name: name.into(), place, after: before.clone(), before })
    }

    /// Gives its name if that changed anything. A file in which nothing is left goes.
    pub fn write(self) -> Result<Option<String>> {
        let Edit { name, place, before, after } = self;
        if before == after {
            return Ok(None);
        }
        if after.trim().is_empty() {
            std::fs::remove_file(&place)?;
            // Only goes if it is empty.
            _ = place.parent().map(std::fs::remove_dir);
            return Ok(Some(name));
        }
        place.parent().map(std::fs::create_dir_all).transpose()?;
        let new = place.with_extension("knujia-new");
        std::fs::write(&new, after)?;
        if let Ok(meta) = place.metadata() {
            std::fs::set_permissions(&new, meta.permissions())?;
        }
        std::fs::rename(new, place)?;
        Ok(Some(name))
    }
}

/// What has to change so that every file of the program is up to date, or our part is out of it
/// again. All of them are read before one is written.
pub fn configure(program: &Program, project: &Path, launch: Option<&Launch>) -> Result<Vec<Edit>> {
    // To take something out it doesn't matter how it was started.
    let files = (program.files)(launch.unwrap_or(&Launch(String::new())));
    let edit = |(name, part): (&str, Part)| {
        let mut edit = Edit::new(project, name)?;
        edit.after = match part {
            Part::Json(part) => with_json(&edit.before, &part, launch.is_some()).map_err(|e| err!("unreadable", "{name} can't be read, so it was left alone: {}", e.message).next("Repair it, then try again."))?,
            Part::Toml(part) => with_section(&edit.before, BEGIN, END, launch.map(|_| part.as_str())),
        };
        Ok(edit)
    };
    files.into_iter().map(edit).collect()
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

fn with_json(text: &str, part: &Value, on: bool) -> Result<String> {
    let mut all: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text)? };
    let as_it_was = all.clone();
    take_out(&mut all, part);
    if on {
        merge(&mut all, part)?;
    }
    if all == as_it_was {
        return Ok(text.into());
    }
    if all == json!({}) {
        return Ok(String::new());
    }
    // As the person has it: two spaces, four, a tab.
    let indent = text.lines().find_map(|l| l.find(|c: char| !c.is_whitespace()).filter(|n| *n > 0).map(|n| &l[..n])).unwrap_or("  ");
    let mut out = vec![];
    let format = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    serde::Serialize::serialize(&all, &mut serde_json::Serializer::with_formatter(&mut out, format))?;
    Ok(String::from_utf8(out)? + "\n")
}

/// The opposite of `merge`, also for a part that started us in another way. What is empty then goes
/// too.
fn take_out(all: &mut Value, part: &Value) {
    let is_empty = |v: &Value| v.as_object().is_some_and(Map::is_empty) || v.as_array().is_some_and(Vec::is_empty);
    match (all, part) {
        (Value::Object(all), Value::Object(part)) => {
            for (key, part) in part {
                let Some(there) = all.get_mut(key) else { continue };
                let was_empty = is_empty(there);
                take_out(there, part);
                // Under our name, all of it is ours.
                if key == "knujia" || !was_empty && is_empty(there) {
                    all.shift_remove(key);
                }
            }
        }
        (Value::Array(all), Value::Array(part)) => all.retain_mut(|v| {
            if part.contains(v) || is_our_hook(v) {
                return false;
            }
            // The person may have put a hook of theirs next to ours.
            let Some(hooks) = v.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let before = hooks.len();
            hooks.retain(|hook| !is_our_hook(hook));
            hooks.len() == before || !hooks.is_empty()
        }),
        _ => {}
    }
}

/// A command as `Launch` writes it.
fn is_our_hook(hook: &Value) -> bool {
    let command = hook.get("command").and_then(Value::as_str).unwrap_or_default();
    command.starts_with("~/.knujia/bin/knujia hook") || command.starts_with("KNUJIA_HOME=") && command.contains("/bin/knujia hook")
}

/// Puts `part` into `all`: objects grow, lists get longer, and what the person has set stays.
fn merge(all: &mut Value, part: &Value) -> Result<()> {
    match (all, part) {
        (Value::Object(all), Value::Object(part)) => {
            for (key, value) in part {
                match all.get_mut(key) {
                    Some(there) => merge(there, value)?,
                    None => _ = all.insert(key.clone(), value.clone()),
                }
            }
        }
        (Value::Array(all), Value::Array(part)) => all.extend(part.iter().cloned()),
        (_, Value::Object(_) | Value::Array(_)) => fail!("unreadable", "it has something else where our part belongs"),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(program: &Program, dir: &Path) -> Vec<String> {
        written(program, dir, Some(&Launch("~/.knujia/bin/knujia".into())))
    }

    fn written(program: &Program, dir: &Path, launch: Option<&Launch>) -> Vec<String> {
        configure(program, dir, launch).unwrap().into_iter().filter_map(|edit| edit.write().unwrap()).collect()
    }

    #[test]
    fn disconnecting_leaves_no_trace() {
        for program in PROGRAMS {
            let dir = tempfile::tempdir().unwrap();
            assert!(!connected(program, dir.path()).is_empty());
            assert!(connected(program, dir.path()).is_empty(), "{} is written twice", program.name);
            written(program, dir.path(), None);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{}", program.name);
        }
    }

    #[test]
    fn an_agent_of_the_hub_gets_the_same_settings_in_the_order_its_program_takes_them() {
        let [servers, hooks] = &settings("claude", "'/x/knujia'".into())[..] else { panic!() };
        assert!(servers.contains("'/x/knujia' mcp") && hooks.contains("'/x/knujia' hook"), "{servers} {hooks}");
        let [all] = &settings("codex", "'/x/knujia'".into())[..] else { panic!() };
        assert!(all.contains("'/x/knujia' mcp") && all.contains("'/x/knujia' hook"), "{all}");
        assert!(settings("agy", String::new()).is_empty());
    }

    #[test]
    fn what_others_wrote_stays() {
        let theirs = [
            (".mcp.json", "{\n    \"mcpServers\": {\n        \"other\": {\n            \"command\": \"x\"\n        }\n    }\n}\n"),
            (".claude/settings.json", "{\n\t\"hooks\": {\n\t\t\"Stop\": [\n\t\t\t{\n\t\t\t\t\"hooks\": [\n\t\t\t\t\t{\n\t\t\t\t\t\t\"command\": \"mine\"\n\t\t\t\t\t}\n\t\t\t\t]\n\t\t\t}\n\t\t],\n\t\t\"Empty\": []\n\t}\n}\n"),
            (".codex/config.toml", "model = \"x\"\n\n[mcp_servers.other]\ncommand = \"y\""),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in theirs {
            std::fs::create_dir_all(dir.path().join(name).parent().unwrap()).unwrap();
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        for launch in [Some(Launch("KNUJIA_HOME='/old' '/old'/bin/knujia".into())), Some(Launch("~/.knujia/bin/knujia".into())), None] {
            PROGRAMS.iter().for_each(|p| _ = written(p, dir.path(), launch.as_ref()));
            let settings = std::fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap();
            assert_eq!(settings.matches("bin/knujia hook").count(), if launch.is_some() { 5 } else { 0 }, "{settings}");
        }
        for (name, text) in theirs {
            assert_eq!(std::fs::read_to_string(dir.path().join(name)).unwrap().trim_end(), text.trim_end(), "{name}");
        }
    }

    #[test]
    fn what_only_looks_like_ours_stays() {
        let claude = PROGRAMS.iter().find(|p| p.name == "claude").unwrap();
        let theirs = json!({
            "env": { "knujia": "mine", "deep": { "knujia": {} } },
            "enabledMcpjsonServers": ["mcp__knujia", "knujia"],
            "permissions": { "deny": ["mcp__knujia"] },
            "hooks": { "Stop": [{ "hooks": [{ "command": "echo ~/.knujia/bin/knujia hook" }, { "command": "mine" }] }], "Notification": [{ "hooks": [] }] },
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".claude/settings.json");
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        std::fs::write(&file, theirs.to_string()).unwrap();
        connected(claude, dir.path());
        // The person has put something of theirs next to our hook.
        let mut settings: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        settings["hooks"]["SessionStart"][0]["hooks"].as_array_mut().unwrap().push(json!({ "command": "theirs" }));
        std::fs::write(&file, settings.to_string()).unwrap();
        written(claude, dir.path(), None);
        let mut expected = theirs;
        expected["hooks"]["SessionStart"] = json!([{ "hooks": [{ "command": "theirs" }] }]);
        assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap(), expected);
    }

    #[test]
    fn a_file_we_cannot_read_is_left_alone() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let claude = PROGRAMS.iter().find(|p| p.name == "claude").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("settings"), "{}").unwrap();
        for text in [&b"{ // mine\n}"[..], b"{\"a\": \"caf\xe9\"}", b"{\"hooks\": 7}", b"{}, but closed", b"a link", b"a link to nothing"] {
            let dir = tempfile::tempdir().unwrap();
            // The second file, so that the first one shows that nothing is written before all are read.
            let file = dir.path().join(".claude/settings.json");
            std::fs::create_dir(dir.path().join(".claude")).unwrap();
            match text {
                b"a link" => symlink(outside.path().join("settings"), &file).unwrap(),
                b"a link to nothing" => symlink(outside.path().join("nothing"), &file).unwrap(),
                _ => std::fs::write(&file, text).unwrap(),
            }
            if text.ends_with(b"closed") {
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
            for launch in [Some(&Launch::here()), None] {
                if launch.is_none() && text.ends_with(b"7}") {
                    continue;
                }
                let error = configure(claude, dir.path(), launch).err().expect("an error");
                assert!(error.is("unreadable") && error.message.contains("settings.json"), "{error}");
            }
            assert!(!dir.path().join(".mcp.json").exists());
            if !text.starts_with(b"a link") {
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
                assert_eq!(std::fs::read(&file).unwrap(), text);
            }
        }
        assert_eq!(std::fs::read(outside.path().join("settings")).unwrap(), b"{}");
    }

    #[test]
    fn a_link_stays_a_link_and_a_private_file_private() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("CLAUDE.md"), dir.path().join("AGENTS.md"));
        std::fs::write(&real, "Mine.\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink("CLAUDE.md", &link).unwrap();
        let mut edit = Edit::new(dir.path(), "AGENTS.md").unwrap();
        edit.after += "Ours.\n";
        edit.write().unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "Mine.\nOurs.\n");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}
