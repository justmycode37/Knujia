//! A command with everything it starts, which ends together: when the command does, when it is
//! stopped, and when the hub is killed.

use crate::{Slot, sandbox};
use knujia_core::Result;
use parking_lot::Mutex;
use rustix::process::{Pid, Signal, kill_process_group};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A line of shell in a slot.
pub struct Line {
    /// Leads the process group. It reads from a pipe that only the hub holds, so when the hub is
    /// gone, whatever the reason, it takes the group with it: first politely, because programs know
    /// best what they have started. The command can't touch it: the sandbox lets it send signals
    /// only to its own processes.
    watcher: Child,
    command: Child,
    /// Of the slot. What has left the group is found by it.
    dir: PathBuf,
    said: Arc<Mutex<Kept>>,
    all_heard: Receiver<()>,
}

/// Its arguments are files that go too.
const WATCH: &str = "trap '' HUP INT QUIT TERM; read _; rm -f \"$@\"; kill -TERM 0; sleep 1; kill -9 0";

impl Line {
    /// Without any input.
    pub fn start(slot: &Slot, line: &str) -> Result<Line> {
        let mut command = sandbox::command(slot)?;
        command.args(["/bin/sh", "-c", line]).envs([("CI", "1"), ("TZ", "UTC")]);
        let mut watcher = Command::new("/bin/sh");
        [&mut watcher, &mut command].into_iter().for_each(sandbox::only_its_own);
        sandbox::give_up_rights(&mut command);
        let mut watcher = watcher.args(["-c", WATCH, "sh"]).args(sandbox::temporary_links(slot.dir())).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        let mut start = || -> Result<_> {
            let (read, write) = std::io::pipe()?;
            Ok((read, command.stdin(Stdio::null()).stdout(write.try_clone()?).stderr(write).process_group(watcher.id() as i32).spawn()?))
        };
        let started = start();
        // It holds the other end of the pipe.
        drop(command);
        let (mut read, command) = started.inspect_err(|_| {
            _ = watcher.kill();
            _ = watcher.wait();
        })?;
        let said = Arc::new(Mutex::new(Kept::default()));
        let (done, all_heard) = channel();
        let kept = said.clone();
        std::thread::spawn(move || {
            let mut buffer = [0; 16 << 10];
            while let Ok(n @ 1..) = read.read(&mut buffer) {
                kept.lock().add(&buffer[..n]);
            }
            _ = done.send(());
        });
        Ok(Line { watcher, command, dir: slot.dir().into(), said, all_heard })
    }

    /// How it ended, if it has.
    pub fn ended(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.command.try_wait()
    }

    /// Ends whatever still runs of it, and gives what was printed.
    pub fn finish(mut self) -> Vec<u8> {
        self.end();
        std::mem::take(&mut *self.said.lock()).join()
    }

    fn end(&mut self) {
        // Held until the watcher has ended. If it noticed, it would begin to clean up as well, and
        // could take away what the next command in this place has just got.
        let Some(_held) = self.watcher.stdin.take() else { return };
        // As long as the watcher isn't waited for, its number can't belong to anyone else.
        _ = Pid::from_raw(self.watcher.id() as i32).map(|group| kill_process_group(group, Signal::KILL));
        // It may have left the group.
        _ = self.command.kill();
        _ = self.command.wait();
        _ = self.watcher.wait();
        sandbox::sweep(&self.dir);
        // With everybody gone the pipe is closed. The limit is for a process that got away.
        _ = self.all_heard.recv_timeout(Duration::from_secs(2));
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.end();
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
