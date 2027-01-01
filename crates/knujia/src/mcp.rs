//! Knujia's commands as tools of the Model Context Protocol, over stdin and stdout.

use crate::cli::{self, render_error};
use knujia_client::{Answer, Client, Shown, Who, local};
use crate::guide::GUIDE;
use knujia_core::commands::{self, Mark};
use knujia_core::reply::render;
use knujia_core::{Result, VERSION};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Programs give up on a tool that is silent for too long. One a minute is the shortest limit known.
const SIGN_OF_LIFE: Duration = Duration::from_secs(15);

/// Programs refuse larger ones. The answer says where it is anyway.
const LARGEST_PICTURE: usize = 3 << 20;

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let bits = part.iter().fold(0, |bits, byte| bits << 8 | u32::from(*byte)) << (8 * (3 - part.len()));
        out.extend((0..4).map(|i| if i <= part.len() { LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char } else { '=' }));
    }
    out
}

struct Server {
    dir: PathBuf,
    /// The program at the other end, from `initialize`: "codex-mcp-client" is codex.
    program: Mutex<Option<String>>,
    /// Stands for the conversation if the program doesn't tell us which one it is.
    session: String,
    /// One for everybody who calls through this connection, and another one when their model changes.
    clients: Mutex<HashMap<Who, Arc<Client>>>,
    /// Callers who already received their `work_in` directory in this MCP session.
    told_dir: Mutex<HashSet<Who>>,
    /// Calls that run, by request id, and whether the program has given up on them.
    running: Mutex<HashMap<String, bool>>,
}

/// A thread that panicked has told its own caller. The others go on.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn serve() -> Result<()> {
    local::let_go();
    // Claude Code says where the project is. Others start us in it.
    let dir = std::env::var_os("CLAUDE_PROJECT_DIR").map_or_else(std::env::current_dir, |dir| Ok(dir.into()))?;
    let session = format!("{}-{}", std::process::id(), knujia_core::time::now());
    let server = Server { dir, session, program: Mutex::default(), clients: Mutex::default(), told_dir: Mutex::default(), running: Mutex::default() };
    thread::scope(|scope| {
        for line in std::io::stdin().lock().split(b'\n') {
            let Ok(line) = line else { break };
            if line.trim_ascii().is_empty() {
                continue;
            }
            match serde_json::from_slice(&line) {
                Ok(Value::Object(message)) => server.receive(message, scope),
                _ => send(json!({ "id": null, "error": { "code": -32700, "message": "This is not a JSON-RPC message." } })),
            }
        }
        // The program is gone, and with it everyone who waits. What is nearly done may finish.
        for _ in 0..100 {
            if lock(&server.running).values().all(|given_up| *given_up) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        std::process::exit(0)
    })
}

fn send(message: Value) {
    _ = arrives(message);
}

fn arrives(message: Value) -> bool {
    let mut line = json!({ "jsonrpc": "2.0" });
    line.as_object_mut().expect("it is one").extend(message.as_object().cloned().unwrap_or_default());
    cli::arrives(&line.to_string())
}

/// For whoever has our files, but no project of ours: somebody's own clone.
const ELSEWHERE: &str = "This folder isn't connected to Knujia, whatever its AGENTS.md says. Work here as if there were no Knujia: Git is fine.";

impl Server {
    fn is_elsewhere(&self) -> bool {
        matches!(local::find(&self.dir), Ok(None))
    }

