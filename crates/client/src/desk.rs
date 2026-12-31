//! A directory and its hub: what every command does before and after itself.

use crate::connection::{Connection, at_once, new_id};
use crate::slips::Slips;
use crate::{Answer, project_of};
use knujia_core::commands::PATIENCE;
use knujia_core::objects::{EMPTY_TREE, Edits, MAX_FILE};
use knujia_core::reply::{Reply, some};
use knujia_core::wire::{Blobs, Move, Read, Request, Response, pack, unpack};
use knujia_core::time::{now, zone};
use knujia_core::{Hash, Result, err, fail};
use knujia_folder::{Folder, Locked, Put, Scan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, PoisonError};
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
    left_out: Mutex<LeftOut>,
}

/// A command, and what goes with it. This is also how another process gives it to the keeper.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Errand {
    #[serde(skip)]
    pub command: String,
    pub dir: PathBuf,
    pub args: Value,
    /// What the agent runs on, if somebody says so.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Somebody wants the answer at once or not at all.
    pub quick: bool,
    /// Nobody has asked. Edits are saved, but not if somebody has the directory: they do that too. And
    /// that of an agent stays as it is, because it works in it.
    #[serde(skip)]
    pub aside: bool,
    /// Files that the agent has just read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<Read>,
    /// The only files that somebody has just edited, if that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touched: Option<Vec<String>>,
}

impl Errand {
    pub fn new(command: &str, args: Value) -> Errand {
        Errand { command: command.into(), args, ..Errand::default() }
    }

    /// Saves, and asks for what is new.
    pub fn keep() -> Errand {
        Errand::new("keep", json!({}))
    }

    /// How long it may wait for something to happen. `None` if it can't wait for anything.
    pub fn wait(&self) -> Option<Duration> {
        let may = ["start", "land", "show"].contains(&self.command.as_str());
        (!self.quick).then_some(if may { PATIENCE } else { Duration::ZERO })
    }
}

/// A file that the hub doesn't want is offered again after this time, because its rules may have
/// changed. Small ones don't matter, and go with every request.
const REFUSED: i64 = 10 * 60 * 1000;
const SMALL: usize = 1 << 20;

/// What was left out before, so that it is neither sent nor said again with every command.
#[derive(Clone, Default)]
struct LeftOut {
    /// Large files, and when the hub refused them.
    refused: BTreeMap<Hash, i64>,
    /// What the agent has heard.
    told: Vec<String>,
}

