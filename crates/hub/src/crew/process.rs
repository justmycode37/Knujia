//! An agent's program with everything it starts. All of it ends when it is told to, when the
//! program itself does, and when the hub is gone, whatever the reason.

use super::ending::Said;
use super::programs;
use knujia_checks::Group;
use knujia_core::Result;
use parking_lot::Mutex;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

pub struct Process {
    group: Group,
    said: Arc<Mutex<Said>>,
}

/// How long a program may take to end when it is asked to.
const PATIENCE: Duration = Duration::from_secs(1);

/// More of one line isn't kept. Programs print whole files as one line.
const LINE: u64 = 1 << 20;

impl Process {
    /// Starts what works for the agent in this directory.
    pub fn start(command: Command, dir: &Path) -> Result<Process> {
        let said = Arc::new(Mutex::new(Said::default()));
        let hears = said.clone();
        let group = Group::start(command, &programs::alive(dir), move |read| {
            let mut read = BufReader::new(read);
            let mut line = vec![];
            while matches!(read.by_ref().take(LINE).read_until(b'\n', &mut line), Ok(1..)) {
                hears.lock().hear(&String::from_utf8_lossy(&line));
                line.clear();
            }
        })?;
        Ok(Process { group, said })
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
        self.group.ended().map_or(Some(false), |status| status.map(|status| status.success()))
    }

    /// Ends whatever still runs of it.
    pub fn stop(&mut self) {
        self.group.end(PATIENCE);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}
