//! A directory and its hub: what every command does before and after itself.

use crate::connection::{Connection, at_once, new_id};
use crate::slips::Slips;
use crate::{Answer, local, project_of};
use knujia_core::objects::{EMPTY_TREE, Edits};
use knujia_core::reply::Reply;
use knujia_core::wire::{Blobs, Move, Read, Request, Response, pack, unpack};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err};
use knujia_folder::{Folder, Locked, Put, Scan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How much of the contents travels with a request.
const ALONG: usize = 8 << 20;
/// How long another command may have the directory. A slow landing is over by then.
const BUSY: Duration = Duration::from_secs(120);

pub struct Desk {
    pub folder: Folder,
    pub link: Connection,
    project: String,
    /// Answers that the agent has seen, and files that it has read.
    got: Slips,
    read: Slips,
    left_out: PathBuf,
}

/// A file that the hub doesn't want is offered again after this time, because its rules may have
/// changed. Small ones don't matter, and go with every request.
const REFUSED: i64 = 10 * 60 * 1000;
const SMALL: usize = 1 << 20;

/// What was left out before, so that it is neither sent nor said again with every command.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct LeftOut {
    /// Large files, and when the hub refused them.
    refused: BTreeMap<Hash, i64>,
    /// What the agent has heard.
    told: Vec<String>,
}

/// How a request treats whoever waits for it.
#[derive(Clone, Copy, PartialEq)]
pub enum Pace {
    /// Somebody wants the answer, however long it takes.
    Patient,
    /// Somebody wants it at once or not at all.
    Quick,
    /// Nobody has asked. Edits are saved, and the directory stays as it is, because an agent works
    /// in it.
    Aside,
}

