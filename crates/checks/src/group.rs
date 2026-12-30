//! A command with everything it starts, which ends together: when the command does, when it is
//! stopped, and when the hub is killed.

use crate::{Slot, sandbox};
use knujia_core::Result;
use parking_lot::Mutex;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

pub struct Group {
    /// Leads the process group. It reads from a pipe that only the hub holds, so when the hub is
    /// gone, whatever the reason, it takes the group with it. The command can't touch it: the
    /// sandbox lets it send signals only to its own processes.
    watcher: Child,
    command: Child,
    /// The slot, if nothing else runs in it: then whatever is left there belongs to the command.
    alone_in: Option<PathBuf>,
    output: Arc<Mutex<Kept>>,
    all_read: Receiver<()>,
}

const WATCH: &str = "trap '' HUP INT QUIT TERM; read _; kill -9 0";

impl Group {
    /// Starts a line of shell in a slot. It has no input and no terminal.
    pub fn spawn(slot: &Slot, line: &str, offline: bool, alone: bool, env: &[(&str, &str)]) -> Result<Group> {
        let mut watcher = Command::new("/bin/sh").args(["-c", WATCH]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        let start = || -> Result<_> {
            let (mut read, write) = std::io::pipe()?;
            let command = sandbox::command(slot, offline)
                .args(["/bin/sh", "-c", line])
                .envs(env.iter().copied())
                .stdin(Stdio::null())
                .stdout(write.try_clone()?)
                .stderr(write)
                .process_group(watcher.id() as i32)
                .spawn()?;
            let output = Arc::new(Mutex::new(Kept::default()));
            let (done, all_read) = channel();
            let kept = output.clone();
            std::thread::spawn(move || {
                let mut buffer = [0; 16 << 10];
                while let Ok(n @ 1..) = read.read(&mut buffer) {
                    kept.lock().add(&buffer[..n]);
                }
                _ = done.send(());
            });
            Ok((command, output, all_read))
        };
        match start() {
            Ok((command, output, all_read)) => Ok(Group { watcher, command, alone_in: alone.then(|| slot.dir().into()), output, all_read }),
            Err(error) => {
                _ = watcher.kill();
                _ = watcher.wait();
                Err(error)
            }
        }
    }

    pub fn ended(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.command.try_wait()
    }

    /// Ends what is still running and gives what was printed.
    pub fn finish(mut self) -> Vec<u8> {
        self.kill();
        // With everybody gone the pipe is closed. The limit is for a process that got away.
        _ = self.all_read.recv_timeout(Duration::from_secs(2));
        std::mem::take(&mut *self.output.lock()).join()
    }

    fn kill(&mut self) {
        // As long as the watcher isn't waited for, its number can't belong to anyone else.
        if let Some(group) = rustix::process::Pid::from_raw(self.watcher.id() as i32) {
            _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        _ = self.command.wait();
        _ = self.watcher.wait();
        if let Some(slot) = &self.alone_in {
            sandbox::sweep(slot);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // A second time does nothing: std remembers that a child was waited for.
        if self.watcher.stdin.take().is_some() {
            self.kill();
        }
    }
}

/// The beginning and the end of what a command prints, however much it is.
#[derive(Default)]
struct Kept {
    head: Vec<u8>,
    /// Up to twice [`KEEP`], so that it is moved rarely.
    tail: Vec<u8>,
    cut: bool,
}

const KEEP: usize = 256 << 10;

impl Kept {
    fn add(&mut self, data: &[u8]) {
        let (head, tail) = data.split_at(data.len().min(KEEP - self.head.len()));
        self.head.extend_from_slice(head);
        self.tail.extend_from_slice(tail);
        if self.tail.len() > 2 * KEEP {
            self.tail.drain(..self.tail.len() - KEEP);
            self.cut = true;
        }
    }

    fn join(mut self) -> Vec<u8> {
        if self.cut {
            self.head.extend_from_slice(b"\n");
        }
        self.head.append(&mut self.tail);
        self.head
    }
}
