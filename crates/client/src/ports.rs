//! Several agents work on one computer, and all of them would start their server on port 3000. So
//! every directory has ten ports that no other directory of this person has.

use crate::local::{change, home};
use knujia_core::Result;
use std::fs;
use std::path::Path;

/// Below those that systems give to whoever asks for any, and away from what programs like to use.
const FIRST: u16 = 20000;
pub const EACH: u16 = 10;
const LAST: u16 = 29990;

/// Its first port, if there is something in the directory that listens. It stays the same for as
/// long as the directory is there.
pub fn of(dir: &Path) -> Result<Option<u16>> {
    if !listens(dir) {
        return Ok(None);
    }
    let name = dir.to_string_lossy();
    let mut port = None;
    change(&home()?.join("ports.json"), |all| {
        all.retain(|dir, _| Path::new(dir).is_dir());
        let is_free = |port: &u16| all.values().all(|taken| *taken != *port);
        port = all.get(&*name).and_then(|port| port.as_u64()?.try_into().ok()).or_else(|| (FIRST..=LAST).step_by(EACH.into()).find(is_free));
        if let Some(port) = port {
            all.insert(name.into(), port.into());
        }
    })?;
    Ok(port)
}

/// Whether it looks like something that waits for others to connect: at the top, or right below.
fn listens(dir: &Path) -> bool {
    let below = fs::read_dir(dir).into_iter().flatten().flatten().filter(|entry| entry.file_name() != ".knujia" && entry.file_type().is_ok_and(|kind| kind.is_dir()));
    let has = |dir: &Path| {
        let is_there = |name: &str| dir.join(name).is_file();
        let package = || serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join("package.json")).ok()?).ok();
        ["manage.py", "Procfile", "compose.yaml", "compose.yml", "docker-compose.yml"].iter().any(|name| is_there(name))
            || is_there("package.json") && package().is_some_and(|package| ["dev", "start", "serve"].iter().any(|name| package["scripts"][name].is_string()))
    };
    has(dir) || below.take(100).any(|entry| has(&entry.path()))
}
