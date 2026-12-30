//! What an agent's program calls at certain moments: `knujia hook`. This is how news reaches an
//! agent that doesn't ask, and how it is kept from old habits.
//!
//! The programs speak five dialects of nearly the same language. `read` understands all of them,
//! `Dialect::write` answers in the right one, and what happens in between knows of none.

use knujia_client::{Client, Who};
use crate::shell::{self, resolve};
use knujia_core::reply::{Reply, render};
use knujia_core::wire::Read;
use knujia_core::{Hash, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Dialect {
    Claude,
    Codex,
    Gemini,
    Antigravity,
    Cursor,
}

#[derive(Debug, PartialEq)]
enum Moment {
    /// A conversation begins, or goes on without its beginning.
    Begin,
    Before(Tool),
    After(Tool),
    /// The agent thinks it is done. `again`: we have already sent it back once.
    End { again: bool },
}

#[derive(Debug, PartialEq)]
enum Tool {
    Read { path: PathBuf, lines: Option<(u32, u32)> },
    Edit { paths: Vec<PathBuf>, old: Option<String> },
    Shell(String),
    /// One of our own, with its arguments.
    Knujia(Value),
    Other,
}

#[derive(Debug, PartialEq)]
struct Event {
    dialect: Dialect,
    /// What the program calls the event. Some want to hear it again.
    name: String,
    moment: Moment,
    session: String,
    /// Set if a helper of the agent is calling, not the agent itself.
    helper: Option<String>,
    model: Option<String>,
    cwd: PathBuf,
    /// What the tool gave, where news can only be handed over as a part of it.
    result: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Say {
    Tell(String),
    /// Don't do that, for this reason.
    Stop(String),
    /// Do it with these arguments.
    Change(Value),
}

/// Never in the way: whatever goes wrong in here, the agent goes on as if we weren't there.
pub fn run(program: Option<&str>) {
    let mut input = vec![];
    if std::io::Read::read_to_end(&mut std::io::stdin(), &mut input).is_err() {
        return;
    }
    let Some(event) = serde_json::from_slice(&input).ok().and_then(|input: Value| read(&input)) else { return };
    // Cursor also runs the hooks of Claude Code. One of the two is enough.
    if event.dialect == Dialect::Cursor && program != Some("cursor") {
        return;
    }
    if let Ok(Some(answer)) = Hook::new(&event).and_then(|hook| hook.decide(&event)) {
        crate::cli::say(&event.dialect.write(&event, answer.say).to_string());
        if let Some((client, id)) = answer.from {
            client.handed_over(&id);
        }
    }
}

// --- What to do ---

/// What to say, and the answer of the hub it comes from.
struct Said {
    say: Say,
    from: Option<(Client, String)>,
}

fn just(say: Say) -> Result<Option<Said>> {
    Ok(Some(Said { say, from: None }))
}

struct Hook {
    client: Client,
    /// The directory whoever is calling works in, if it has one.
    desk: Option<PathBuf>,
    /// The caller itself is one of the team, not only somebody's helper.
    is_agent: bool,
}

impl Hook {
    fn new(event: &Event) -> Result<Hook> {
        let find = |session: String| Client::find(&event.cwd, Who { session: Some(session), ..Who::default() });
        let own = find(event.session())?;
        if own.agent().is_some() || event.helper.is_none() {
            let desk = own.agent().map(|_| own.dir().to_path_buf());
            return Ok(Hook { is_agent: desk.is_some(), desk, client: own });
        }
        // A helper works in the directory of the agent that called it, but what it reads isn't in
        // the agent's head, and news for the agent would be lost on it.
        let parent = find(event.session.clone())?;
        Ok(Hook { desk: parent.agent().map(|_| parent.dir().to_path_buf()), is_agent: false, client: parent })
    }

    fn decide(self, event: &Event) -> Result<Option<Said>> {
        match &event.moment {
            Moment::Begin if self.is_agent => {
                let answer = self.client.call("recall", json!({}))?;
                self.tell(answer.reply, answer.id, Say::Tell)
            }
            Moment::Begin => Ok(None),
            Moment::Before(Tool::Knujia(args)) => match (event.dialect.names_caller(), args) {
                (false, Value::Object(args)) => {
                    let mut args = args.clone();
                    args.insert("_session".into(), event.session().into());
                    args.extend(event.model.clone().map(|model| ("_model".into(), model.into())));
                    just(Say::Change(args.into()))
                }
                _ => Ok(None),
            },
            Moment::Before(Tool::Shell(line)) => {
                let runs = shell::runs(line, &event.cwd);
                let project = self.client.project_dir();
                if let Some((_, what)) = runs.iter().filter_map(shell::git_change).find(|(dir, _)| dir.starts_with(project)) {
                    let instead = match self.desk {
                        Some(_) => "Every edit is saved by itself, save brings in what others did, land puts your work on trunk.",
                        None => "Call Knujia's tool start first: it gives you a directory of your own, and land puts what you do there on trunk.",
                    };
                    return just(Say::Stop(format!("No {what} here: this project is versioned with Knujia. {instead}")));
                }
                match runs.iter().flat_map(shell::files_written).find_map(|path| self.wrong_place(&path)) {
                    Some(reason) => just(Say::Stop(reason)),
                    None => Ok(None),
                }
            }
            Moment::Before(Tool::Edit { paths, old }) => {
                if let Some(reason) = paths.iter().find_map(|path| self.wrong_place(path)) {
                    return just(Say::Stop(reason));
                }
                let (true, Some(path)) = (self.is_agent && event.dialect.listens_before_a_tool(), paths.iter().find_map(|p| Some((p, self.inside(p)?)))) else { return Ok(None) };
                let about = match old.as_ref().and_then(|old| lines_of(path.0, old)) {
                    Some((from, to)) => format!("{}:{from}-{to}", path.1),
                    None => path.1,
                };
                self.ask(json!({ "moment": "before", "about": about }), Say::Tell)
            }
            Moment::After(Tool::Knujia(_)) if self.is_agent => Ok(None),
            Moment::After(tool) if self.is_agent => {
                self.client.has_read(&self.reads(tool, &event.cwd));
                self.ask(json!({ "moment": "after" }), Say::Tell)
            }
            Moment::End { again: false } if self.is_agent => self.ask(json!({ "moment": "end" }), Say::Stop),
            Moment::Before(_) | Moment::After(_) | Moment::End { .. } => Ok(None),
        }
    }

    fn ask(self, args: Value, say: fn(String) -> Say) -> Result<Option<Said>> {
        let answer = self.client.hook(args)?;
        self.tell(answer.reply, answer.id, say)
    }

    fn tell(self, reply: Reply, id: String, say: fn(String) -> Say) -> Result<Option<Said>> {
        let text = render(&reply.into());
        Ok((!text.is_empty()).then(|| Said { say: say(text), from: Some((self.client, id)) }))
    }

    /// A path in the caller's own directory, as the project knows it.
    fn inside(&self, path: &Path) -> Option<String> {
        path.strip_prefix(self.desk.as_ref()?).ok()?.to_str().map(str::to_string)
    }

    /// Why a file must not be edited from here, if so.
    fn wrong_place(&self, path: &Path) -> Option<String> {
        let project = self.client.project_dir();
        let inside = path.strip_prefix(project).ok()?;
        if self.inside(path).is_some() {
            return None;
        }
        // Behind .knujia/agents/<name>/ it is the same file in somebody else's directory.
        let other = inside.strip_prefix(".knujia/agents").ok().and_then(|p| p.components().next());
        let same = match other {
            Some(name) => inside.strip_prefix(Path::new(".knujia/agents").join(name)).ok()?,
            None if inside.starts_with(".knujia") => return None,
            None => inside,
        };
        let whose = other.map_or("the person's folder".to_string(), |name| format!("the directory of {}", name.as_os_str().display()));
        Some(match &self.desk {
            Some(desk) => format!("This is {whose}. Yours has the same file: {}", desk.join(same).display()),
            None => format!("This is {whose}. Call Knujia's tool start first, with a title for what you are about to do: it gives you a directory of your own."),
        })
    }

    fn reads(&self, tool: &Tool, cwd: &Path) -> Vec<Read> {
        let files = match tool {
            Tool::Read { path, lines } => vec![(path.clone(), *lines)],
            Tool::Shell(line) => shell::runs(line, cwd).iter().flat_map(shell::files_read).collect(),
            _ => vec![],
        };
        let read = |(path, lines): (PathBuf, _)| Some(Read { path: self.inside(&path)?, hash: Hash::of(&std::fs::read(&path).ok()?), lines });
        files.into_iter().filter_map(read).collect()
    }
}

/// The lines a piece of text has in a file.
fn lines_of(path: &Path, piece: &str) -> Option<(usize, usize)> {
    let text = std::fs::read_to_string(path).ok()?;
    let at = text.find(piece).filter(|_| !piece.is_empty())?;
    let from = text[..at].matches('\n').count() + 1;
    Some((from, from + piece.trim_end_matches('\n').matches('\n').count()))
}

// --- The dialects ---

impl Event {
    /// What a helper is known as, if it becomes an agent of its own.
    fn session(&self) -> String {
        self.helper.as_ref().map_or_else(|| self.session.clone(), |helper| format!("{}/{helper}", self.session))
    }
}

fn read(input: &Value) -> Option<Event> {
    let text = |paths: &[&str]| paths.iter().find_map(|p| input.pointer(p)?.as_str().filter(|s| !s.is_empty()));
    let name = text(&["/hook_event_name", "/hookEventName"])?;
    let dialect = if input.get("hookEventName").is_some() {
        Dialect::Antigravity
    } else if input.get("cursor_version").is_some() {
        Dialect::Cursor
    } else if input.get("timestamp").is_some() || matches!(name, "BeforeTool" | "AfterTool" | "AfterAgent") {
        Dialect::Gemini
    } else if input.get("turn_id").is_some() {
        Dialect::Codex
    } else {
        Dialect::Claude
    };
    let cwd = PathBuf::from(text(&["/cwd", "/workspacePaths/0", "/workspace_roots/0"])?);
    let tool = || read_tool(input, &cwd);
    let moment = match name {
        "SessionStart" | "sessionStart" => Moment::Begin,
        "PreToolUse" | "preToolUse" | "BeforeTool" => Moment::Before(tool()),
        "PostToolUse" | "postToolUse" | "AfterTool" => Moment::After(tool()),
        "Stop" | "stop" | "SubagentStop" | "AfterAgent" => {
            let is_set = |key: &str| input.get(key).is_some_and(|v| v.as_bool() == Some(true) || v.as_u64() > Some(0));
            Moment::End { again: ["stop_hook_active", "continuationActive", "loop_count"].into_iter().any(is_set) }
        }
        _ => return None,
    };
    Some(Event {
        dialect,
        name: name.into(),
        moment,
        session: text(&["/conversationId", "/conversation_id", "/session_id"])?.into(),
        helper: text(&["/agent_id"]).map(str::to_string),
        model: text(&["/model", "/modelName"]).map(str::to_string),
        cwd,
        result: input.get("result").and_then(Value::as_str).map(str::to_string),
    })
}

fn read_tool(input: &Value, cwd: &Path) -> Tool {
    let name = input.get("tool_name").or(input.pointer("/toolCall/name")).and_then(Value::as_str).unwrap_or_default();
    let args = input.get("tool_input").or(input.pointer("/toolCall/args")).unwrap_or(&Value::Null);
    let text = |keys: &[&str]| keys.iter().find_map(|k| args.get(k)?.as_str());
    let path = text(&["file_path", "Path", "absolute_path", "notebook_path", "path"]).map(|p| resolve(cwd, p));
    match (name, path) {
        // Antigravity calls them all through one tool.
        ("call_mcp_tool", _) if args["ServerName"] == "knujia" => Tool::Knujia(args["Arguments"].clone()),
        (name, _) if name.starts_with("mcp__knujia__") || name.starts_with("mcp_knujia_") => Tool::Knujia(args.clone()),
        ("apply_patch", _) => Tool::Edit { paths: patched(text(&["command", "patch", "input"]).unwrap_or_default(), cwd), old: None },
        ("Read" | "read_file", Some(path)) => Tool::Read { path, lines: lines_read(input, args) },
        ("Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Delete" | "write_file" | "replace" | "edit_file", Some(path)) => {
            Tool::Edit { paths: vec![path], old: text(&["old_string", "Target"]).map(str::to_string) }
        }
        ("Bash" | "Shell" | "run_shell_command" | "run_command", _) => Tool::Shell(text(&["command", "CommandLine"]).unwrap_or_default().into()),
        _ => Tool::Other,
    }
}

/// Which files a patch in Codex's format touches.
fn patched(patch: &str, cwd: &Path) -> Vec<PathBuf> {
    let file = |line: &str| ["Update File: ", "Add File: ", "Delete File: ", "Move to: "].iter().find_map(|what| Some(resolve(cwd, line.strip_prefix("*** ")?.strip_prefix(what)?.trim())));
    patch.lines().filter_map(file).collect()
}

/// Which lines were read, or `None` for the whole file.
fn lines_read(input: &Value, args: &Value) -> Option<(u32, u32)> {
    let number = |value: Option<&Value>| value.and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let shown = input.pointer("/tool_response/file");
    let shown = shown.and_then(|f| Some((number(f.get("startLine"))?, number(f.get("numLines"))?, number(f.get("totalLines"))?)));
    if let Some((from, count, all)) = shown {
        return (count < all).then(|| (from.max(1), (from + count).saturating_sub(1).max(1)));
    }
    let arg = |keys: [&str; 3]| keys.iter().find_map(|k| number(args.get(k)));
    let from = arg(["offset", "StartLine", "start_line"]);
    let to = arg(["EndLine", "end_line", ""]).or_else(|| Some(from.unwrap_or(1).saturating_add(arg(["limit", "", ""])?).saturating_sub(1)));
    (from.is_some() || to.is_some()).then(|| (from.unwrap_or(1).max(1), to.unwrap_or(u32::MAX)))
}

impl Dialect {
    /// Whether the program itself tells the MCP server which conversation a call comes from.
    fn names_caller(self) -> bool {
        self == Dialect::Codex
    }

    fn listens_before_a_tool(self) -> bool {
        matches!(self, Dialect::Claude | Dialect::Codex)
    }

    fn write(self, event: &Event, say: Say) -> Value {
        let ended = matches!(event.moment, Moment::End { .. });
        let specific = |key: &str, value: Value| json!({ "hookSpecificOutput": { "hookEventName": event.name, key: value } });
        match (self, say) {
            (Dialect::Claude | Dialect::Codex, Say::Stop(why)) if ended => json!({ "decision": "block", "reason": why }),
            (Dialect::Claude | Dialect::Codex, Say::Stop(why)) => {
                json!({ "hookSpecificOutput": { "hookEventName": event.name, "permissionDecision": "deny", "permissionDecisionReason": why } })
            }
            (Dialect::Claude | Dialect::Codex, Say::Change(args)) => specific("updatedInput", args),
            (Dialect::Claude | Dialect::Codex | Dialect::Gemini, Say::Tell(text)) => specific("additionalContext", text.into()),

            (Dialect::Gemini, Say::Stop(why)) => json!({ "decision": "deny", "reason": why }),
            (Dialect::Gemini, Say::Change(args)) => specific("tool_input", args),

            (Dialect::Antigravity, Say::Stop(why)) => json!({ "decision": if ended { "continue" } else { "deny" }, "reason": why }),
            (Dialect::Antigravity, Say::Change(args)) => json!({ "overwrite": { "Arguments": args } }),
            // After a tool it ignores new steps, but the result can be written anew.
            (Dialect::Antigravity, Say::Tell(text)) => match &event.result {
                Some(result) => json!({ "overwriteResult": format!("{result}\n\n{text}") }),
                None => json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] }),
            },

            (Dialect::Cursor, Say::Stop(why)) if ended => json!({ "followup_message": why }),
            (Dialect::Cursor, Say::Stop(why)) => json!({ "permission": "deny", "agent_message": why }),
            (Dialect::Cursor, Say::Change(args)) => json!({ "permission": "allow", "updated_input": args }),
            (Dialect::Cursor, Say::Tell(text)) => json!({ "additional_context": text }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the programs really send, as recorded from them, without what we don't use.
    fn event(input: Value) -> Event {
        read(&input).unwrap()
    }

    fn claude(event_name: &str, more: Value) -> Event {
        let mut input = json!({ "session_id": "b246", "cwd": "/p", "permission_mode": "acceptEdits", "model": "claude-haiku-5-5", "hook_event_name": event_name });
        input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        event(input)
    }

    #[test]
    fn claude_code_is_understood() {
        assert_eq!(claude("SessionStart", json!({ "source": "compact" })).moment, Moment::Begin);
        let read = |args: Value, file: Value| match claude("PostToolUse", json!({ "tool_name": "Read", "tool_input": args, "tool_response": { "type": "text", "file": file } })).moment {
            Moment::After(Tool::Read { path, lines }) if path == Path::new("/p/a.txt") => lines,
            other => panic!("{other:?}"),
        };
        assert_eq!(read(json!({ "file_path": "/p/a.txt" }), json!({ "startLine": 1, "numLines": 3, "totalLines": 3 })), None);
        // Without a limit it still shows only the beginning of a long file.
        assert_eq!(read(json!({ "file_path": "/p/a.txt" }), json!({ "startLine": 1, "numLines": 2000, "totalLines": 9000 })), Some((1, 2000)));
        assert_eq!(read(json!({ "file_path": "/p/a.txt", "offset": 10, "limit": 5 }), Value::Null), Some((10, 14)));

        let edit = claude("PreToolUse", json!({ "tool_name": "Edit", "tool_input": { "file_path": "/p/a.txt", "old_string": "x", "new_string": "y" } }));
        assert_eq!(edit.moment, Moment::Before(Tool::Edit { paths: vec!["/p/a.txt".into()], old: Some("x".into()) }));
        let helper = claude("PreToolUse", json!({ "agent_id": "a91", "tool_name": "mcp__knujia__start", "tool_input": { "title": "x" } }));
        assert_eq!((helper.session().as_str(), helper.dialect, helper.moment), ("b246/a91", Dialect::Claude, Moment::Before(Tool::Knujia(json!({ "title": "x" })))));
        assert_eq!(claude("Stop", json!({ "stop_hook_active": true })).moment, Moment::End { again: true });
    }

    #[test]
    fn codex_is_understood() {
        let codex = |name: &str, tool: &str, command: &str| event(json!({ "session_id": "01a2", "turn_id": "01a3", "cwd": "/p", "model": "gpt-6.3-astra", "hook_event_name": name, "tool_name": tool, "tool_input": { "command": command } }));
        let patch = codex("PreToolUse", "apply_patch", "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b/c.txt\n@@\n hello\n+world\n*** Add File: /q/d\n+x\n*** End Patch");
        assert_eq!(patch.dialect, Dialect::Codex);
        assert_eq!(patch.moment, Moment::Before(Tool::Edit { paths: vec!["/p/a.txt".into(), "/p/b/c.txt".into(), "/q/d".into()], old: None }));
        assert_eq!(codex("PostToolUse", "Bash", "cat a.txt").moment, Moment::After(Tool::Shell("cat a.txt".into())));
    }

    #[test]
    fn antigravity_is_understood() {
        let agy = |name: &str, more: Value| {
            let mut input = json!({ "conversationId": "faac", "rootConversationId": "faac", "cwd": "/p", "modelName": "gemini-4-neon-high", "hookEventName": name });
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            event(input)
        };
        let call = agy("PreToolUse", json!({ "toolCall": { "name": "call_mcp_tool", "args": { "Arguments": { "title": "x" }, "ServerName": "knujia", "ToolName": "start" } } }));
        assert_eq!((call.moment, call.session.as_str(), call.model.as_deref()), (Moment::Before(Tool::Knujia(json!({ "title": "x" }))), "faac", Some("gemini-4-neon-high")));
        let read = agy("PostToolUse", json!({ "result": "hello", "error": "", "toolCall": { "name": "read_file", "args": { "Path": "/p/a.txt" } } }));
        assert_eq!(read.moment, Moment::After(Tool::Read { path: "/p/a.txt".into(), lines: None }));
        assert_eq!(read.dialect.write(&read, Say::Tell("news".into())), json!({ "overwriteResult": "hello\n\nnews" }));
        assert_eq!(agy("Stop", json!({ "continuationActive": false })).moment, Moment::End { again: false });
    }

    #[test]
    fn the_others_are_told_apart() {
        let gemini = event(json!({ "session_id": "g", "cwd": "/p", "timestamp": "2026-12-30", "hook_event_name": "BeforeTool", "tool_name": "replace", "tool_input": { "file_path": "a", "old_string": "b" } }));
        assert_eq!((gemini.dialect, gemini.moment), (Dialect::Gemini, Moment::Before(Tool::Edit { paths: vec!["/p/a".into()], old: Some("b".into()) })));
        let cursor = event(json!({ "conversation_id": "c", "cursor_version": "3", "workspace_roots": ["/p"], "hook_event_name": "stop", "loop_count": 1 }));
        assert_eq!((cursor.dialect, cursor.moment, cursor.cwd), (Dialect::Cursor, Moment::End { again: true }, "/p".into()));
        assert_eq!(read(&json!({ "hook_event_name": "Notification", "session_id": "x", "cwd": "/" })), None);
    }

    #[test]
    fn a_piece_of_text_has_lines() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "a\nb\nc\nd\n").unwrap();
        assert_eq!(lines_of(file.path(), "b\nc\n"), Some((2, 3)));
        assert_eq!(lines_of(file.path(), "d"), Some((4, 4)));
        assert_eq!((lines_of(file.path(), "x"), lines_of(file.path(), "")), (None, None));
    }
}
