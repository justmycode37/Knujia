//! A real hub, a person's folder with a project, and agents who only have the program.

use crate::player::wait_for;
use crate::{command, hints};
use knujia_core::plug::PULLED;
use serde_json::{Value, json};
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct World {
    /// The person's folder.
    pub dir: PathBuf,
    pub address: String,
    /// None if it began by itself.
    hub: Mutex<Option<Child>>,
    /// Whoever has its number for UDP has the hub's port, also while the hub is gone for a moment.
    _port: UdpSocket,
    root: tempfile::TempDir,
    /// How long the body of a request takes after its head.
    pub lag: Duration,
}

impl World {
    /// A project named "p" that begins with these files.
    pub fn with(files: &[(&str, &str)]) -> World {
        World::on(&[], files)
    }

    /// The same on a computer with these programs, each a shell script.
    pub fn on(programs: &[(&str, &str)], files: &[(&str, &str)]) -> World {
        let root = tempfile::tempdir().unwrap();
        // Nobody ever asks for the real keys of whoever runs this.
        for (name, script) in [("security", "exit 44")].iter().chain(programs) {
            let file = root.path().join("bin").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            // Not a new program, because macOS examines every one of those, which takes long.
            std::os::unix::fs::symlink(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/it/program.sh"), &file).unwrap();
            std::fs::write(file.with_extension("sh"), script).unwrap();
        }
        let dir = root.path().canonicalize().unwrap().join("p");
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let (hub, address, port) = first_hub(root.path());
        let world = World { dir, address, hub: Mutex::new(Some(hub)), _port: port, root, lag: Duration::ZERO };
        world.ok(&["init", "--hub", &world.address]);
        world
    }

    /// Another computer of the same person with the same project, behind a tunnel. Nobody has started anything there.
    pub fn elsewhere(&self, tunnel: &Tunnel) -> World {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let (port, ours) = free_port();
        // Else its hub would take the first port that is free, which may be that of a real one.
        std::fs::create_dir(root.path().join("home")).unwrap();
        std::fs::write(root.path().join("home/credentials.json"), json!({ (format!("http://127.0.0.1:{port}")): "none" }).to_string()).unwrap();
        let far = World { dir, address: format!("http://127.0.0.1:{port}"), hub: Mutex::default(), _port: ours, root, lag: Duration::ZERO };
        // As somebody would type it who doesn't know that this number is for the hub of this computer.
        let (said, ok) = far.run(None, &["login", &tunnel.address.replace("localhost", "127.0.0.1")], &self.code());
        assert!(ok && said.contains(&tunnel.address), "{said}");
        far.ok(&["init", "p", "--hub", &tunnel.address]);
        far
    }

    /// What lets another computer in.
    pub fn code(&self) -> String {
        let said = self.ok(&["login"]);
        let code = said.lines().find_map(|line| line.strip_prefix("the code it asks for: ")).unwrap_or_else(|| panic!("{said}"));
        assert_eq!(code.len(), 6, "{said}");
        code.into()
    }

    /// The program, for whoever is in the person's folder.
    pub fn command(&self) -> Command {
        let mut command = command(&self.dir);
        command.env("KNUJIA_HOME", self.home());
        command
    }

    /// Everything that belongs to the person and not to a project.
    pub fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    /// Runs `knujia` as the person, or as whoever `session` is.
    pub fn run(&self, session: Option<&str>, words: &[&str], input: &str) -> (String, bool) {
        let mut child = self.begin(session, words);
        _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        hints::check_text(&said);
        (said, out.status.success())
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
        finish(self.command().current_dir(dir).args(words), "")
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
        hints::check(result);
        (result["content"][0]["text"].as_str().unwrap().into(), result["isError"] != true)
    }

    /// What Claude Code gets back when it tells us about one of its tools.
    pub fn hook(&self, session: &str, event: &str, tool: &str, input: Value) -> Value {
        self.hook_at(&self.dir, session, event, tool, input)
    }

    /// The same, when its shell stands in `dir`.
    pub fn hook_at(&self, dir: &Path, session: &str, event: &str, tool: &str, input: Value) -> Value {
        let event = json!({ "hook_event_name": event, "session_id": session, "cwd": dir, "model": "claude-opus-5-6", "tool_name": tool, "tool_input": input });
        let (said, ok) = self.run(Some(session), &["hook"], &event.to_string());
        assert!(ok, "{said}");
        if said.is_empty() { Value::Null } else { serde_json::from_str(&said).unwrap_or_else(|e| panic!("{e}: {said}")) }
    }

    /// The hub is gone at once, as if its computer had lost power.
    pub fn kill(&self) {
        if let Some(hub) = &mut *self.hub.lock().unwrap() {
            hub.kill().unwrap();
            hub.wait().unwrap();
        }
    }

    /// Starts the hub again, one whose plug is pulled at some moment (core/plug.rs).
    pub fn serve(&self, plug: &str) {
        let port = self.address.rsplit_once(':').unwrap().1;
        *self.hub.lock().unwrap() = Some(hub(self.root.path(), port, plug).unwrap().0);
    }

    /// How the hub has ended, if it has.
    pub fn has_ended(&self) -> Option<i32> {
        self.hub.lock().unwrap().as_mut()?.try_wait().unwrap().map(|status| status.code().unwrap_or(-1))
    }

    /// A request as anybody could send it.
    pub fn post(&self, token: &str, path: &str, body: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(self.address.strip_prefix("http://").unwrap()).unwrap();
        write!(stream, "POST /api/{path} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {token}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len()).unwrap();
        // Some of it comes later, as from a computer far away.
        std::thread::sleep(self.lag);
        stream.write_all(body.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), serde_json::from_str(body).unwrap())
    }

    /// The directory of an agent.
    pub fn desk(&self, agent: &str) -> PathBuf {
        self.dir.join(".knujia/agents").join(agent)
    }
}

/// Runs a command to its end, which reads this.
pub fn finish(command: &mut Command, input: &str) -> (String, bool) {
    let mut child = command.spawn().unwrap();
    // It may be done before it has read everything.
    _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    (String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), out.status.success())
}

