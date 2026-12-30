//! An agent's program with everything it starts. All of it ends when it is told to, when the
//! program itself does, and when the hub is gone, whatever the reason.

use super::ending::Said;
use knujia_core::Result;
use parking_lot::Mutex;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub struct Process {
    /// Leads the process group, and reads from a pipe that only the hub holds. When the hub is
    /// gone it ends the group: first politely, because programs know best what they have started.
    watcher: Child,
    program: Child,
    mark: String,
    /// When it was started, in seconds since 1970.
    since: i64,
    said: Arc<Mutex<Said>>,
    all_heard: Receiver<()>,
}

const WATCH: &str = "trap '' HUP INT QUIT TERM; read _; kill -TERM 0; sleep 1; kill -9 0";

/// Whatever a program starts inherits this variable with the directory of its agent, and is found
/// by it, even when it has left the group and its parent is gone.
const MARK: &str = "KNUJIA_CREW";

/// How long a program may take to end when it is asked to.
const PATIENCE: Duration = Duration::from_secs(1);

/// More of one line isn't kept. Programs print whole files as one line.
const LINE: u64 = 1 << 20;

impl Process {
    pub fn start(mut command: Command, dir: &Path) -> Result<Process> {
        let since = knujia_core::time::now() / 1000;
        let mut watcher = Command::new("/bin/sh").args(["-c", WATCH]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        // A program behind our walls has its temporary files here.
        _ = std::fs::create_dir_all(dir.join(".knujia/tmp"));
        let mut start = || -> Result<_> {
            let (read, write) = std::io::pipe()?;
            let program = command
                .current_dir(dir)
                .env(MARK, dir)
                // Those in the person's home are closed to it.
                .env("npm_config_cache", dir.join(".knujia/npm"))
                .env("npm_config_userconfig", dir.join(".knujia/npmrc"))
                .stdin(Stdio::null())
                .stdout(write.try_clone()?)
                .stderr(write)
                .process_group(watcher.id() as i32)
                .spawn()?;
            Ok((read, program))
        };
        let started = start();
        // It holds the other end of the pipe.
        drop(command);
        let (read, program) = match started {
            Ok(started) => started,
            Err(error) => {
                _ = watcher.kill();
                _ = watcher.wait();
                return Err(error);
            }
        };
        let said = Arc::new(Mutex::new(Said::default()));
        let hears = said.clone();
        let (done, all_heard) = channel();
        std::thread::spawn(move || {
            let mut read = BufReader::new(read);
            let mut line = vec![];
            while matches!(read.by_ref().take(LINE).read_until(b'\n', &mut line), Ok(1..)) {
                hears.lock().hear(&String::from_utf8_lossy(&line));
                line.clear();
            }
            _ = done.send(());
        });
        Ok(Process { watcher, program, mark: mark(dir), since, said, all_heard })
    }

    /// What it has told about itself so far.
    pub fn said(&self) -> Said {
        let mut said = self.said.lock();
        let so_far = said.clone();
        said.printed = false;
        so_far
    }

    /// Whether it went well, if it has ended by itself.
    pub fn ended(&mut self) -> Option<bool> {
        self.program.try_wait().map_or(Some(false), |status| status.map(|status| status.success()))
    }

    /// Ends whatever still runs of it.
    pub fn stop(&mut self) {
        // As long as the watcher isn't waited for, its number can't belong to anyone else.
        if self.watcher.stdin.take().is_none() {
            return;
        }
        let group = Pid::from_raw(self.watcher.id() as i32);
        let signal = |signal| _ = group.map(|group| kill_process_group(group, signal));
        // As long as it runs, all that it has started still have their parents.
        let family = if self.ended().is_none() { family(&self.mark, self.since, Some(self.program.id() as i32)) } else { vec![] };
        signal(Signal::TERM);
        let asked = Instant::now();
        while asked.elapsed() < PATIENCE && matches!(self.program.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(5));
        }
        signal(Signal::KILL);
        family.into_iter().for_each(end);
        _ = self.program.wait();
        _ = self.watcher.wait();
        sweep(&self.mark, self.since);
        // With everybody gone the pipe is closed. The limit is for one that got away.
        _ = self.all_heard.recv_timeout(PATIENCE);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mark(dir: &Path) -> String {
    format!("{MARK}={}", dir.display())
}

/// Ends what a hub that was killed has left running for an agent.
pub fn clean_up(dir: &Path) {
    sweep(&mark(dir), 0);
}

fn sweep(mark: &str, since: i64) {
    // Until nobody is found: one of them may just have started another.
    for _ in 0..100 {
        let left = family(mark, since, None);
        if left.is_empty() {
            break;
        }
        left.into_iter().for_each(end);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn end(pid: i32) {
    _ = Pid::from_raw(pid).map(|pid| kill_process(pid, Signal::KILL));
}

/// Everybody with the mark, and all that descend from them or from `program`. The system doesn't
/// show the variables of its own programs, such as sleep, so the mark alone isn't enough. Whoever
/// was there before `since` can't be one of them, and there are hundreds of those.
fn family(mark: &str, since: i64, program: Option<i32>) -> Vec<i32> {
    let me = std::process::id() as i32;
    let mut entry = format!("{mark}\0").into_bytes();
    entry.insert(0, 0);
    let mut found: HashSet<i32> = program.into_iter().collect();
    let mut others = vec![];
    for pid in system::processes().into_iter().filter(|pid| *pid > 1 && *pid != me) {
        let Some((parent, _)) = system::origin(pid).filter(|(_, began)| *began >= since) else { continue };
        if system::environment(pid).is_some_and(|env| env.windows(entry.len()).any(|part| part == entry)) {
            found.insert(pid);
        } else {
            others.push((pid, parent));
        }
    }
    loop {
        let before = found.len();
        others.retain(|(pid, parent)| !(found.contains(parent) && found.insert(*pid)));
        if found.len() == before {
            return found.into_iter().filter(|pid| Some(*pid) != program).collect();
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use libc::{c_int, c_void};

    pub fn processes() -> Vec<i32> {
        let mut pids = vec![0i32; 16 << 10];
        // SAFETY: the kernel writes no more than the size it is given.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&*pids) as c_int) };
        pids.truncate(count.max(0) as usize);
        pids
    }

    /// Its parent, and when it began, in seconds since 1970.
    pub fn origin(pid: i32) -> Option<(i32, i64)> {
        // SAFETY: a struct of numbers, for which zeros are fine.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info) as c_int;
        // SAFETY: the kernel writes no more than the size it is given.
        let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast::<c_void>(), size) };
        (written == size).then_some((info.pbi_ppid as i32, info.pbi_start_tvsec as i64))
    }

    /// Arguments and variables, with zeros between them.
    pub fn environment(pid: i32) -> Option<Vec<u8>> {
        let mut what = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size = 0;
        // SAFETY: without a place to write to, it only says how much there is.
        if unsafe { libc::sysctl(what.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 {
            return None;
        }
        let mut data = vec![0u8; size];
        // SAFETY: the kernel writes no more than `size`, which is how long `data` is.
        let done = unsafe { libc::sysctl(what.as_mut_ptr(), 3, data.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
        data.truncate(size);
        (done == 0).then_some(data)
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    pub fn processes() -> Vec<i32> {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
    }

    /// Its parent. When it began takes more to find out than its variables, so everybody is new.
    pub fn origin(pid: i32) -> Option<(i32, i64)> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status.lines().find_map(|line| Some((line.strip_prefix("PPid:")?.trim().parse().ok()?, i64::MAX)))
    }

    pub fn environment(pid: i32) -> Option<Vec<u8>> {
        // So that the first entry has a zero in front of it too.
        std::fs::read(format!("/proc/{pid}/environ")).ok().map(|env| [&[0], &*env].concat())
    }
}
