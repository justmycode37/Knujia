//! The program that an agent runs in, such as Claude Code, as a process of this computer. When it
//! is gone, so is the agent, and nobody has to wait for it to be silent for long enough.

use knujia_folder::Own;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pid: i32,
    /// Numbers are used again, so this is part of its name.
    began: u64,
    /// A container has numbers of its own.
    space: Option<PathBuf>,
}

struct Process {
    parent: i32,
    began: u64,
    name: String,
}

const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "fish", "ksh"];

impl Program {
    /// The one that has started this process, maybe through a shell.
    pub fn above() -> Option<Program> {
        let mut pid = std::os::unix::process::parent_id() as i32;
        while pid > 1 {
            let process = look_up(pid).ok()?;
            if !SHELLS.contains(&process.name.trim_start_matches('-')) {
                return Some(Program { pid, began: process.began, space: space() });
            }
            pid = process.parent;
        }
        None
    }

    /// Only if that is certain.
    pub fn is_gone(&self) -> bool {
        self.space == space()
            && match look_up(self.pid) {
                Ok(process) => process.began != self.began,
                Err(e) => e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH),
            }
    }

    /// The one that an agent was in last.
    pub fn of(dir: &Path) -> Option<Program> {
        serde_json::from_slice(&Own::open(dir, DESK.as_ref()).ok()?.read("program").ok()?).ok()
    }

    pub fn remember(&self, dir: &Path) {
        if Program::of(dir).as_ref() != Some(self) {
            // Without it, the hub waits for longer before it gives the work to others.
            _ = Own::make(dir, DESK.as_ref()).map(|own| own.write("program", &serde_json::to_vec(self).unwrap_or_default()));
        }
    }
}

const DESK: &str = ".knujia/desk";

fn space() -> Option<PathBuf> {
    std::fs::read_link("/proc/self/ns/pid").ok()
}

#[cfg(target_os = "macos")]
fn look_up(pid: i32) -> io::Result<Process> {
    // SAFETY: a struct of numbers, for which zeros are fine.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of_val(&info) as libc::c_int;
    // SAFETY: the kernel writes no more than the size it is given.
    if unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) } != size {
        return Err(io::Error::last_os_error());
    }
    let name = info.pbi_comm.iter().map(|c| *c as u8).take_while(|c| *c != 0).collect();
    Ok(Process { parent: info.pbi_ppid as i32, began: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec, name: String::from_utf8(name).unwrap_or_default() })
}

#[cfg(not(target_os = "macos"))]
fn look_up(pid: i32) -> io::Result<Process> {
    let stat = String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/stat"))?).into_owned();
    // "7 (name) S 1 …": the name can have anything in it, also spaces and brackets.
    let read = || {
        let (name, rest) = stat.split_once('(')?.1.rsplit_once(") ")?;
        let rest: Vec<&str> = rest.split(' ').collect();
        let process = Process { parent: rest.get(1)?.parse().ok()?, began: rest.get(19)?.parse().ok()?, name: name.into() };
        // Its parent hasn't noticed yet, but it has ended.
        Some((rest[0] != "Z").then_some(process))
    };
    match read() {
        Some(Some(process)) => Ok(process),
        Some(None) => Err(io::ErrorKind::NotFound.into()),
        None => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_gone_when_its_process_is() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as i32;
        let program = Program { pid, began: look_up(pid).unwrap().began, space: space() };
        assert!(!program.is_gone());
        assert!(Program { began: program.began - 1, ..program.clone() }.is_gone(), "another one had this number before");
        assert!(!Program { pid: -7, space: Some("another computer".into()), ..program.clone() }.is_gone());
        child.kill().unwrap();
        // Its parent hasn't asked for it yet.
        while !program.is_gone() {
            std::thread::yield_now();
        }
        child.wait().unwrap();
        assert!(program.is_gone());
        assert!(!Program::above().unwrap().is_gone());
    }
}