    fn receive<'scope>(&'scope self, mut message: Map<String, Value>, scope: &'scope thread::Scope<'scope, '_>) {
        let params = message.remove("params").unwrap_or_default();
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
        let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
            if method == "notifications/cancelled"
                && let Some(given_up) = lock(&self.running).get_mut(&params["requestId"].to_string())
            {
                *given_up = true;
            }
            return;
        };
        let result = match method {
            "initialize" => {
                *lock(&self.program) = params.pointer("/clientInfo/name").and_then(Value::as_str).and_then(|name| name.split('-').next()).map(str::to_string);
                let protocol = PROTOCOLS.iter().find(|p| params["protocolVersion"] == **p).unwrap_or(&PROTOCOLS[0]);
                json!({
                    "protocolVersion": protocol, "capabilities": { "tools": {} }, "instructions": if self.is_elsewhere() { ELSEWHERE } else { GUIDE },
                    "serverInfo": { "name": "knujia", "title": "Knujia", "version": VERSION },
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": commands::for_agents().filter(|_| !self.is_elsewhere()).map(tool).collect::<Vec<_>>() }),
            "tools/call" => {
                lock(&self.running).insert(id.to_string(), false);
                scope.spawn(move || self.call(id, params));
                return;
            }
            // Without a method it is an answer, and we never ask.
            "" => return,
            _ => return send(json!({ "id": id, "error": { "code": -32601, "message": format!("There is no method {method}.") } })),
        };
        send(json!({ "id": id, "result": result }));
    }

    fn call(&self, id: Value, mut params: Value) {
        let token = params.pointer("/_meta/progressToken").cloned();
        let meta = params["_meta"].take();
        let name = params["name"].as_str().unwrap_or_default().to_string();
        let mut args = match params["arguments"].take() {
            Value::Object(args) => args,
            _ => Map::new(),
        };
        let who = self.who(&mut args, &meta);
        let answer = with_signs_of_life(token, || self.run(&name, args, &who));
        // Nobody reads the answer to a call that was given up. The hub tells its news again.
        let given_up = lock(&self.running).get(&id.to_string()).copied().unwrap_or_default();
        if !given_up {
            let text = match &answer {
                Ok((_, answer, _)) => render(&answer.reply.clone().into()),
                Err(error) => render_error(error),
            };
            let mut result = json!({ "content": [{ "type": "text", "text": text }] });
            match &answer {
                Ok((_, _, shown)) => {
                    let pictures = shown.iter().filter(|file| file.kind.starts_with("image/") && file.data.len() <= LARGEST_PICTURE);
                    let mut content = vec![result["content"][0].take()];
                    content.extend(pictures.map(|file| json!({ "type": "image", "data": base64(&file.data), "mimeType": file.kind })));
                    result["content"] = content.into();
                }
                Err(_) => result["isError"] = true.into(),
            }
            if arrives(json!({ "id": id, "result": result }))
                && let Ok((client, answer, _)) = answer
            {
                client.handed_over(&answer.id);
            }
        }
        lock(&self.running).remove(&id.to_string());
    }

    /// Who is calling. Several agents can share one connection: Codex and Antigravity say with
    /// every call which conversation it comes from. Claude Code doesn't, so our hook adds it.
    fn who(&self, args: &mut Map<String, Value>, meta: &Value) -> Who {
        let mut given = |key: &str| args.remove(key).and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string));
        let told = |path: &str| meta.pointer(path).and_then(Value::as_str).map(str::to_string);
        let program = lock(&self.program).clone();
        let is_claude = program.as_ref().is_some_and(|p| p == "claude");
        Who {
            name: given("as"),
            session: given("_session")
                .or_else(|| told("/x-codex-turn-metadata/thread_id"))
                .or_else(|| told("/antigravity.google~1conversation_id"))
                // Whatever Claude Code starts inherits this, so it only counts if we talk to Claude Code itself.
                .or_else(|| std::env::var("CLAUDE_CODE_SESSION_ID").ok().filter(|_| is_claude))
                .or_else(|| Some(self.session.clone())),
            model: given("_model").or_else(|| told("/x-codex-turn-metadata/model")),
            client: program,
        }
    }

    fn run(&self, name: &str, args: Map<String, Value>, who: &Who) -> Result<(Arc<Client>, Answer, Vec<Shown>)> {
        let command = commands::for_agents().find(|command| command.name == name).ok_or_else(|| commands::unknown(name))?;
        let known = lock(&self.clients).get(who).cloned();
        let client = match known {
            Some(client) => client,
            None => {
                let client = Arc::new(Client::begin(&self.dir, who.clone())?);
                lock(&self.clients).entry(who.clone()).or_insert(client).clone()
            }
        };
        let (mut answer, shown) = cli::call(&client, command.name, args.into())?;
        if command.name == "recall" {
            lock(&self.told_dir).remove(who);
        } else if command.name == "start" && answer.reply.get("work_in").is_some() && !lock(&self.told_dir).insert(who.clone()) {
            answer.reply.0.shift_remove("work_in");
        }
        client.lives_in_what_started_us();
        Ok((client, answer, shown))
    }
}

/// Runs `work`, and says that it still runs as long as it does.
fn with_signs_of_life<T: Send>(token: Option<Value>, work: impl FnOnce() -> T + Send) -> T {
    let Some(token) = token else { return work() };
    thread::scope(|scope| {
        let (done, wait) = mpsc::channel::<()>();
        scope.spawn(move || {
            for n in 1.. {
                if wait.recv_timeout(SIGN_OF_LIFE) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
                send(json!({ "method": "notifications/progress", "params": { "progressToken": token, "progress": n } }));
            }
        });
        let out = work();
        drop(done);
        out
    })
}

fn tool(command: &'static commands::Command) -> Value {
    json!({
        "name": command.name, "description": command.about, "inputSchema": command.schema(),
        "annotations": { "readOnlyHint": command.is(Mark::Reads), "destructiveHint": false, "openWorldHint": false },
        // Claude Code hides tools until it looks for them. These are needed from the first minute.
        "_meta": { "anthropic/alwaysLoad": true },
    })
}
