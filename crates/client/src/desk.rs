//! A directory and its hub: what every command does before and after itself.

use crate::connection::{Connection, new_id};
use crate::slips::Slips;
use crate::Answer;
use knujia_core::objects::EMPTY_TREE;
use knujia_core::reply::Reply;
use knujia_core::wire::{Blobs, Move, Read, Request, Response, pack, unpack};
use knujia_core::{Hash, Result, err, reply};
use knujia_folder::{Folder, Locked, Put, Scan};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How much of the contents travels with a request.
const ALONG: usize = 8 << 20;
/// How long another command may have the directory. A slow landing is over by then.
const BUSY: Duration = Duration::from_secs(120);

pub struct Desk {
    pub folder: Folder,
    link: Connection,
    project: String,
    /// Answers that the agent has seen, and files that it has read.
    got: Slips,
    read: Slips,
}

/// How a request treats whoever waits for it.
#[derive(Clone, Copy, PartialEq)]
pub enum Pace {
    /// Somebody wants the answer, however long it takes.
    Patient,
    /// Somebody wants it at once or not at all.
    Quick,
}

impl Desk {
    pub fn new(dir: &Path, project: &str, link: Connection) -> Result<Desk> {
        let own = dir.join(".knujia/desk");
        let folder = Folder::open(dir, &own)?;
        Ok(Desk { folder, link, project: project.into(), got: Slips::new(own.join("got")), read: Slips::new(own.join("read")) })
    }

    pub fn handed_over(&self, id: &str) {
        // If this can't be written, the news come twice, and that is all.
        _ = self.got.add(id, b"");
    }

    pub fn has_read(&self, read: &[Read]) {
        if let Ok(data) = serde_json::to_vec(read)
            && !read.is_empty()
        {
            _ = self.read.add(&new_id(), &data);
        }
    }

    /// A command that has nothing to do with the directory.
    pub fn ask(&self, command: &str, args: Value, wait: Duration) -> Result<Answer> {
        let id = new_id();
        let (response, _) = self.send(command, &Request { args, desk: None }, &[], &id, wait, Pace::Patient)?;
        Ok(Answer { reply: response.reply.into(), id })
    }

    /// A command that works on the directory: edits to the hub, the command, and the directory to
    /// where it should be then.
    pub fn trip(&self, command: &str, args: Value, pace: Pace) -> Result<Answer> {
        let mut folder = self.folder.lock(if pace == Pace::Quick { Duration::from_millis(500) } else { BUSY })?;
        let (mut command, mut args) = (command, args);
        let mut answer: Option<Answer> = None;
        let mut problem = "Files in it keep changing.".to_string();
        for _ in 0..8 {
            let found = folder.scan()?;
            let id = new_id();
            let (response, blobs) = match self.exchange(&folder, &found, command, &args, &id, pace) {
                Err(e) if e.is("unknown_snapshot") && folder.tree() != *EMPTY_TREE => {
                    folder.start_over()?;
                    continue;
                }
                // A file has changed between looking and sending.
                Err(e) if e.is("changed") => continue,
                Err(e) if answer.is_some() => {
                    problem = e.message.clone();
                    break;
                }
                other => other?,
            };
            let answer = answer.get_or_insert_with(|| Answer { reply: told(command, response.reply, found), id });
            let Some(to) = response.desk else { return Ok(answer.take()) };
            match self.put(&mut folder, &to, blobs) {
                Ok(Put::Done { kept }) => {
                    answer.reply.put("kept", kept.map(|at| format!("Files that no version has were in the way. They are in {} now.", at.display())));
                    return Ok(answer.take());
                }
                // Somebody is editing. The command is done, only the directory isn't there yet.
                Ok(Put::Changed(_)) => (command, args) = ("keep", json!({})),
                Err(e) => {
                    problem = format!("{} {}", e.message, e.next.join(" "));
                    break;
                }
            }
        }
        let Some(mut answer) = answer else { return Err(err!("busy", "Files in {} keep changing.", folder.root().display()).status(503).next("Stop what is writing there, then try again.")) };
        // What the command did counts, and that must not get lost behind this.
        answer.reply.put("directory", format!("It is not up to date yet, the next command tries again. {}", problem.trim()));
        Ok(answer)
    }

