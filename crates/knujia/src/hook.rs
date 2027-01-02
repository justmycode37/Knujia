//! What an agent's program calls at certain moments: `knujia hook`. This is how news reaches an
//! agent that doesn't ask, and how it is kept from old habits.
//!
//! The programs speak three dialects of nearly the same language. `read` understands all of them,
//! `Dialect::write` answers in the right one, and what happens in between knows of none.

use knujia_client::{Client, Who};
use knujia_client::local::quoted;
use crate::shell::{self, resolve};
use knujia_core::objects::MAX_FILE;
use knujia_core::reply::{Reply, render};
use knujia_core::wire::Read;
use knujia_core::{Hash, Result};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Dialect {
    Claude,
    Codex,
    Antigravity,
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
    Edit(PathBuf),
    /// Codex edits with patches, and names many files in one.
    Patch(String),
    /// A command, and what else the program was asked to do with it.
    Shell(String, Value),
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
    /// Do it with these arguments, and know this.
    Change(Value, Option<String>),
}

/// Never in the way: whatever goes wrong in here, the agent goes on as if we weren't there.
pub fn run() {
    let mut input = vec![];
    if std::io::Read::read_to_end(&mut std::io::stdin(), &mut input).is_err() {
        return;
    }
    let Some(event) = serde_json::from_slice(&input).ok().and_then(|input: Value| read(&input)) else { return };
    if let Ok(Some(answer)) = Hook::new(&event).and_then(|hook| hook.decide(&event)) {
        let is_told = crate::cli::arrives(&event.dialect.write(&event, answer.say).to_string());
        if let Some((client, id)) = answer.from
            && is_told
        {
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
    /// Memoized `client.has_files()` for this hook invocation; cleared when `first_look` runs.
    has_files: Cell<Option<bool>>,
}

impl Hook {
    fn new(event: &Event) -> Result<Hook> {
        // Later the agent may only look around in the directory of another.
        let by_directory = if event.moment == Moment::Begin { Client::begin } else { Client::find };
        let find = |session: String, model: Option<String>| by_directory(&event.cwd, Who { session: Some(session), model, ..Who::default() });
        let own = find(event.session(), event.model.clone())?;
        own.lives_in_what_started_us();
        if own.agent().is_some() || event.helper.is_none() {
            let desk = own.agent().map(|_| own.dir().to_path_buf());
            return Ok(Hook { is_agent: desk.is_some(), desk, client: own, has_files: Cell::new(None) });
        }
        // A helper works in the directory of the agent that called it, but what it reads isn't in
        // the agent's head, and news for the agent would be lost on it.
        // Nor does it run on the same model.
        let parent = find(event.session.clone(), None)?;
        parent.lives_in_what_started_us();
        Ok(Hook { desk: parent.agent().map(|_| parent.dir().to_path_buf()), is_agent: false, client: parent, has_files: Cell::new(None) })
    }

    /// An agent gets its copy of the project with its first look into it, or it reads everything in
    /// the person's folder and then once more in its own. Nobody gets one for a chat.
    fn first_look(&mut self, event: &Event) -> Result<Option<String>> {
        let looks = matches!(event.moment, Moment::Before(Tool::Shell(..) | Tool::Read { .. } | Tool::Edit(_) | Tool::Patch(_)));
        if !looks || self.desk.is_some() || event.helper.is_some() || event.dialect == Dialect::Antigravity || self.client.dir() != self.client.project_dir() {
            return Ok(None);
        }
        self.has_files.set(None);
        let (answer, _) = crate::cli::call(&self.client, "recall", json!({}))?;
        (self.desk, self.is_agent) = (self.client.agent().map(|_| self.client.dir().to_path_buf()), true);
        self.has_files.set(None);
        Ok(Some(render(&answer.reply.into())))
    }

    fn decide(mut self, event: &Event) -> Result<Option<Said>> {
        let news = self.first_look(event)?;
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
                    just(Say::Change(args.into(), None))
                }
                _ => Ok(None),
            },
            Moment::Before(Tool::Shell(line, args)) => {
                // Every part of it runs in the agent's own copy, or a script would write into the
                // person's files, and tests would run on them. Where it stands and where it goes first
                // are easy to change. How Antigravity changes a command hasn't been tried.
                let here = self.own_file(&event.cwd);
                let goes = shell::goes_to(line).and_then(|(to, rest)| {
                    let to = resolve(&event.cwd, &to);
                    Some((self.own_file(&to).or(here.is_some().then_some(to))?, rest))
                });
                let ways = [goes, here.map(|own| (own, line.as_str()))].into_iter().flatten();
                let own = ways.filter(|_| event.dialect != Dialect::Antigravity).find(|(own, _)| own.is_dir());
                let (dir, line) = own.as_ref().map_or((&event.cwd, line.as_str()), |(own, rest)| (own, rest));
                let runs = shell::runs(line, dir);
                if let Some((_, what)) = runs.iter().filter_map(shell::git_change).find(|(dir, _)| self.client.in_project(dir).is_some()) {
                    let instead = match self.desk {
                        Some(_) => "Every edit is saved by itself, save brings in what others did, land puts your work on trunk.",
                        None => "Call Knujia's tool start first: it gives you a directory of your own, and land puts what you do there on trunk.",
                    };
                    return just(Say::Stop(format!("No {what} here: this project is versioned with Knujia. {instead}")));
                }
                // What can't be changed for sure is refused.
                let there = runs.iter().filter(|run| run.dir != *dir).find_map(|run| self.own_file(&run.dir).filter(|own| own.is_dir()));
                let there = there.map(|own| format!("A cd in this leads out of your own copy. Go to the same place there: cd {}", quoted(&own.to_string_lossy())));
                let root = self.desk.as_ref().filter(|_| self.inside(dir).is_some() && shell::asks_for_the_root(line));
                let there = there.or_else(|| Some(format!("Git's root isn't your own copy, which is {}", root?.display())));
                match there.or_else(|| runs.iter().flat_map(shell::files_written).find_map(|path| self.wrong_place(&path))) {
                    Some(reason) => just(Say::Stop(reason)),
                    None if own.is_some() && !shell::does_nothing(line) => {
                        let mut args = args.clone();
                        // What stands in front of "&" goes into the background as one, with the cd, and
                        // the rest would run in the person's folder. Claude Code knows where a command
                        // runs only behind "&&", and asks the person about every other one.
                        let then = if shell::may_run_behind(line) { " || exit\n" } else { " && " };
                        args["command"] = format!("cd {}{then}{line}", quoted(&dir.to_string_lossy())).into();
                        just(Say::Change(args, news))
                    }
                    None => news.map_or(Ok(None), |news| just(Say::Tell(news))),
                }
            }
            Moment::Before(Tool::Edit(path)) => self.wrong_place(path).map_or(Ok(None), |reason| just(Say::Stop(reason))),
            // Like a command: Codex names files from where it stands, and that never changes.
            Moment::Before(Tool::Patch(patch)) => {
                let (files, own) = patched(patch, &event.cwd, |path| self.own_file(&path));
                match files.iter().find_map(|path| self.wrong_place(path)) {
                    Some(reason) => just(Say::Stop(reason)),
                    None if own != *patch => just(Say::Change(json!({ "command": own }), news)),
                    None => news.map_or(Ok(None), |news| just(Say::Tell(news))),
                }
            }
            Moment::Before(Tool::Read { .. }) => news.map_or(Ok(None), |news| just(Say::Tell(news))),
            Moment::After(Tool::Knujia(_)) if self.is_agent => Ok(None),
            Moment::After(tool) if self.is_agent => {
                let read = self.reads(tool, &event.cwd);
                let touched = match tool {
                    Tool::Read { .. } | Tool::Other => Some(vec![]),
                    Tool::Edit(path) => Some(self.inside(path).into_iter().collect()),
                    Tool::Patch(patch) => Some(patched(patch, &event.cwd, |path| self.own_file(&path)).0.iter().filter_map(|p| self.inside(p)).collect()),
                    Tool::Shell(..) | Tool::Knujia(_) => None,
                };
                self.ask(json!({ "moment": "after" }), read, touched, Say::Tell)
            }
            Moment::End { again: false } if self.is_agent => self.ask(json!({ "moment": "end" }), vec![], None, Say::Stop),
            Moment::Before(_) | Moment::After(_) | Moment::End { .. } => Ok(None),
        }
    }

    fn ask(self, args: Value, read: Vec<Read>, touched: Option<Vec<String>>, say: fn(String) -> Say) -> Result<Option<Said>> {
        let answer = self.client.hook(args, read, touched)?;
        self.tell(answer.reply, answer.id, say)
    }

    fn tell(self, reply: Reply, id: String, say: fn(String) -> Say) -> Result<Option<Said>> {
        let has_news = reply.get("news").is_some();
        let text = render(&reply.into());
        Ok((!text.is_empty()).then(|| Said { say: say(text), from: has_news.then_some((self.client, id)) }))
    }

    /// A path in the caller's own directory, as the project knows it.
    fn inside(&self, path: &Path) -> Option<String> {
        path.strip_prefix(self.desk.as_ref()?).ok()?.to_str().map(str::to_string)
    }

    /// Memoizes `client.has_files()` so multi-file hooks check the index at most once.
    fn has_files(&self) -> bool {
        if let Some(has) = self.has_files.get() {
            return has;
        }
        let has = self.client.has_files();
        self.has_files.set(Some(has));
        has
    }

    /// The caller's own copy of what is in the person's folder, or in a worktree of it. Those are as
    /// old as their commit, and nothing lands from there. Nor from a copy inside of the own one, which
    /// is where `.knujia/agents/ann/a.txt` leads from there.
    fn own_file(&self, path: &Path) -> Option<PathBuf> {
        let desk = self.desk.as_ref()?;
        let same = match path.strip_prefix(desk) {
            Ok(inside) => in_a_copy(inside).filter(|(name, _)| desk.ends_with(name))?.1,
            Err(_) => self.client.in_project(path).filter(|path| !path.starts_with(".knujia"))?,
        };
        self.has_files().then(|| desk.join(same))
    }

    /// Why a file must not be edited from here, if so.
    fn wrong_place(&self, path: &Path) -> Option<String> {
        let own = self.desk.as_ref().and_then(|desk| path.strip_prefix(desk).ok());
        let inside = own.or_else(|| self.client.in_project(path))?;
        let is_hidden = |path: &Path| path.iter().any(|part| part == ".knujia");
        // Behind .knujia/agents/<name>/ it is the same file in somebody else's directory.
        let (whose, same) = match in_a_copy(inside) {
            _ if is_of_the_copy(inside) => return None,
            Some((_, same)) if own.is_some() => ("a copy inside of your own, and nothing is saved there".into(), same),
            Some((name, same)) => (format!("the directory of {name}"), same),
            None if own.is_some() && !is_hidden(inside) => return None,
            None if own.is_some() => ("a .knujia inside of your copy, and nothing is saved there".into(), inside),
            None if self.client.project_dir().join(inside) == path => ("the person's folder".into(), inside),
            None => ("a worktree of Git, and nothing lands from there".into(), inside),
        };
        Some(match &self.desk {
            // Whoever wants to delete a whole directory must not be sent to their own.
            Some(desk) if same == Path::new("") || is_hidden(same) => format!("This is {whose}. You are in your own directory, {}: name what you mean in there.", desk.display()),
            Some(desk) => format!("This is {whose}. Yours has the same file: {}", desk.join(same).display()),
            None => format!("This is {whose}. Call Knujia's tool start first: it gives you a directory of your own."),
        })
    }

    fn reads(&self, tool: &Tool, cwd: &Path) -> Vec<Read> {
        let files = match tool {
            Tool::Read { path, lines } => vec![(path.clone(), *lines)],
            Tool::Shell(line, _) => shell::runs(line, cwd).iter().flat_map(shell::files_read).collect(),
            _ => vec![],
        };
        let read = |(path, lines): (PathBuf, _)| {
            let inside = self.inside(&path)?;
            // Of a pipe there is no end.
            path.metadata().ok().filter(|meta| meta.is_file() && meta.len() <= MAX_FILE)?;
            Some(Read { path: inside, hash: Hash::of(&std::fs::read(&path).ok()?), lines })
        };
        files.into_iter().filter_map(read).collect()
    }
}

