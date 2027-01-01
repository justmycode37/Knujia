//! The keys that the sealed files of a project open with. They lie in the home of Knujia, because the folder
//! of a project gets copied, synced and given away.
//!
//! The hub never sees one. It knows what they are called, and in which order they came, so that two
//! computers don't begin with a key of their own each.

use crate::connection::Connection;
use crate::local::{change, home, read};
use knujia_core::sealed::Keys;
use knujia_core::{Hash, Result, err, fail, plug};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fs::File;
use std::io::ErrorKind;
use std::time::Duration;

/// All that are here. `to_seal` needs the newest one at the end, and makes the first if the project has none.
/// Without that one there are none. The order in which they came here counts: a hub that calls an old one the
/// newest would get new values sealed for whoever has left.
pub fn keys(link: &Connection, project: &str, to_seal: bool) -> Result<Keys> {
    let mut all = ring(link, project, None)?;
    let mut keys = known(link.hub(), project)?;
    if to_seal {
        if all.is_empty() {
            // Written down before anybody hears of it. What is sealed with a key that nobody has is lost.
            change(&home()?.join("keys.json"), |all| {
                let of = all.entry(link.hub()).or_insert_with(|| json!({}));
                if of[project].is_null() {
                    of[project] = json!([random()]);
                }
            })?;
            plug::moment();
            keys = known(link.hub(), project)?;
            all = ring(link, project, keys.last().and_then(name))?;
        }
        let newest = keys.iter().position(|key| name(key).as_ref() == all.last());
        if newest.is_some_and(|at| at + 1 < keys.len()) {
            fail!("old_key", "The hub calls an older key of the project the newest one, so nothing is sealed with it");
        }
        if newest.is_none() {
            keys.clear();
        }
    }
    Ok(Keys::new(&keys).of(all))
}

/// What those are called that are here.
pub fn names(hub: &str, project: &str) -> Result<Vec<String>> {
    Ok(known(hub, project)?.iter().filter_map(name).collect())
}

fn known(hub: &str, project: &str) -> Result<Vec<[u8; 32]>> {
    let file = home()?.join("keys.json");
    // Somebody behind walls has none.
    if File::open(&file).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
        return Ok(vec![]);
    }
    let damaged = || err!("damaged", "{} is damaged.", file.display()).next("Repair it, and don't delete it: without the keys in it, nobody can open the sealed files of your projects.");
    let mut all: Map<String, Value> = read(&file).map_err(|e| if e.is("damaged") { damaged() } else { e })?.unwrap_or_default();
    let Some(keys) = all.get_mut(hub).and_then(|of| of.get_mut(project)) else { return Ok(vec![]) };
    let keys: Vec<Hash> = serde_json::from_value(keys.take()).map_err(|_| damaged())?;
    Ok(keys.into_iter().map(|key| key.0).collect())
}

fn name(key: &[u8; 32]) -> Option<String> {
    Keys::new(&[*key]).newest().map(String::from)
}

/// What the keys of the project are called, the newest last. If it has none yet, it gets `first`.
fn ring(link: &Connection, project: &str, first: Option<String>) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Ring {
        lines: Vec<Value>,
    }
    let body = json!({ "after": 0, "line": first.map(|key| json!({ "key": key })) });
    let answer = link.post(&format!("p/{project}/keyring"), "", &serde_json::to_vec(&body)?, Duration::ZERO)?;
    // A later version of Knujia may write something else there as well.
    Ok(serde_json::from_slice::<Ring>(&answer)?.lines.iter().filter_map(|line| Some(line.get("key")?.as_str()?.into())).collect())
}

/// Written as hexadecimal digits, like a hash.
fn random() -> Hash {
    let mut key = [0; 32];
    getrandom::fill(&mut key).expect("the system has random numbers");
    Hash(key)
}