impl Desk {
    pub fn new(dir: &Path, project: &str, link: Connection) -> Result<Desk> {
        let own = dir.join(".knujia/desk");
        let mut folder = Folder::open(dir, &own)?;
        if let Some(project) = project_of(dir) {
            folder = folder.beside(project);
        }
        Ok(Desk { folder, link, project: project.into(), got: Slips::new(own.join("got")), read: Slips::new(own.join("read")), left_out: own.join("left_out.json") })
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
    pub fn ask(&self, command: &str, args: Value, id: &str, wait: Duration) -> Result<Answer> {
        let (response, _) = self.send(command, &Request { args, desk: None }, &[], id, wait, Pace::Patient)?;
        Ok(Answer { reply: response.reply.into(), id: id.into() })
    }

    /// A command that works on the directory: edits to the hub, the command, and the directory to
    /// where it should be then.
    pub fn trip(&self, command: &str, args: Value, id: &str, pace: Pace) -> Result<Answer> {
        let mut folder = self.folder.lock(if pace == Pace::Quick { at_once() / 4 } else { BUSY })?;
        let args = if command == "land" { self.with_proof(folder.root(), args)? } else { args };
        let (mut command, mut args, mut id) = (command, args, id.to_string());
        let mut answer: Option<Answer> = None;
        let mut problem = "Files in it keep changing.".to_string();
        let known: LeftOut = std::fs::read(&self.left_out).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        for _ in 0..8 {
            let mut left_out = known.clone();
            left_out.refused.retain(|_, at| (0..REFUSED).contains(&(now() - *at)));
            let Scan { mut edits, left_out: unfit } = folder.scan()?;
            let untold: Vec<String> = edits.iter().filter(|(_, file)| file.is_some_and(|file| left_out.refused.contains_key(&file.hash))).map(|(path, _)| path.clone()).collect();
            untold.iter().for_each(|path| _ = edits.remove(path));
            let (response, blobs) = match self.exchange(&folder, &edits, command, &args, &id, pace) {
                Err(e) if e.is("unknown_snapshot") && folder.tree() != *EMPTY_TREE => {
                    folder.start_over()?;
                    continue;
                }
                Err(e) if e.is("overtaken") => {
                    folder.later();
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
            let mut reply = Reply::from(response.reply);
            let unfit: Vec<String> = unfit.into_iter().map(|(path, why)| format!("{path}: {why}")).collect();
            if unfit != left_out.told && command != "keep" {
                let more = reply.get("not_saved").and_then(Value::as_array).cloned().unwrap_or_default();
                reply.put("not_saved", unfit.iter().cloned().map(Value::from).chain(more).collect::<Vec<_>>());
                left_out.told = unfit;
            }
            for file in response.desk.iter().flat_map(|to| to.left_out.keys()).filter_map(|path| *edits.get(path)?) {
                if folder.read(file.hash).is_ok_and(|data| data.len() > SMALL) {
                    left_out.refused.insert(file.hash, now());
                }
            }
            if left_out != known {
                // Without it, only something is said or sent twice.
                _ = local::write_private(&self.left_out, &left_out);
            }
            let answer = answer.get_or_insert_with(|| Answer { reply, id: id.clone() });
            let Some(to) = response.desk else { return Ok(answer.take()) };
            match self.put(&mut folder, &to, &untold, blobs) {
                Ok(Put::Done { kept }) => {
                    answer.reply.put("kept", kept.map(|at| format!("Files that no version has were in the way. They are in {} now.", at.display())));
                    return Ok(answer.take());
                }
                // Somebody is editing. The command is done, only the directory isn't there yet.
                Ok(Put::Changed(_)) => (command, args, id) = ("keep", json!({}), new_id()),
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

    /// What proves something is often a screenshot that doesn't belong into the project. So files that
    /// are named as proof go to the hub from wherever they are, and it knows them by their hash.
    fn with_proof(&self, root: &Path, mut args: Value) -> Result<Value> {
        let proof = match args.get_mut("proof") {
            Some(Value::Array(all)) => all.iter_mut().collect(),
            Some(one) => vec![one],
            None => vec![],
        };
        for one in proof {
            let Some(text) = one.as_str() else { continue };
            let mut sides = vec![];
            for side in text.split("->").map(str::trim) {
                let file = root.join(side);
                if side.is_empty() || !file.is_file() {
                    sides.push(side.to_string());
                    continue;
                }
                let data = std::fs::read(file)?;
                let hash = Hash::of(&data);
                self.post("blobs", "", &pack(&json!({}), &[(hash, data.into())])?, Duration::ZERO, Pace::Patient)?;
                sides.push(format!("{side}@{hash}"));
            }
            *one = sides.join(" -> ").into();
        }
        Ok(args)
    }

    /// Sends what the directory holds, with the contents that the hub may not have.
    fn exchange(&self, folder: &Locked, edits: &Edits, command: &str, args: &Value, id: &str, pace: Pace) -> Result<(Response, Blobs)> {
        let mut desk = folder.desk(edits.clone());
        desk.stays = pace == Pace::Aside;
        let slips = self.read.names();
        let read: BTreeSet<_> = slips.iter().filter_map(|name| serde_json::from_slice::<Vec<Read>>(&self.read.read(name)?).ok()).flatten().map(|r| (r.path, r.hash, r.lines)).collect();
        desk.read = read.into_iter().map(|(path, hash, lines)| Read { path, hash, lines }).collect();
        let request = Request { args: args.clone(), desk: Some(desk) };

        let hashes: HashSet<Hash> = edits.values().flatten().map(|file| file.hash).collect();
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

    fn put(&self, folder: &mut Locked, to: &Move, untold: &[String], mut have: Blobs) -> Result<Put> {
        folder.put(to, untold, &mut |wanted| {
            if have.contains_key(&wanted[0]) {
                return Ok(std::mem::take(&mut have));
            }
            // Not all of it is in memory at once. An answer has its limits too, and what isn't in
            // it is asked for again.
            let mut seen = HashSet::new();
            let next: Vec<Hash> = wanted.iter().copied().filter(|hash| seen.insert(*hash)).take(1000).collect();
            let answer = self.post("fetch", "", &serde_json::to_vec(&json!({ "blobs": next }))?, Duration::ZERO, Pace::Patient)?;
            Ok(unpack::<Value>(&answer)?.1)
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

    /// The program that the agent ran in has ended.
    pub fn say_gone(&self) -> Result<()> {
        self.post("gone", "", b"", Duration::ZERO, Pace::Quick).map(drop)
    }

    fn post(&self, what: &str, headers: &str, body: &[u8], wait: Duration, pace: Pace) -> Result<Vec<u8>> {
        let path = format!("p/{}/{what}", self.project);
        match pace {
            Pace::Patient | Pace::Aside => self.link.post(&path, headers, body, wait),
            Pace::Quick => self.link.post_quickly(&path, headers, body),
        }
    }
}

impl Answer {
    fn take(&mut self) -> Answer {
        Answer { reply: std::mem::take(&mut self.reply), id: std::mem::take(&mut self.id) }
    }
}
