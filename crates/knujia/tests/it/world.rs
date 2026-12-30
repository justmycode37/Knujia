//! A real hub, a person's folder with a project, and agents who only have the program.

use crate::command;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command};

pub struct World {
    /// The person's folder.
    pub dir: PathBuf,
    pub address: String,
    hub: Child,
    root: tempfile::TempDir,
}

impl World {
    /// A project named "p" that begins with these files.
    pub fn with(files: &[(&str, &str)]) -> World {
        World::on(&[], files)
    }

    /// The same on a computer with these programs, each a shell script.
    pub fn on(programs: &[(&str, &str)], files: &[(&str, &str)]) -> World {
        let root = tempfile::tempdir().unwrap();
        for (name, script) in programs {
            let file = root.path().join("bin").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, format!("#!/bin/sh\n{script}")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let dir = root.path().canonicalize().unwrap().join("p");
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let (hub, address) = hub(root.path(), "0");
        let world = World { dir, address, hub, root };
        world.ok(&["init", "--hub", &world.address]);
        world
    }

    /// The program, for whoever is in the person's folder.
    pub fn command(&self) -> Command {
        let mut command = command(&self.dir);
        command.env("KNUJIA_HOME", self.root.path().join("home"));
        command
    }

    /// Runs `knujia` as the person, or as whoever `session` is.
    pub fn run(&self, session: Option<&str>, words: &[&str], input: &str) -> (String, bool) {
        let mut child = self.begin(session, words);
        _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        (String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), out.status.success())
    }

    fn begin(&self, session: Option<&str>, words: &[&str]) -> Child {
        let mut command = self.command();
        if let Some(session) = session {
            command.env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", session);
        }
        command.args(words).spawn().unwrap()
    }

    /// Runs `knujia` in another directory next to the project. Only "empty" is empty.
    pub fn run_in(&self, name: &str, words: &[&str]) -> (String, bool) {
        let dir = self.dir.with_file_name(name);
        std::fs::create_dir_all(&dir).unwrap();
        if name != "empty" {
            std::fs::write(dir.join("something"), "").unwrap();
        }
        let out = self.command().current_dir(dir).args(words).output().unwrap();
        (String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), out.status.success())
    }

    /// The person does something that must go well.
    pub fn ok(&self, words: &[&str]) -> String {
        let (said, ok) = self.run(None, words, "");
        assert!(ok, "{words:?}: {said}");
        said
    }

    /// What an agent gets as text from one of our tools, in this conversation.
    pub fn tool(&self, session: &str, name: &str, args: Value) -> (String, bool) {
        let hello = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "clientInfo": { "name": "claude-code" } } });
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let mut server = self.begin(Some(session), &["mcp"]);
        // It stays open until the answer is there: whoever hangs up doesn't get one.
        let mut to = server.stdin.take().unwrap();
        writeln!(to, "{hello}\n{call}").unwrap();
        let said = BufReader::new(server.stdout.take().unwrap()).lines().nth(1).expect("an answer").unwrap();
        drop(to);
        server.wait().unwrap();
        let answer: Value = serde_json::from_str(&said).unwrap_or_else(|e| panic!("{e}: {said}"));
        let result = &answer["result"];
        (result["content"][0]["text"].as_str().unwrap().into(), result["isError"] != true)
    }

    /// What Claude Code gets back when it tells us about one of its tools.
    pub fn hook(&self, session: &str, event: &str, tool: &str, input: Value) -> Value {
        let event = json!({ "hook_event_name": event, "session_id": session, "cwd": self.dir, "model": "claude-opus-5-6", "tool_name": tool, "tool_input": input });
        let (said, ok) = self.run(Some(session), &["hook"], &event.to_string());
        assert!(ok, "{said}");
        if said.is_empty() { Value::Null } else { serde_json::from_str(&said).unwrap_or_else(|e| panic!("{e}: {said}")) }
    }

    /// The hub is gone at once, as if its computer had lost power.
    pub fn kill(&mut self) {
        self.hub.kill().unwrap();
        self.hub.wait().unwrap();
    }

    /// A request as anybody could send it.
    pub fn post(&self, token: &str, path: &str, body: &str) -> (u16, Value) {
        // The hub may refuse a request before it has read all of it. Then the system can throw away
        // what it answered, and only asking again helps.
        let ask = || {
            let mut stream = TcpStream::connect(self.address.strip_prefix("http://").unwrap()).ok()?;
            let head = format!("POST /api/{path} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {token}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len());
            stream.write_all((head + body).as_bytes()).ok()?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer).ok()?;
            Some(answer)
        };
        let answer = (0..50).find_map(|_| ask()).expect("the hub answers");
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), serde_json::from_str(body).unwrap())
    }

    /// The directory of an agent.
    pub fn desk(&self, agent: &str) -> PathBuf {
        self.dir.join(".knujia/agents").join(agent)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        _ = self.hub.kill();
        _ = self.hub.wait();
        // Somebody may have started another one meanwhile.
        self.run(None, &["stop"], "");
    }
}

fn hub(root: &std::path::Path, port: &str) -> (Child, String) {
    let mut child = command(root).env("USER", "Ann").env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display())).args(["serve", "--port", port]).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let Some(address) = line.trim().strip_prefix("The hub is at ") else {
        let out = child.wait_with_output().unwrap();
        panic!("{line} {}", String::from_utf8_lossy(&out.stderr));
    };
    (child, address.into())
}