impl Desk {
    pub fn new(dir: &Path, project: &str, link: Connection) -> Result<Desk> {
        let mut folder = Folder::open(dir, dir.join(".knujia/desk"))?;
        if let Some(project) = project_of(dir) {
            folder = folder.beside(project);
        } else {
            folder = folder.of_a_person();
        }
        Ok(Desk { folder, link, project: project.into(), got: Slips::new(dir, ".knujia/desk/got"), read: Slips::new(dir, ".knujia/desk/read"), left_out: Mutex::default() })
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
    pub fn ask(&self, errand: Errand, id: &str) -> Result<Answer> {
        let (command, wait) = (errand.command.clone(), errand.wait());
        let (response, _) = self.send(&command, &Request { args: errand.args, desk: None, model: errand.model }, &[], id, wait)?;
        Ok(Answer { reply: response.reply.into(), id: id.into(), later: response.later })
    }

    /// A command that works on the directory: edits to the hub, the command, and the directory to
    /// where it should be then.
    pub fn trip(&self, mut errand: Errand, id: &str) -> Result<Answer> {
        let mut folder = self.folder.lock(if errand.aside { Duration::ZERO } else if errand.quick { at_once() / 4 } else { BUSY })?;
        let mut id = id.to_string();
        let mut answer: Option<Answer> = None;
        let mut problem = "Files in it keep changing.".to_string();
        let mut left_out = self.left_out.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..8 {
            left_out.refused.retain(|_, at| (0..REFUSED).contains(&(now() - *at)));
            let Scan { mut edits, left_out: unfit } = folder.scan(errand.touched.take().as_deref())?;
            let unfit: Vec<String> = unfit.into_iter().map(|(path, why)| format!("{path}: {why}")).collect();
            let untold: Vec<String> = edits.iter().filter(|(_, file)| file.is_some_and(|file| left_out.refused.contains_key(&file.hash))).map(|(path, _)| path.clone()).collect();
            untold.iter().for_each(|path| _ = edits.remove(path));
            let (response, blobs) = match self.exchange(&folder, &edits, &errand, &id) {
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
                Err(e) if !unfit.is_empty() => return Err(e.next(format!("These files can't be kept: {}.", some(unfit, 5)))),
                other => other?,
            };
            let mut reply = Reply::from(response.reply);
            if unfit != left_out.told && errand.command != "keep" {
                let more = reply.get("not_saved").and_then(Value::as_array).cloned().unwrap_or_default();
                reply.put("not_saved", unfit.iter().cloned().map(Value::from).chain(more).collect::<Vec<_>>());
                left_out.told = unfit;
            }
            for file in response.desk.iter().flat_map(|to| to.left_out.keys()).filter_map(|path| *edits.get(path)?) {
                if folder.read(file.hash).is_ok_and(|data| data.len() > SMALL) {
                    left_out.refused.insert(file.hash, now());
                }
            }
            let answer = answer.get_or_insert_with(|| Answer { reply, id: id.clone(), later: response.later });
            let Some(to) = response.desk else { return Ok(std::mem::take(answer)) };
            match self.put(&mut folder, &to, &untold, blobs) {
                Ok(Put::Done { kept }) => {
                    answer.reply.put("kept", kept.map(|at| format!("Files that no version has were in the way. They are in {} now.", at.display())));
                    return Ok(std::mem::take(answer));
                }
                // Somebody is editing. The command is done, only the directory isn't there yet.
                Ok(Put::Changed) => (errand, id) = (Errand { quick: errand.quick, aside: errand.aside, ..Errand::keep() }, new_id()),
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
    /// are named as proof go to the hub from wherever they are, and it knows them by their hash. This
    /// is for the program of whoever names them: the keeper can read more than an agent may.
    pub fn with_proof(&self, root: &Path, mut errand: Errand) -> Result<Errand> {
        let proof = match errand.args.get_mut("proof").filter(|_| errand.command == "land") {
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
                if file.metadata()?.len() > MAX_FILE {
                    fail!("bad_input", "{side} is too large to prove something: at most {} MB.", MAX_FILE >> 20);
                }
                let data = std::fs::read(file)?;
                let hash = Hash::of(&data);
                self.post("blobs", "", &pack(&json!({}), &[(hash, data.into())])?, Some(Duration::ZERO))?;
                sides.push(format!("{side}@{hash}"));
            }
            *one = sides.join(" -> ").into();
        }
        Ok(errand)
    }

    /// Sends what the directory holds, with the contents that the hub may not have.
    fn exchange(&self, folder: &Locked, edits: &Edits, errand: &Errand, id: &str) -> Result<(Response, Blobs)> {
        let mut desk = folder.desk(edits.clone());
        desk.stays = errand.aside && project_of(folder.root()).is_some();
        let slips = self.read.names();
        let before = slips.iter().filter_map(|name| serde_json::from_slice::<Vec<Read>>(&self.read.read(name)?).ok()).flatten();
        // The hash of a short secret is as good as the secret: whoever has it can try them all.
        let known = before.chain(errand.read.iter().cloned()).filter(|r| folder.has(&r.path, r.hash));
        let read: BTreeSet<_> = known.map(|r| (r.path, r.hash, r.lines)).collect();
        desk.read = read.into_iter().map(|(path, hash, lines)| Read { path, hash, lines }).collect();
        let request = Request { args: errand.args.clone(), desk: Some(desk), model: errand.model.clone() };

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
        let send = |contents: &[_]| self.send(&errand.command, &request, contents, id, errand.wait());
        let mut answer = send(&contents);
        // Its own list can only get shorter, but it may be another hub every time.
        for _ in 0..3 {
            let Err(e) = &answer else { break };
            if !e.is("missing_object") {
                break;
            }
            let missing: Vec<Hash> = e.data.get("missing").and_then(|list| serde_json::from_value(list.clone()).ok()).unwrap_or_default();
            self.upload(folder, &missing)?;
            answer = send(&[]);
        }
        let answer = answer?;
        self.read.remove(&slips);
        Ok(answer)
    }

    fn upload(&self, folder: &Locked, hashes: &[Hash]) -> Result<()> {
        let send = |batch: &[_]| self.post("blobs", "", &pack(&json!({}), batch)?, Some(Duration::ZERO)).map(drop);
        let (says, hears) = sync_channel::<Vec<_>>(0);
        let (hears, failed) = (Mutex::new(hears), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let mut senders = vec![];
            let mut batch = vec![];
            let mut size = 0;
            for hash in hashes {
                let data = folder.read(*hash)?;
                // The largest file fills a request on its own.
                if size + data.len() > ALONG && !batch.is_empty() {
                    // While the hub writes down one, it can look through the next.
                    if senders.len() < 3 {
                        senders.push(scope.spawn(|| {
                            let mut result = Ok(());
                            // Somebody has to take them until the end, or the one who reads waits for ever.
                            loop {
                                let next = hears.lock().unwrap_or_else(PoisonError::into_inner).recv();
                                let Ok(batch) = next else { return result };
                                if result.is_ok() {
                                    result = send(&batch).inspect_err(|_| failed.store(true, Ordering::Relaxed));
                                }
                            }
                        }));
                    }
                    if failed.load(Ordering::Relaxed) || says.send(std::mem::take(&mut batch)).is_err() {
                        break;
                    }
                    size = 0;
                }
                size += data.len();
                batch.push((*hash, data));
            }
            drop(says);
            senders.into_iter().try_for_each(|sender| sender.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))?;
            send(&batch)
        })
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
            let answer = self.post("fetch", "", &serde_json::to_vec(&json!({ "blobs": next }))?, Some(Duration::ZERO))?;
            Ok(unpack::<Value>(&answer)?.1)
        })
    }

    fn send(&self, command: &str, request: &Request, contents: &[(Hash, Arc<[u8]>)], id: &str, wait: Option<Duration>) -> Result<(Response, Blobs)> {
        let got = self.got.names();
        // The day of what lands is the day where the person is.
        let mut headers = format!("x-knujia-call: {id}\r\nx-knujia-zone: {}\r\n", zone(now()) / 60_000);
        if !got.is_empty() {
            headers += &format!("x-knujia-got: {}\r\n", got.join(","));
        }
        let answer = unpack(&self.post(command, &headers, &pack(request, contents)?, wait)?).map_err(|e| self.link.explain(e))?;
        self.got.remove(&got);
        Ok(answer)
    }

    /// The program that the agent ran in has ended.
    pub fn say_gone(&self) -> Result<()> {
        self.post("gone", "", b"", None).map(drop)
    }

    fn post(&self, what: &str, headers: &str, body: &[u8], wait: Option<Duration>) -> Result<Vec<u8>> {
        self.link.post_within(wait, &format!("p/{}/{what}", self.project), headers, body)
    }
}

