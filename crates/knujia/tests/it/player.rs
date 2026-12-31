//! Agents as they really are: a directory on a disk, a command line, and a program that speaks MCP.

use crate::hints;
use crate::world::World;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// Much longer than anything takes, because the computer may be busy with something else.
pub const PATIENCE: Duration = Duration::from_secs(300);

/// What a command said, and whether it was content.
#[derive(Debug)]
pub struct Said {
    pub reply: Value,
    pub ok: bool,
}

impl World {
    pub fn person(&self) -> Player<'_> {
        Player { world: self, name: None, dir: self.dir.clone() }
    }

    /// An agent. It has a directory as soon as it has called something.
    pub fn agent(&self, name: &str) -> Player<'_> {
        Player { world: self, name: Some(name.into()), dir: self.desk(name) }
    }

    /// The files on trunk, as the person's folder has them.
    pub fn trunk(&self) -> BTreeMap<String, String> {
        self.person().ok(&["save"]);
        self.person().files()
    }

    /// The process that is the hub now, whoever started it. Only whoever has the file locked is a hub: the
    /// number that a killed one leaves behind may be anybody's, such as a program of the person.
    pub fn hub_process(&self) -> Option<u32> {
        let mut file = fs::File::open(self.home().join("hub/hub.pid")).ok()?;
        if !matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)) {
            return None;
        }
        let mut pid = String::new();
        file.read_to_string(&mut pid).ok()?;
        pid.trim().parse().ok().filter(|pid| *pid > 1)
    }

    /// Pulls the plug: the hub has no chance to do anything any more.
    pub fn kill_hub(&self) {
        self.hub_process().into_iter().for_each(kill);
    }
}

pub fn kill(pid: u32) {
    _ = Command::new("/bin/kill").args(["-9", &pid.to_string()]).stderr(Stdio::null()).status();
    wait_for("a process to end", || !is_alive(pid));
}

pub fn is_alive(pid: u32) -> bool {
    let out = Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    // One that has ended and that nobody has asked about is a Z.
    let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}

pub fn wait_for(what: &str, mut is: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is() {
        assert!(begun.elapsed() < PATIENCE, "waited for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Somebody with a directory, who uses the command line.
pub struct Player<'w> {
    pub world: &'w World,
    pub name: Option<String>,
    pub dir: PathBuf,
}

impl Player<'_> {
    pub fn command(&self, words: &[&str]) -> Command {
        let mut command = self.world.command();
        // An agent that is new has no directory yet.
        if self.dir.exists() {
            command.current_dir(&self.dir);
        }
        command.args(words).stdin(Stdio::null());
        if let Some(name) = &self.name {
            command.args(["--as", name]);
        }
        command
    }

    pub fn say(&self, words: &[&str]) -> Said {
        let out = self.command(words).arg("--json").output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let reply = serde_json::from_str(&text).unwrap_or_else(|_| json!(text + &String::from_utf8_lossy(&out.stderr)));
        hints::check(&reply);
        Said { reply, ok: out.status.success() }
    }

    /// A command that must go well.
    pub fn ok(&self, words: &[&str]) -> Value {
        let said = self.say(words);
        assert!(said.ok, "{:?} {words:?}: {:#}", self.name, said.reply);
        said.reply
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.join(path)).unwrap_or_else(|e| panic!("{:?} {path}: {e}", self.name))
    }

    pub fn edit(&self, path: &str, from: &str, to: &str) {
        let text = self.read(path);
        assert!(text.contains(from), "{path} has no {from}: {text}");
        self.write(path, &text.replacen(from, to, 1));
    }

    pub fn files(&self) -> BTreeMap<String, String> {
        fn below(at: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(at).unwrap().map(Result::unwrap) {
                let path = format!("{prefix}{}", entry.file_name().to_str().unwrap());
                if path == ".knujia" {
                    continue;
                } else if entry.file_type().unwrap().is_dir() {
                    below(&entry.path(), &format!("{path}/"), out);
                } else {
                    out.insert(path, String::from_utf8_lossy(&fs::read(entry.path()).unwrap()).into_owned());
                }
            }
        }
        let mut out = BTreeMap::new();
        below(&self.dir, "", &mut out);
        out
    }

    pub fn start(&self, title: &str) -> Value {
        self.ok(&["start", title])
    }

    pub fn land(&self, summary: &str) -> Value {
        self.ok(&["land", summary, "Because."])
    }
}

/// An agent's program that speaks MCP with ours.
pub struct Mcp {
    pub child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    count: u64,
}

impl Mcp {
    /// `program` is what the program says it is, such as "claude-code".
    pub fn new(world: &World, program: &str) -> Mcp {
        let mut child = world.command().arg("mcp").stderr(Stdio::inherit()).spawn().unwrap();
        let (to, from) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut mcp = Mcp { child, to, from, count: 0 };
        mcp.ask("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": program, "version": "1" } }));
        mcp.send(json!({ "method": "notifications/initialized" }));
        mcp
    }

    pub fn send(&mut self, mut message: Value) {
        message["jsonrpc"] = "2.0".into();
        writeln!(self.to, "{message}").unwrap();
    }

    /// Asks, and gives the id of the question.
    pub fn begin(&mut self, method: &str, params: Value) -> u64 {
        self.count += 1;
        self.send(json!({ "id": self.count, "method": method, "params": params }));
        self.count
    }

    /// The next answer, whichever question it is for.
    pub fn next(&mut self) -> Value {
        loop {
            let mut line = String::new();
            assert!(self.from.read_line(&mut line).unwrap() > 0, "the program has ended");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message.get("id").is_some() && message.get("method").is_none() {
                return message;
            }
        }
    }

    pub fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params);
        let answer = self.next();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Calls a tool. The text it gave, and whether it went well.
    pub fn tool(&mut self, name: &str, args: Value, meta: Value) -> (String, bool) {
        let mut params = json!({ "name": name, "arguments": args });
        if !meta.is_null() {
            params["_meta"] = meta;
        }
        let answer = self.ask("tools/call", params);
        let result = &answer["result"];
        (result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}")).into(), result["isError"] != json!(true))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        _ = self.child.kill();
        _ = self.child.wait();
    }
}