impl Drop for World {
    fn drop(&mut self) {
        self.kill();
        // Somebody may have started another one meanwhile.
        self.run(None, &["stop"], "");
        if std::thread::panicking() && std::env::var_os("KEEP").is_some() {
            self.root.disable_cleanup(true);
            eprintln!("Everything is still in {}", self.root.path().display());
        }
    }
}

/// A new hub. Its port isn't one that the system gives to whoever asks for any: when it starts again
/// it needs the same one, and somebody else could have it by then.
fn first_hub(root: &Path) -> (Child, String, UdpSocket) {
    let begin = |_| {
        let (port, ours) = free_port();
        let (hub, address) = hub(root, &port.to_string(), "").ok()?;
        Some((hub, address, ours))
    };
    (0..10).find_map(begin).expect("a hub")
}

/// Whoever has its number for UDP has it.
fn free_port() -> (u16, UdpSocket) {
    let mut ports = (0..100).map(|_| 10_000 + (RandomState::new().hash_one(()) % 10_000) as u16);
    ports.find_map(|port| Some((port, UdpSocket::bind(("127.0.0.1", port)).ok().filter(|_| TcpListener::bind(("127.0.0.1", port)).is_ok())?))).expect("a port")
}

/// What `ssh -L` does: whoever comes to its address gets to a hub elsewhere, as long as it is open.
pub struct Tunnel {
    pub address: String,
    port: u16,
    _port: UdpSocket,
    to: String,
    /// Its end is here, and what goes through it.
    open: Arc<Mutex<Option<Vec<TcpStream>>>>,
    /// Says something else about the version of the hub.
    pub version: Arc<Mutex<Option<&'static str>>>,
    /// How many have come.
    pub visits: Arc<AtomicUsize>,
}

/// Takes over a port. Something that is just starting may hold on to it a moment longer than whoever had it.
pub fn listen(port: u16) -> TcpListener {
    let mut listener = None;
    wait_for("the port", || {
        listener = TcpListener::bind(("127.0.0.1", port)).ok();
        listener.is_some()
    });
    listener.unwrap()
}

impl Tunnel {
    pub fn to(world: &World) -> Tunnel {
        let (port, ours) = free_port();
        let to = world.address.strip_prefix("http://").unwrap().into();
        let tunnel = Tunnel { address: format!("http://localhost:{port}"), port, _port: ours, to, open: Arc::default(), version: Arc::default(), visits: Arc::default() };
        tunnel.open();
        tunnel
    }

    pub fn open(&self) {
        let listener = listen(self.port);
        *self.open.lock().unwrap() = Some(vec![]);
        let (open, to, version, visits) = (self.open.clone(), self.to.clone(), self.version.clone(), self.visits.clone());
        std::thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let mut open = open.lock().unwrap();
                let Some(streams) = &mut *open else { return };
                visits.fetch_add(1, Ordering::Relaxed);
                let Ok(far) = TcpStream::connect(&to) else { continue };
                for (from, to, version) in [(&near, &far, None), (&far, &near, Some(version.clone()))] {
                    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    std::thread::spawn(move || {
                        let mut some = vec![0; 64 << 10];
                        while let Ok(size @ 1..) = from.read(&mut some) {
                            if let Some(other) = version.as_ref().and_then(|version| *version.lock().unwrap()) {
                                let name = b"x-knujia-version: ";
                                if let Some(at) = some[..size].windows(name.len()).position(|part| part == name) {
                                    some[at + name.len()..][..other.len()].copy_from_slice(other.as_bytes());
                                }
                            }
                            if to.write_all(&some[..size]).is_err() {
                                break;
                            }
                        }
                        _ = (from.shutdown(Shutdown::Both), to.shutdown(Shutdown::Both));
                    });
                }
                streams.extend([near, far]);
            }
        });
    }

    pub fn close(&self) {
        let streams = self.open.lock().unwrap().take();
        streams.iter().flatten().for_each(|stream| _ = stream.shutdown(Shutdown::Both));
        // It notices with the next one who comes.
        _ = TcpStream::connect(("127.0.0.1", self.port));
        wait_for("the end of the tunnel", || TcpStream::connect(("127.0.0.1", self.port)).is_err());
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        if self.open.lock().unwrap().is_some() {
            self.close();
        }
    }
}

/// If it doesn't start, it says why.
fn hub(root: &std::path::Path, port: &str, plug: &str) -> Result<(Child, String), String> {
    let path = format!("{}:/usr/bin:/bin", root.join("bin").display());
    let mut child = command(root).env("USER", "Ann").env("PATH", path).env("KNUJIA_PLUG", plug).args(["serve", "--port", port]).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let Some(address) = line.trim().strip_prefix("The hub is at ") else {
        if child.wait().unwrap().code() == Some(PULLED) {
            // Before it was there.
            return Ok((child, String::new()));
        }
        let out = child.wait_with_output().unwrap();
        return Err(format!("{line} {}", String::from_utf8_lossy(&out.stderr)));
    };
    Ok((child, address.into()))
}