/// Whose copy something in a project is in, at any depth, and what it is there.
fn in_a_copy(inside: &Path) -> Option<(String, &Path)> {
    let agents = inside.ancestors().find(|at| at.ends_with(".knujia/agents"))?;
    let mut parts = inside.strip_prefix(agents).ok()?.components();
    Some((parts.next()?.as_os_str().display().to_string(), parts.as_path()))
}

/// What a directory has in its own `.knujia`, such as the list of what stays private.
fn is_of_the_copy(inside: &Path) -> bool {
    inside.starts_with(".knujia") && !inside.starts_with(".knujia/agents")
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
    } else if input.get("turn_id").is_some() {
        Dialect::Codex
    } else {
        Dialect::Claude
    };
    let cwd = PathBuf::from(text(&["/cwd", "/workspacePaths/0"])?);
    let tool = || read_tool(input, &cwd);
    let moment = match name {
        "SessionStart" => Moment::Begin,
        "PreToolUse" => Moment::Before(tool()),
        "PostToolUse" => Moment::After(tool()),
        "Stop" | "SubagentStop" => {
            Moment::End { again: ["stop_hook_active", "continuationActive"].iter().any(|key| input.get(key) == Some(&true.into())) }
        }
        _ => return None,
    };
    Some(Event {
        dialect,
        name: name.into(),
        moment,
        session: text(&["/conversationId", "/session_id"])?.into(),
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
    let path = text(&["file_path", "Path", "notebook_path"]).map(|p| resolve(cwd, p));
    match (name, path) {
        // Antigravity calls them all through one tool.
        ("call_mcp_tool", _) if args["ServerName"] == "knujia" => Tool::Knujia(args["Arguments"].clone()),
        (name, _) if name.starts_with("mcp__knujia__") => Tool::Knujia(args.clone()),
        ("apply_patch", _) => Tool::Patch(text(&["command"]).unwrap_or_default().into()),
        ("Read" | "read_file", Some(path)) => Tool::Read { path, lines: lines_read(input, args) },
        ("Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "write_file" | "edit_file", Some(path)) => Tool::Edit(path),
        ("Bash" | "run_command", _) if let Some(line) = text(&["command", "CommandLine"]) => Tool::Shell(line.into(), args.clone()),
        _ => Tool::Other,
    }
}

/// Which files a patch in Codex's format touches if it touches those that are meant `instead`, and
/// that patch. Its other lines stay as they are, with whatever ends them.
fn patched(patch: &str, cwd: &Path, instead: impl Fn(PathBuf) -> Option<PathBuf>) -> (Vec<PathBuf>, String) {
    const WHAT: [&str; 4] = ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "];
    let mut files = vec![];
    let mut change = |line: &str| {
        let (what, path) = WHAT.iter().find_map(|what| Some((what, resolve(cwd, line.strip_prefix(what)?.trim()))))?;
        let other = instead(path.clone());
        files.push(other.clone().unwrap_or(path));
        Some(format!("{what}{}", other?.display()))
    };
    let lines: Vec<String> = patch.split('\n').map(|line| change(line).unwrap_or_else(|| line.into())).collect();
    (files, lines.join("\n"))
}

/// Which lines were read, or `None` for the whole file.
fn lines_read(input: &Value, args: &Value) -> Option<(u32, u32)> {
    let number = |value: Option<&Value>| value.and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let shown = input.pointer("/tool_response/file");
    let shown = shown.and_then(|f| Some((number(f.get("startLine"))?, number(f.get("numLines"))?, number(f.get("totalLines"))?)));
    if let Some((from, count, all)) = shown {
        return (count < all).then(|| (from.max(1), (from + count).saturating_sub(1).max(1)));
    }
    let arg = |key: &str| number(args.get(key));
    let from = arg("offset").or_else(|| arg("StartLine"));
    let to = arg("EndLine").or_else(|| Some(from.unwrap_or(1).saturating_add(arg("limit")?).saturating_sub(1)));
    (from.is_some() || to.is_some()).then(|| (from.unwrap_or(1).max(1), to.unwrap_or(u32::MAX)))
}

impl Dialect {
    /// Whether the program itself tells the MCP server which conversation a call comes from.
    fn names_caller(self) -> bool {
        self == Dialect::Codex
    }

    fn write(self, event: &Event, say: Say) -> Value {
        let ended = matches!(event.moment, Moment::End { .. });
        let specific = |key: &str, value: Value| json!({ "hookSpecificOutput": { "hookEventName": event.name, key: value } });
        match (self, say) {
            (Dialect::Claude | Dialect::Codex, Say::Stop(why)) if ended => json!({ "decision": "block", "reason": why }),
            (Dialect::Claude | Dialect::Codex, Say::Stop(why)) => {
                json!({ "hookSpecificOutput": { "hookEventName": event.name, "permissionDecision": "deny", "permissionDecisionReason": why } })
            }
            // In Claude Code this "allow" would be a yes in the person's name. Codex wants it, and
            // still asks them and keeps its sandbox.
            (Dialect::Claude | Dialect::Codex, Say::Change(args, more)) => {
                let mut said = specific("updatedInput", args);
                let to = &mut said["hookSpecificOutput"];
                if self == Dialect::Codex {
                    to["permissionDecision"] = "allow".into();
                }
                if let Some(more) = more {
                    to["additionalContext"] = more.into();
                }
                said
            }
            (Dialect::Claude | Dialect::Codex, Say::Tell(text)) => specific("additionalContext", text.into()),

            (Dialect::Antigravity, Say::Stop(why)) => json!({ "decision": if ended { "continue" } else { "deny" }, "reason": why }),
            (Dialect::Antigravity, Say::Change(args, _)) => json!({ "overwrite": { "Arguments": args } }),
            // After a tool it ignores new steps, but the result can be written anew.
            (Dialect::Antigravity, Say::Tell(text)) => match &event.result {
                Some(result) => json!({ "overwriteResult": format!("{result}\n\n{text}") }),
                None => json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] }),
            },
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
        assert_eq!(edit.moment, Moment::Before(Tool::Edit("/p/a.txt".into())));
        let helper = claude("PreToolUse", json!({ "agent_id": "a91", "tool_name": "mcp__knujia__start", "tool_input": { "title": "x" } }));
        assert_eq!((helper.session().as_str(), helper.dialect, helper.moment), ("b246/a91", Dialect::Claude, Moment::Before(Tool::Knujia(json!({ "title": "x" })))));
        assert_eq!(claude("Stop", json!({ "stop_hook_active": true })).moment, Moment::End { again: true });
    }

    #[test]
    fn codex_is_understood() {
        let codex = |name: &str, tool: &str, command: &str| event(json!({ "session_id": "01a2", "turn_id": "01a3", "cwd": "/p", "model": "gpt-6.3-astra", "hook_event_name": name, "tool_name": tool, "tool_input": { "command": command } }));
        let text = "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b/c.txt\n@@\n hello\r\n+*** Add File: no\n*** Add File: /q/d\n+x\n*** End Patch\n";
        let patch = codex("PreToolUse", "apply_patch", text);
        assert_eq!(patch.dialect, Dialect::Codex);
        assert_eq!(patch.moment, Moment::Before(Tool::Patch(text.into())));
        assert_eq!(patched(text, &patch.cwd, |_| None), (vec!["/p/a.txt".into(), "/p/b/c.txt".into(), "/q/d".into()], text.into()));
        let (files, own) = patched(text, &patch.cwd, |path| Some(Path::new("/own").join(path.strip_prefix("/p").ok()?)));
        assert_eq!(files, [Path::new("/own/a.txt"), Path::new("/own/b/c.txt"), Path::new("/q/d")]);
        assert_eq!(own, text.replace("File: a.txt", "File: /own/a.txt").replace("b/c.txt", "/own/b/c.txt"));
        let shell = codex("PreToolUse", "Bash", "ls");
        assert_eq!(shell.dialect.write(&shell, Say::Change(json!({ "command": "pwd" }), None))["hookSpecificOutput"]["permissionDecision"], "allow");
        assert_eq!(codex("PostToolUse", "Bash", "cat a.txt").moment, Moment::After(Tool::Shell("cat a.txt".into(), json!({ "command": "cat a.txt" }))));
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
    fn what_we_do_not_know_is_left_alone() {
        for name in ["Notification", "BeforeTool", "preToolUse"] {
            assert_eq!(read(&json!({ "hook_event_name": name, "session_id": "x", "cwd": "/" })), None);
        }
    }

    #[test]
    fn own_file_memoizes_has_files_across_patches_and_invalidates_on_first_look() {
        use knujia_client::{Person, local};
        use knujia_hub::server::{Server, With};
        use std::fs::{self, File};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let home = tempfile::tempdir().unwrap();
        let hub_dir = tempfile::tempdir().unwrap();
        let project_tmp = tempfile::tempdir().unwrap();
        let project = project_tmp.path().canonicalize().unwrap();
        local::use_home(home.path().to_path_buf()).unwrap();

        let server = Arc::new(Server::open(hub_dir.path()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let token = server.person("tester", None).unwrap();
        local::save_token(&address, &token).unwrap();

        let running = server.clone();
        let thread = std::thread::spawn(move || running.run(vec![listener], With::default()));

        let person = Person::at(&address).unwrap();
        person.create_project("p").unwrap();
        fs::write(project.join("a.txt"), "hello\n").unwrap();
        person.settle_in("p", &project).unwrap();
        let owner = Client::find(&project, Who::default()).unwrap();
        owner.call("land", json!({ "summary": "initial file", "why": "test setup" })).unwrap();

        let mut patch = String::from("*** Begin Patch\n");
        for i in 0..50 {
            patch.push_str(&format!("*** Update File: f{i:02}.txt\n@@\n-old\n+new\n"));
        }
        patch.push_str("*** End Patch\n");

        let before_patch = event(json!({
            "session_id": "memo-session",
            "turn_id": "t1",
            "cwd": project,
            "model": "gpt-6.3-astra",
            "hook_event_name": "PreToolUse",
            "tool_name": "apply_patch",
            "tool_input": { "command": patch },
        }));

        // Part 1: first_look must invalidate any previously cached `has_files == false`.
        let mut fresh = Hook::new(&before_patch).unwrap();
        assert!(fresh.desk.is_none());
        assert!(!fresh.has_files());
        assert_eq!(fresh.has_files.get(), Some(false));
        fresh.first_look(&before_patch).unwrap();
        assert_eq!(fresh.has_files.get(), None);
        let desk = fresh.desk.clone().expect("first_look assigns the agent desk");
        assert_eq!(fresh.own_file(&project.join("a.txt")), Some(desk.join("a.txt")));
        assert_eq!(fresh.has_files.get(), Some(true));

        // Part 2: positive memoization across a 50-file patch.
        // Prime the cache once, then hold the exclusive desk lock AND remove the index on disk.
        // Without memoization, the remaining 49 calls would block on the lock or return None.
        let positive = Hook::new(&before_patch).unwrap();
        assert_eq!(positive.has_files.get(), None);
        assert_eq!(positive.own_file(&project.join("f00.txt")), Some(desk.join("f00.txt")));
        assert_eq!(positive.has_files.get(), Some(true));

        let index_path = desk.join(".knujia/desk/index");
        let saved_index = fs::read(&index_path).unwrap();
        let lock_file = File::options().write(true).open(desk.join(".knujia/desk/lock")).unwrap();
        lock_file.lock().unwrap();
        fs::remove_file(&index_path).unwrap();

        let started = Instant::now();
        let (files, rewritten) = patched(&patch, &project, |path| positive.own_file(&path));
        assert!(started.elapsed() < Duration::from_secs(1), "memoized patch should not hit locked desk");
        assert_eq!(files.len(), 50);
        assert!(files.iter().all(|path| path.starts_with(&desk)));
        assert!(rewritten.contains(&desk.join("f49.txt").display().to_string()));
        drop(lock_file);

        // Part 3: negative memoization across a 50-file patch.
        // With the index still removed, prime `Some(false)`, then restore the index AND hold the lock.
        let negative = Hook::new(&before_patch).unwrap();
        assert_eq!(negative.own_file(&project.join("f00.txt")), None);
        assert_eq!(negative.has_files.get(), Some(false));

        fs::write(&index_path, &saved_index).unwrap();
        let lock_file = File::options().write(true).open(desk.join(".knujia/desk/lock")).unwrap();
        lock_file.lock().unwrap();

        let started = Instant::now();
        let (files, rewritten) = patched(&patch, &project, |path| negative.own_file(&path));
        assert!(started.elapsed() < Duration::from_secs(1), "memoized negative patch should not hit locked desk");
        assert_eq!(files.len(), 50);
        assert!(files.iter().all(|path| path.starts_with(&project) && !path.starts_with(&desk)));
        assert_eq!(rewritten, patch);
        drop(lock_file);

        server.end();
        thread.join().unwrap().unwrap();
    }
}
