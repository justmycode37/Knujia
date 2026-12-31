//! A command with everything it starts, which ends together: when the command does, when it is
//! stopped, and when the hub is killed.

use crate::{Slot, sandbox};
use knujia_core::Result;
use parking_lot::Mutex;
use rustix::process::{Pid, Signal, getpgid, kill_process_group};
use std::io::{PipeReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub struct Group {
    /// Leads the process group. It reads from a pipe that only the hub holds, so when the hub is
    /// gone, whatever the reason, it takes the group with it: first politely, because programs know
    /// best what they have started. The command can't touch it: the sandbox lets it send signals
    /// only to its own processes.
    watcher: Child,
    command: Child,
    whose: PathBuf,
    all_heard: Receiver<()>,
}

/// Its arguments are files that go too.
const WATCH: &str = "trap '' HUP INT QUIT TERM; read _; rm -f \"$@\"; kill -TERM 0; sleep 1; kill -9 0";

impl Group {
    /// Starts a command that was put behind walls for this directory ([`Walls::whose`](crate::Walls::whose)),
    /// without any input. `hears` reads what it prints, in a thread of its own.
    pub fn start(mut command: Command, whose: &Path, hears: impl FnOnce(PipeReader) + Send + 'static) -> Result<Group> {
        let mut watcher = Command::new("/bin/sh");
        [&mut watcher, &mut command].into_iter().for_each(sandbox::only_its_own);
        sandbox::give_up_rights(&mut command);
        let mut watcher = watcher.args(["-c", WATCH, "sh"]).args(sandbox::temporary_links(whose)).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        let mut start = || -> Result<_> {
            let (read, write) = std::io::pipe()?;
            Ok((read, command.stdin(Stdio::null()).stdout(write.try_clone()?).stderr(write).process_group(watcher.id() as i32).spawn()?))
        };
        let started = start();
        // It holds the other end of the pipe.
        drop(command);
        let (read, command) = started.inspect_err(|_| {
            _ = watcher.kill();
            _ = watcher.wait();
        })?;
        let (done, all_heard) = channel();
        std::thread::spawn(move || {
            hears(read);
            _ = done.send(());
        });
        Ok(Group { watcher, command, whose: whose.into(), all_heard })
    }

    pub fn members(&self) -> Members {
        Members { whose: sandbox::real_path(&self.whose), leader: Pid::from_raw(self.watcher.id() as i32) }
    }

    /// How it ended, if it has.
    pub fn ended(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.command.try_wait()
    }

    /// Ends whatever still runs of it, and waits until all it has printed was heard. It is asked to
    /// end first, if it has this long to do so.
    pub fn end(&mut self, patience: Duration) {
        // Held until the watcher has ended. If it noticed, it would begin to clean up as well, and
        // could take away what the next command in this place has just got.
        let Some(_held) = self.watcher.stdin.take() else { return };
        // As long as the watcher isn't waited for, its number can't belong to anyone else.
        let group = Pid::from_raw(self.watcher.id() as i32);
        let signal = |signal| _ = group.map(|group| kill_process_group(group, signal));
        if !patience.is_zero() {
            signal(Signal::TERM);
            let asked = Instant::now();
            while asked.elapsed() < patience && matches!(self.ended(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        signal(Signal::KILL);
        // It may have left the group.
        _ = self.command.kill();
        _ = self.command.wait();
        _ = self.watcher.wait();
        sandbox::sweep(&self.whose);
        // With everybody gone the pipe is closed. The limit is for a process that got away.
        _ = self.all_heard.recv_timeout(Duration::from_secs(2));
    }
}

/// The processes of a group, also those that have left it.
#[derive(Clone)]
pub struct Members {
    whose: PathBuf,
    leader: Option<Pid>,
}

impl Members {
    pub fn has(&self, pid: i32) -> bool {
        // Behind a wall there are no walls to tell them apart by.
        let is_near = || sandbox::inside() && Pid::from_raw(pid).is_some_and(|pid| self.leader == getpgid(Some(pid)).ok());
        pid > 1 && (sandbox::belongs(pid, &self.whose) || is_near())
    }

    pub fn all(&self) -> Vec<i32> {
        sandbox::processes().into_iter().filter(|pid| self.has(*pid)).collect()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.end(Duration::ZERO);
    }
}

/// A line of shell in a slot, and what it prints.
pub struct Line {
    pub group: Group,
    output: Arc<Mutex<Kept>>,
}

impl Line {
    pub fn start(slot: &Slot, line: &str, env: &[(&str, &str)]) -> Result<Line> {
        let mut command = sandbox::command(slot)?;
        command.args(["/bin/sh", "-c", line]).envs(env.iter().copied());
        let output = Arc::new(Mutex::new(Kept::default()));
        let kept = output.clone();
        let group = Group::start(command, slot.dir(), move |mut read| {
            let mut buffer = [0; 16 << 10];
            while let Ok(n @ 1..) = read.read(&mut buffer) {
                kept.lock().add(&buffer[..n]);
            }
        })?;
        Ok(Line { group, output })
    }

    /// What it has printed first, up to now.
    pub fn first_words(&self) -> String {
        let output = self.output.lock();
        String::from_utf8_lossy(&output.head[..output.head.len().min(16 << 10)]).into_owned()
    }

    /// Ends what is still running and gives what was printed.
    pub fn finish(mut self) -> Vec<u8> {
        self.group.end(Duration::ZERO);
        std::mem::take(&mut *self.output.lock()).join()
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