    /// Sends what the directory holds, with the contents that the hub may not have.
    fn exchange(&self, folder: &Locked, found: &Scan, command: &str, args: &Value, id: &str, pace: Pace) -> Result<(Response, Blobs)> {
        let mut desk = folder.desk(found.edits.clone());
        let slips = self.read.names();
        let read: BTreeSet<_> = slips.iter().filter_map(|name| serde_json::from_slice::<Vec<Read>>(&self.read.read(name)?).ok()).flatten().map(|r| (r.path, r.hash, r.lines)).collect();
        desk.read = read.into_iter().map(|(path, hash, lines)| Read { path, hash, lines }).collect();
        let request = Request { args: args.clone(), desk: Some(desk) };

        let hashes: HashSet<Hash> = found.edits.values().flatten().map(|file| file.hash).collect();
        let mut contents = vec![];
        let mut size = 0;
        for hash in hashes {
            let data = folder.read(hash)?;
            size += data.len();
            contents.push((hash, data));
            if size > ALONG {
                // Too much for one request. The hub says which of them it needs.
                contents.clear();
                break;
            }
        }
        let wait = Duration::ZERO;
        let mut answer = self.send(command, &request, &contents, id, wait, pace);
        // Its own list can only get shorter, but it may be another hub every time.
        for _ in 0..3 {
            let Err(e) = &answer else { break };
            if !e.is("missing_object") {
                break;
            }
            let missing: Vec<Hash> = e.data.get("missing").and_then(|list| serde_json::from_value(list.clone()).ok()).unwrap_or_default();
            self.upload(folder, &missing)?;
            answer = self.send(command, &request, &[], id, wait, pace);
        }
        let answer = answer?;
        self.read.remove(&slips);
        Ok(answer)
    }

    fn upload(&self, folder: &Locked, hashes: &[Hash]) -> Result<()> {
        let mut batch = vec![];
        let mut size = 0;
        for (i, hash) in hashes.iter().enumerate() {
            let data = folder.read(*hash)?;
            size += data.len();
            batch.push((*hash, data));
            if size > ALONG || i + 1 == hashes.len() {
                self.post("blobs", "", &pack(&json!({}), &batch)?, Duration::ZERO, Pace::Patient)?;
                batch.clear();
                size = 0;
            }
        }
        Ok(())
    }

    fn put(&self, folder: &mut Locked, to: &Move, mut have: Blobs) -> Result<Put> {
        let mut seen = HashSet::new();
        let mut ahead: VecDeque<Hash> = to.files.values().flatten().map(|file| file.hash).filter(|hash| !have.contains_key(hash) && seen.insert(*hash)).collect();
        folder.put(to, &mut |hash| {
            if let Some(data) = have.get(&hash) {
                return Ok(data.clone());
            }
            // Not all of it is in memory at once: the files are written in this order. One that
            // comes a second time much later is asked for again.
            have.clear();
            let mut next = vec![hash];
            while next.len() < 1000
                && let Some(hash) = ahead.pop_front()
            {
                if hash != next[0] {
                    next.push(hash);
                }
            }
            let answer = self.post("fetch", "", &serde_json::to_vec(&json!({ "blobs": next }))?, Duration::ZERO, Pace::Patient)?;
            have = unpack::<Value>(&answer)?.1;
            // An answer has its limits too.
            for hash in next.into_iter().rev().filter(|hash| !have.contains_key(hash)) {
                ahead.push_front(hash);
            }
            have.get(&hash).cloned().ok_or_else(|| knujia_core::objects::missing("File content", hash))
        })
    }

    fn send(&self, command: &str, request: &Request, contents: &[(Hash, Arc<[u8]>)], id: &str, wait: Duration, pace: Pace) -> Result<(Response, Blobs)> {
        let got = self.got.names();
        let mut headers = format!("x-knujia-call: {id}\r\n");
        if !got.is_empty() {
            headers += &format!("x-knujia-got: {}\r\n", got.join(","));
        }
        let answer = unpack(&self.post(command, &headers, &pack(request, contents)?, wait, pace)?)?;
        self.got.remove(&got);
        Ok(answer)
    }

    fn post(&self, what: &str, headers: &str, body: &[u8], wait: Duration, pace: Pace) -> Result<Vec<u8>> {
        let path = format!("p/{}/{what}", self.project);
        match pace {
            Pace::Patient => self.link.post(&path, headers, body, wait),
            Pace::Quick => self.link.post_quickly(&path, headers, body),
        }
    }
}

impl Answer {
    fn take(&mut self) -> Answer {
        Answer { reply: std::mem::take(&mut self.reply), id: std::mem::take(&mut self.id) }
    }
}

/// What the hub says, and which files it never got to see.
fn told(command: &str, reply: Value, found: Scan) -> Reply {
    let reply = Reply::from(reply);
    if found.left_out.is_empty() || !matches!(command, "start" | "save" | "land") {
        return reply;
    }
    let mut not_saved: Vec<Value> = found.left_out.into_iter().map(|(path, why)| format!("{path}: {why}").into()).collect();
    not_saved.extend(reply.get("not_saved").and_then(Value::as_array).cloned().unwrap_or_default());
    reply.and(reply! { "not_saved": not_saved })
}
