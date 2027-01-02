//! A directory and its hub: what every command does before and after itself.

use crate::checks::{self, next};
use crate::connection::{Connection, LATE, QUIET, at_once, is_away, new_id};
use crate::gate::{Asks, Gate};
use crate::guard::{gives_away, leaks, leaks_with};
use crate::keeper::agents;
use crate::keys::{keys, names};
use crate::later::{Kept, Later, drop_named, named_in};
use crate::receipts::Receipts;
use crate::slips::Slips;
use crate::{Answer, local, project_of};
use knujia_core::commands::{self, Call, Mark, PATIENCE};
use knujia_core::diff::media;
use knujia_core::leaks::Leaks;
use knujia_core::objects::{EMPTY_TREE, Edits, FileRef, Kind, MAX_FILE, missing};
use knujia_core::paths::{is_private_key, is_secret};
use knujia_core::reply::{Reply, short, some};
use knujia_core::wire::{Blobs, Move, On, Read, Request, Response, Version, pack, unpack};
use knujia_core::time::{now, zone};
use knujia_core::{Error, Hash, Result, err, fail, reply};
use knujia_core::paths::{leading, shown};
use knujia_folder::{Folder, Locked, Own, Put, Scan, Sealing, Wait, Waits};
use rustix::fs::OFlags;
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

/// Where a directory keeps what belongs to it.
const DESK: &str = ".knujia/desk";
const FIRST: &str = "project";

/// Which project a directory is from, by the hash of its first change, if it has ever heard that. What is in the
/// directory must never get into another one that has the same name by now.
pub fn first(dir: &Path) -> Option<Hash> {
    serde_json::from_slice(&Own::open(dir, DESK.as_ref()).ok()?.read(FIRST).ok()?).ok()
}

/// A person wants the directory in the project that is there now.
pub fn forget_first(dir: &Path) {
    if let Ok(own) = Own::open(dir, DESK.as_ref()) {
        own.remove(FIRST);
    }
}

/// Where the files lie that messages show, and how many bytes of them stay. Whoever asks for an older one gets it again.
const SHOWN: &str = ".knujia/shown";
const MOST_SHOWN: u64 = 200 << 20;

pub struct Desk {
    pub folder: Folder,
    pub link: Arc<Connection>,
    project: String,
    /// The number of this computer, if it has one.
    computer: String,
    /// Answers that the agent has seen, and files that it has read.
    got: Slips,
    read: Slips,
    pub later: Later,
    left_out: Mutex<LeftOut>,
    /// The edits that the hub was told of last.
    kept: Mutex<Edits>,
    receipts: Receipts,
    gate: Gate,
    /// What was in files with secrets that are deleted here. It may be in another file now.
    gone: Mutex<BTreeMap<(String, Hash), Arc<[u8]>>>,
    /// What looks like a value that has to stay here, and has been in the open in the project before.
    in_the_open: Mutex<HashSet<Vec<u8>>>,
}

/// A file that somebody has shown in a message.
pub struct Shown {
    /// What a browser calls it: `image/png`.
    pub kind: String,
    pub path: PathBuf,
    pub data: Arc<[u8]>,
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
/// What has a secret in it, if it isn't a file.
const SENT: &str = "What you are about to send";

/// What was left out before, so that it is neither sent nor said again with every command.
#[derive(Clone, Default)]
struct LeftOut {
    /// Large files, and when the hub refused them.
    refused: BTreeMap<Hash, i64>,
    /// What the agent has heard: about those, and about what this computer can't open.
    told: Vec<String>,
    locked: Vec<String>,
    /// What waits for a yes, as far as the agent has heard.
    waits: Waits,
    commands: Vec<String>,
}

/// Keeps so many bytes of what messages have shown, the newest first, and in any case what somebody has just asked for.
fn tidy(own: &Own, most: u64, now: &[Shown]) -> Result<()> {
    let is_ours = |name: &String| name.split_once('-').is_some_and(|(hash, _)| hash.len() == 8 && hash.bytes().all(|c| c.is_ascii_hexdigit()));
    let is_new = |name: &str| now.iter().any(|file| file.path.ends_with(name));
    let mut all: Vec<_> = own.names()?.into_iter().filter(is_ours).filter_map(|name| {
        let about = own.file(&name, OFlags::RDONLY).ok()?.metadata().ok()?;
        Some((is_new(&name), about.modified().ok()?, about.len(), name))
    }).collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    let mut size = 0;
    for (is_new, _, bytes, name) in all {
        size += bytes;
        if size > most && !is_new {
            own.remove(&name);
        }
    }
    Ok(())
}

/// Whether a file lies in a folder that begins with a dot, or is one that does. In the project only Git's
/// counts, and ours. What lies in the temporary directory isn't hidden, whatever that is called: no program keeps
/// keys there, but an agent its logs.
fn is_hidden(root: &Path, file: &Path) -> bool {
    if std::env::temp_dir().canonicalize().is_ok_and(|temporary| file.starts_with(temporary)) {
        return false;
    }
    let (path, all) = file.strip_prefix(root).map_or((file, true), |path| (path, false));
    path.iter().any(|part| if all { part.as_encoded_bytes().starts_with(b".") } else { part == ".git" || part == ".knujia" })
}

fn place(dir: &Path) -> Result<Folder> {
    let folder = Folder::open(dir, dir.join(DESK))?;
    Ok(match project_of(dir) {
        Some(project) => folder.beside(project),
        None => folder.of_a_person(),
    })
}

impl Desk {
    pub fn new(dir: &Path, hub: &str, project: &str, link: Connection) -> Result<Desk> {
        let (link, name) = (Arc::new(link), project.to_string());
        let to = (link.clone(), name.clone());
        let sealing = Sealing {
            keys: Box::new(move |to_seal| keys(&to.0, &to.1, to_seal)),
            known: Box::new({
                let to = (link.hub().to_string(), name.clone());
                move || names(&to.0, &to.1)
            }),
            text: Box::new({
                let link = link.clone();
                move |hash| fetch(&link, &name, &[hash])?.remove(&hash).ok_or_else(|| missing("File content", hash))
            }),
        };
        let folder = place(dir)?.sealing(sealing);
        *link.project.lock().unwrap_or_else(PoisonError::into_inner) = first(dir);
        let computer = local::home().ok().and_then(|home| checks::number(&home)).unwrap_or_default();
        let receipts = Receipts::new(hub, project)?;
        Ok(Desk { receipts, folder, link, project: project.into(), computer, got: Slips::new(dir, ".knujia/desk/got"), read: Slips::new(dir, ".knujia/desk/read"), later: Later::new(dir), left_out: Mutex::default(), gone: Mutex::default(), in_the_open: Mutex::default(), kept: Mutex::default(), gate: Gate::new(hub, project)? })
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
        let (response, _) = self.send(&command, "", &Request { args: errand.args, model: errand.model, computer: self.computer.clone(), ..Request::default() }, &[], id, wait)?;
        Ok(Answer { reply: response.reply.into(), id: id.into(), later: response.later })
    }

    /// The same, in its turn, and kept if the hub is away.
    pub fn tell(&self, errand: Errand, id: &str) -> Result<Answer> {
        let behind = match self.later.is_empty() {
            true => None,
            false => self.catch_up(&self.lock(&errand)?, errand.wait()).err(),
        };
        match behind.map_or_else(|| self.ask(errand.clone(), id), Err) {
            Err(e) if self.may_wait(&errand.command, &e) => self.keep(&self.lock(&errand)?, None, &errand, id, &e),
            answer => answer,
        }
    }

    fn lock(&self, errand: &Errand) -> Result<Locked<'_>> {
        // The person may have connected it again.
        *self.link.project.lock().unwrap_or_else(PoisonError::into_inner) = first(self.folder.root());
        self.folder.lock(if errand.aside { Duration::ZERO } else if errand.quick { at_once() / 4 } else { BUSY })
    }

    /// Whether this is a hub elsewhere that is away, so that it comes back by itself. One on this computer is started by
    /// every command. If that doesn't work, something is in its way, and the person has to hear it.
    pub fn is_away(&self, error: &Error) -> bool {
        is_away(error) && !local::is_local(self.link.hub())
    }

    /// Whether this goes to the hub later. The files of a person are saved anyway, and they see that the hub is away.
    /// Any other error is shown, also if it came to what is kept already: nobody may hear then that all is well.
    fn may_wait(&self, command: &str, error: &Error) -> bool {
        project_of(self.folder.root()).is_some() && tells(command) && self.is_away(error)
    }

    /// Writes down what was asked, with these edits. It arrives as if it had taken until then.
    fn keep(&self, folder: &Locked, edits: Option<(&Edits, &[String])>, errand: &Errand, id: &str, why: &Error) -> Result<Answer> {
        // What the hub would never take has to be said now.
        Call::read(&errand.command, errand.args.clone())?;
        let (request, slips) = match edits {
            Some((edits, _)) => self.request(folder, edits, errand)?,
            None => (Request { args: errand.args.clone(), model: errand.model.clone(), computer: self.computer.clone(), ..Request::default() }, vec![]),
        };
        // Said now, because nobody hears it then.
        let leaks = self.leaks()?;
        self.stays_here(&leaks, SENT, &serde_json::to_vec(&request)?)?;
        let contents = hashes(&request).into_iter().collect();
        let read = |hash| folder.read(hash).and_then(|data| self.stays_here(&leaks, SENT, &data).map(|()| data));
        self.later.add(id, &Kept { command: errand.command.clone(), request }, &contents, read)?;
        self.read.remove(&slips);
        let away = format!("{} This is kept here and gets there by itself, in order, when the hub is back, also without you. Go on, or end your turn.", why.message);
        let unfit = edits.map(|(_, unfit)| unfit.to_vec()).filter(|unfit| !unfit.is_empty());
        // The hub may have done it, with news in the answer that got lost. So this isn't that answer.
        Ok(Answer { reply: reply! { "away": away, "not_saved": unfit }, id: new_id(), later: false })
    }

    /// What was asked for while the hub was away comes before anything newer.
    fn catch_up(&self, folder: &Locked, wait: Option<Duration>) -> Result<()> {
        self.send_kept(folder, wait).map_err(|e| if is_away(&e) { e } else { e.next("What you asked for while the hub was away is still kept here, and gets there before anything newer.") })
    }

    /// A call leaves this directory only when the hub has answered it. The hub itself makes news of what came of it,
    /// also if that can't work, so any error here says nothing about the call.
    fn send_kept(&self, folder: &Locked, wait: Option<Duration>) -> Result<()> {
        let mut queued = self.later.queued()?;
        let names = queued.names().to_vec();
        for name in &names {
            let Some((id, Kept { command, mut request })) = queued.read(name)? else {
                queued.set_aside(name)?;
                continue;
            };
            let send = |request: &Request| self.deliver(&command, LATE, request, &|hash| queued.content(hash), &id, wait);
            self.says_what_it_knows(&mut request);
            // Something in it may have become a secret since, or in a file that it names.
            let leaks = self.leaks()?;
            drop_named(&mut request.args, |hash| queued.content(hash).is_ok_and(|data| self.stays_here(&leaks, "It", &data).is_err()));
            request.args = serde_json::from_slice(&leaks.cover(&serde_json::to_vec(&request.args)?))?;
            let mut sent = send(&request);
            for _ in 0..8 {
                // It has gone back in time, and gets first what it has forgotten.
                if !sent.as_ref().is_err_and(|e| e.is("unknown_snapshot")) || !self.is_back(folder)? {
                    break;
                }
                self.says_what_it_knows(&mut request);
                sent = send(&request);
            }
            // It can't do anything with the files any more, or they are gone. Without them it tells the agent.
            let is_useless = |e: &Error| ["unknown_snapshot", "overtaken", "file_gone", "gives_away"].iter().any(|code| e.is(code));
            if sent.as_ref().is_err_and(is_useless) && request.desk.take().is_some() {
                (request.knows, request.forgotten) = (None, None);
                sent = send(&request);
            }
            match sent {
                // What it shows is gone too, and doesn't come back. Its agent hears that it never got there.
                Err(e) if e.is("file_gone") => queued.set_aside(name)?,
                sent => {
                    sent?;
                    queued.remove(name);
                }
            }
            queued.drop_files(&id);
        }
        if !names.is_empty() {
            self.later.clear();
        }
        Ok(())
    }

    /// Something that was kept here can't be read any more. Its agent hears that once.
    pub fn say_lost(&self, reply: &mut Reply) {
        let aside = self.later.aside();
        if !aside.is_empty() {
            reply.put("lost", format!("{} of the calls that were kept here while the hub was away can't be read any more, or showed a file that is gone, so the hub never got them. See with show what has arrived, and ask again for the rest. Your files are as they were.", aside.len()));
            aside.iter().for_each(|name| self.later.remove(name));
        }
    }

    /// A command that works on the directory: edits to the hub, the command, and the directory to
    /// where it should be then.
    pub fn trip(&self, mut errand: Errand, id: &str) -> Result<Answer> {
        let mut folder = self.lock(&errand)?;
        let behind = self.catch_up(&folder, errand.wait()).err();
        // What only reads needn't wait for what the hub doesn't take. The edits do, or they would overtake it.
        if let Some(why) = behind.as_ref().filter(|why| !is_away(why))
            && commands::find(&errand.command)?.is(Mark::Reads)
            && let Ok(mut answer) = self.ask(errand.clone(), id)
        {
            answer.reply.put("directory", format!("What is in it isn't at the hub yet. {} {}", why.message, why.next.join(" ")));
            return Ok(answer);
        }
        let mut id = id.to_string();
        let mut answer: Option<Answer> = None;
        let mut problem = "Files in it keep changing.".to_string();
        let command = errand.command.clone();
        let mut left_out = self.left_out.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut all_kept, mut gives_away) = (vec![], BTreeMap::<String, (Option<Hash>, Error)>::new());
        for _ in 0..8 {
            left_out.refused.retain(|_, at| (0..REFUSED).contains(&(now() - *at)));
            let Scan { mut edits, left_out: unfit } = folder.scan(errand.touched.take().as_deref())?;
            self.gate.made_here(&folder, &edits, &Hub { desk: self, have: &Blobs::new() });
            self.remember(folder.deleted(&edits)?)?;
            gives_away.retain(|path, (hash, _)| edits.get(path).is_some_and(|file| file.map(|file| file.hash) == *hash));
            if !folder.waits().is_empty() {
                let may = self.gate.may_come(&folder, &Hub { desk: self, have: &Blobs::new() });
                match may.and_then(|may| folder.release(&|wait| may.contains(&wait.path), &mut |wanted| self.fetch(wanted))) {
                    // Then it waits for the hub too, and holds up nothing else.
                    Err(e) if self.is_away(&e) => {}
                    Err(e) => return Err(e),
                    Ok(Put::Changed) => continue,
                    Ok(Put::Done { kept }) => all_kept.extend(kept),
                }
            }
            // What is in the place of something that waits stays out for longer than anybody remembers. And others may
            // wait for what couldn't be sealed.
            let mut for_long: Vec<String> = unfit.iter().filter(|(path, _)| folder.waits().contains_key(path) || folder.is_held_back(path)).map(unfit_line).collect();
            let mut unfit: Vec<String> = unfit.iter().map(unfit_line).collect();
            if command != "import" {
                let more = gives_away.values().map(|(_, e)| format!("{} {}", e.message, e.next.join(" ")));
                more.for_each(|line| [&mut for_long, &mut unfit].into_iter().for_each(|all| all.push(line.clone())));
            }
            // What Git has in the open may stay so, and that isn't known here before its history has come in.
            let waits = |file: &FileRef| left_out.refused.contains_key(&file.hash) || command == "import" && file.kind == Kind::Sealed;
            let untold: Vec<String> = edits.iter().filter(|(path, file)| file.as_ref().is_some_and(waits) || gives_away.contains_key(*path)).map(|(path, _)| path.clone()).collect();
            untold.iter().for_each(|path| _ = edits.remove(path));
            let mut sent = behind.clone().map_or_else(|| self.exchange(&folder, &edits, &errand, &id), Err);
            if sent.as_ref().is_err_and(|e| e.is("unknown_snapshot")) {
                // It may have gone back in time, and what it has forgotten comes first.
                match self.is_back(&folder) {
                    Err(e) => sent = Err(e),
                    Ok(true) => continue,
                    Ok(false) if folder.tree() == *EMPTY_TREE => {}
                    Ok(false) => {
                        self.is_on(&folder, *EMPTY_TREE, None)?;
                        folder.start_over(&untold)?;
                        continue;
                    }
                }
            }
            if let Err(e) = &sent && answer.is_none() && self.may_wait(&errand.command, e) {
                match self.keep(&folder, Some((&edits, &unfit)), &errand, &id, e) {
                    Err(e) => sent = Err(e),
                    kept => return kept,
                }
            }
            let (response, mut blobs) = match sent {
                Err(e) if e.is("overtaken") => {
                    folder.later();
                    continue;
                }
                // The others go. Only what lands has to be complete.
                Err(e) if e.is("gives_away") => {
                    let Some(found) = self.who_gives_away(&folder, &edits)? else { return Err(e) };
                    gives_away.extend(found);
                    match gives_away.values().next() {
                        Some((_, e)) if command == "land" && answer.is_none() => return Err(e.clone()),
                        _ => continue,
                    }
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
            // The command is done, whether this can be written or not.
            let note = response.note.and_then(|hash| blobs.remove(&hash));
            let is_new = self.receipts.forget(response.forgotten, note.as_deref()).unwrap_or(false);
            for (on, hash) in &response.landed {
                _ = blobs.remove(hash).filter(|_| is_new).map(|receipt| self.receipts.keep(*on, &receipt));
            }
            let mut reply = Reply::from(response.reply);
            if errand.command != "keep" {
                let is_said = unfit == left_out.told;
                let say = match errand.command.as_str() {
                    _ if !is_said => &unfit[..],
                    "save" | "land" => &for_long,
                    _ => &[],
                };
                if !say.is_empty() {
                    let more = reply.get("not_saved").and_then(Value::as_array).cloned().unwrap_or_default();
                    reply.put("not_saved", say.iter().cloned().map(Value::from).chain(more).collect::<Vec<_>>());
                }
                left_out.told = unfit;
            }
            for file in response.desk.iter().flat_map(|to| to.left_out.keys()).filter_map(|path| *edits.get(path)?) {
                if folder.read(file.hash).is_ok_and(|data| data.len() > SMALL) {
                    left_out.refused.insert(file.hash, now());
                }
            }
            let answer = answer.get_or_insert_with(|| Answer { reply, id: id.clone(), later: response.later });
            let Some(mut to) = response.desk else { return Ok(self.with_waits(std::mem::take(answer), &folder, &mut left_out, &errand)) };
            _ = self.is_on(&folder, to.tree, to.on);
            // What has landed came to this computer once, for all directories.
            blobs.extend(self.receipts.contents(to.files.values().flatten().map(|file| file.hash).filter(|hash| !blobs.contains_key(hash)).collect()));
            let hub = Hub { desk: self, have: &blobs };
            let held = self.gate.guards(&folder, &to, &hub).and_then(|guards| folder.bring_guards(guards));
            let held = held.and_then(|()| self.gate.holds(&folder, &to, &hub)).and_then(|holds| folder.hold(&mut to, holds, &untold));
            match held.and_then(|()| self.put(&mut folder, &to, &untold, blobs)) {
                Ok(Put::Done { kept }) => {
                    let locked = folder.locked()?;
                    if !locked.is_empty() && (command == "start" || command != "keep" && locked != left_out.locked) {
                        answer.reply.put("locked", format!("{}: this computer can't open what the project has there. It doesn't have the project's key yet, or a line in it is damaged. What lies under this name stays as it is, and nobody else gets it.", some(locked.clone(), 5)));
                    }
                    left_out.locked = locked;
                    all_kept.extend(kept);
                    say_kept(&mut answer.reply, &all_kept);
                    return Ok(self.with_waits(std::mem::take(answer), &folder, &mut left_out, &errand));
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
        say_kept(&mut answer.reply, &all_kept);
        // What the command did counts, and that must not get lost behind this.
        answer.reply.put("directory", format!("It is not up to date yet, the next command tries again. {}", problem.trim()));
        Ok(answer)
    }

    /// What proves something, or what somebody wants to show, is often a screenshot or a log that doesn't
    /// belong into the project. So files that are named for that may be anywhere, and the hub knows them by
    /// their hash and asks for what it doesn't have. This is for the program of whoever names them: the
    /// keeper can read more than an agent may.
    pub fn with_files(&self, root: &Path, mut errand: Errand, id: &str) -> Result<Errand> {
        let field = match &*errand.command {
            "land" => "proof",
            "say" => "show",
            _ => return Ok(errand),
        };
        let named = match errand.args.get_mut(field) {
            Some(Value::Array(all)) => all.iter_mut().collect(),
            Some(one) => vec![one],
            None => vec![],
        };
        for one in named {
            let Some(text) = one.as_str() else { continue };
            let mut sides = vec![];
            for side in text.split("->").map(str::trim) {
                let file = root.join(side);
                if side.is_empty() || !file.is_file() {
                    sides.push(side.to_string());
                    continue;
                }
                if file.metadata()?.len() > MAX_FILE {
                    fail!("bad_input", "{side} is too large to show: at most {} MB.", MAX_FILE >> 20);
                }
                let data = std::fs::read(&file)?;
                // A link can have a harmless name.
                let real = file.canonicalize()?;
                if [Path::new(side), &real].iter().any(|path| is_secret(&path.to_string_lossy()) || is_private_key(&path.to_string_lossy(), &data)) {
                    return Err(err!("private", "{side} holds passwords or keys, so nobody else gets to see it.").next("Say in words what matters about it, without what is secret."));
                }
                // Programs keep who somebody is in hidden folders, under any name. But also their screenshots.
                if is_hidden(&root.canonicalize()?, &real) && media(&data).is_none() {
                    return Err(err!("private", "{side} is in a hidden folder outside of the project, where programs keep keys, so only pictures and clips are shown from there.").next("Say in words what matters about it, without what is secret."));
                }
                self.stays_here(&*self.leaks()?, side, &data)?;
                let hash = Hash::of(&data);
                self.later.add_file(id, hash, &data)?;
                sides.push(format!("{side}@{hash}"));
            }
            *one = sides.join(" -> ").into();
        }
        Ok(errand)
    }

    /// The hub has answered, or the call is kept here.
    pub fn drop_files(&self, id: &str) {
        _ = self.later.drop_files(id);
    }

    /// What the directory holds, and the slips that are in it.
    fn request(&self, folder: &Locked, edits: &Edits, errand: &Errand) -> Result<(Request, Vec<String>)> {
        let mut desk = folder.desk(edits.clone())?;
        desk.stays = errand.aside && project_of(folder.root()).is_some();
        desk.on.extend(self.on(folder.tree()));
        if let Some(on) = desk.on.first().copied().filter(|_| desk.tree == *EMPTY_TREE) {
            desk.on.extend(self.receipts.all().into_iter().rev().filter(|older| older.0 < on.0));
        }
        let slips = self.read.names();
        let before = slips.iter().filter_map(|name| serde_json::from_slice::<Vec<Read>>(&self.read.read(name)?).ok()).flatten();
        // The hash of a short secret is as good as the secret: whoever has it can try them all. So the hub hears what
        // it calls that version itself.
        let known = before.chain(errand.read.iter().cloned()).filter_map(|r| Some(Read { hash: folder.known_as(&r.path, r.hash)?, ..r }));
        let read: BTreeSet<_> = known.map(|r| (r.path, r.hash, r.lines)).collect();
        desk.read = read.into_iter().map(|(path, hash, lines)| Read { path, hash, lines }).collect();
        let mut request = Request { args: errand.args.clone(), desk: Some(desk), model: errand.model.clone(), computer: self.computer.clone(), ..Request::default() };
        self.says_what_it_knows(&mut request);
        Ok((request, slips))
    }

    /// The newest changes that this computer has a receipt of, and when something was taken out of the project for good.
    fn says_what_it_knows(&self, request: &mut Request) {
        let mut known = self.receipts.known().into_iter();
        (request.knows, request.before) = (known.next(), known.collect());
        request.forgotten = Some(self.receipts.forgotten());
    }

    fn exchange(&self, folder: &Locked, edits: &Edits, errand: &Errand, id: &str) -> Result<(Response, Blobs)> {
        let (request, slips) = self.request(folder, edits, errand)?;
        // Nobody has asked, and there is nothing to save: that is no reason to wake the hub up.
        let is_quiet = errand.command == "keep" && *self.kept.lock().unwrap_or_else(PoisonError::into_inner) == *edits;
        let named = named_in(&errand.args);
        let read = |hash| if named.contains(&hash) { self.later.content(hash).or_else(|e| folder.read(hash).map_err(|_| e)) } else { folder.read(hash) };
        let answer = self.deliver(&errand.command, if is_quiet { QUIET } else { "" }, &request, &read, id, errand.wait())?;
        if let Some(on) = request.knows {
            self.receipts.is_back(on);
        }
        self.kept.lock().unwrap_or_else(PoisonError::into_inner).clone_from(edits);
        self.read.remove(&slips);
        Ok(answer)
    }

    /// Sends a request with the contents that the hub may not have.
    fn deliver(&self, command: &str, how: &str, request: &Request, read: Reads, id: &str, wait: Option<Duration>) -> Result<(Response, Blobs)> {
        let mut contents = vec![];
        let mut size = 0;
        for hash in hashes(request) {
            let data = read(hash)?;
            size += data.len();
            contents.push((hash, data));
            if size > ALONG {
                // Too much for one request. The hub says which of them it needs.
                contents.clear();
                break;
            }
        }
        let send = |contents: &[_]| self.send(command, how, request, contents, id, wait);
        let mut answer = send(&contents);
        // Its own list can only get shorter, but it may be another hub every time.
        for _ in 0..3 {
            let Err(e) = &answer else { break };
            if !e.is("missing_object") {
                break;
            }
            let missing: Vec<Hash> = e.data.get("missing").and_then(|list| serde_json::from_value(list.clone()).ok()).unwrap_or_default();
            self.upload(read, &missing)?;
            answer = send(&[]);
        }
        answer
    }

    /// Whether a hub that has gone back in time has got something again, so that it is worth asking once more.
    fn is_back(&self, folder: &Locked) -> Result<bool> {
        let post = |what: &str, body: &[u8]| self.post(what, "", body, Some(Duration::ZERO));
        let is_back = self.receipts.bring_back(&post, &|wanted| self.look_for(folder, wanted))?;
        if !is_back && self.receipts.is_patient() {
            return Err(err!("behind", "The hub has lost its last minutes, and what this directory stands on has to come back from another computer first.").status(503).next("Wait half a minute, then do it again. Nothing in the directory is lost."));
        }
        Ok(is_back)
    }

    /// Sends the hub what a receipt had no room for, from any directory of the project on this computer. Says whether
    /// that was all.
    fn look_for(&self, folder: &Locked, mut wanted: HashSet<Hash>) -> Result<bool> {
        let send = |batch: &[_]| self.post("blobs", "", &pack(&json!({}), batch)?, Some(Duration::ZERO)).map(drop);
        let (mut batch, mut size) = (vec![], 0);
        let mut take = |hash: Hash, data: Arc<[u8]>| {
            size += data.len();
            batch.push((hash, data));
            if size > ALONG {
                size = 0;
                return send(&std::mem::take(&mut batch));
            }
            Ok(())
        };
        for (hash, data) in self.receipts.contents(wanted.clone()) {
            wanted.remove(&hash);
            take(hash, data)?;
        }
        folder.give(&mut wanted, &mut take)?;
        let project = project_of(folder.root()).unwrap_or(folder.root());
        for dir in std::iter::once(project.to_path_buf()).chain(agents(project)).filter(|dir| dir != folder.root()) {
            if wanted.is_empty() {
                break;
            }
            // One that somebody has right now is asked the next time.
            if let Ok(other) = place(&dir)
                && let Ok(other) = other.lock(Duration::ZERO)
            {
                other.give(&mut wanted, &mut take)?;
            }
        }
        send(&batch)?;
        Ok(wanted.is_empty())
    }

    /// The change that is in a snapshot which this directory holds, or is about to hold.
    fn on(&self, tree: Hash) -> Option<On> {
        self.trees().into_iter().find(|(of, _)| *of == tree).map(|(_, on)| on)
    }

    fn trees(&self) -> Vec<(Hash, On)> {
        let read = || serde_json::from_slice(&Own::open(self.folder.root(), DESK.as_ref()).ok()?.read("on").ok()?).ok();
        read().unwrap_or_default()
    }

    /// Before the directory gets a snapshot. It may never get it, so what it holds now is remembered too.
    fn is_on(&self, folder: &Locked, tree: Hash, on: Option<On>) -> Result<()> {
        let now = self.on(folder.tree());
        let trees: Vec<(Hash, On)> = [(tree, on.or(now)), (folder.tree(), now)].into_iter().filter_map(|(tree, on)| Some((tree, on?))).collect();
        if !trees.is_empty() && trees != self.trees() {
            Own::make(self.folder.root(), DESK.as_ref())?.write("on", &serde_json::to_vec(&trees)?)?;
        }
        Ok(())
    }

    /// What was in files that are deleted here, `as` the project has them.
    fn remember(&self, deleted: Vec<(String, Hash)>) -> Result<()> {
        let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
        gone.retain(|key, _| deleted.contains(key));
        for (path, hash) in deleted {
            if gone.contains_key(&(path.clone(), hash)) {
                continue;
            }
            match self.content(FileRef { kind: Kind::Sealed, hash }) {
                Err(e) if !e.is("missing_object") => return Err(e),
                text => _ = text.ok().flatten().map(|text| gone.insert((path, hash), text)),
            }
        }
        Ok(())
    }

    /// What may not leave this computer.
    fn leaks(&self) -> Result<Arc<Leaks>> {
        let gone: Vec<_> = self.gone.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|((path, _), text)| (path.clone(), text.clone())).collect();
        if gone.is_empty() { leaks(Some(self.folder.root())) } else { leaks_with(Some(self.folder.root()), &gone) }
    }

    fn stays_here(&self, leaks: &Leaks, what: &str, body: &[u8]) -> Result<()> {
        let in_the_open = self.in_the_open.lock().unwrap_or_else(PoisonError::into_inner);
        let found = leaks.find(body).find(|(.., text)| !in_the_open.contains(*text));
        found.map_or(Ok(()), |(value, ..)| Err(gives_away(what, value)))
    }

    /// The files that have a secret in them or in their name. `None` if it isn't in a file. What the project has in
    /// the open already may stay there.
    fn who_gives_away(&self, folder: &Locked, edits: &Edits) -> Result<Option<BTreeMap<String, (Option<Hash>, Error)>>> {
        let leaks = self.leaks()?;
        let mut in_the_open = self.in_the_open.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut found, before) = (BTreeMap::new(), in_the_open.len());
        for (path, file) in edits {
            let base = folder.base(path).map(|base| base.hash);
            for (value, _, text) in leaks.find(path.as_bytes()) {
                if base.is_some() {
                    in_the_open.insert(text.to_vec());
                } else if !in_the_open.contains(text) {
                    found.insert(path.clone(), (file.map(|file| file.hash), gives_away("The name of a file", value)));
                }
            }
            let Some(file) = file.filter(|_| !found.contains_key(path)) else { continue };
            let (data, mut was) = (folder.read(file.hash)?, None);
            for (value, at, text) in leaks.find(&data) {
                if in_the_open.contains(text) {
                    continue;
                }
                let was = match &was {
                    Some(was) => was,
                    None => was.insert(match base {
                        // Whoever has sealed it knows what may be in the open.
                        _ if file.kind == Kind::Sealed => data.clone(),
                        Some(base) => self.fetch(&[base])?.remove(&base).unwrap_or_default(),
                        None => Arc::default(),
                    }),
                };
                if was.windows(text.len()).any(|there| there == text) {
                    in_the_open.insert(text.to_vec());
                } else {
                    let line = data[..at].iter().filter(|c| **c == b'\n').count() + 1;
                    found.insert(path.clone(), (Some(file.hash), gives_away(&format!("{}:{line}", shown(path)), value)));
                    break;
                }
            }
        }
        Ok((!found.is_empty() || in_the_open.len() > before).then_some(found))
    }

    fn upload(&self, read: Reads, hashes: &[Hash]) -> Result<()> {
        let send = |batch: &[_]| self.post("blobs", "", &pack(&json!({}), batch)?, Some(Duration::ZERO)).map(drop);
        let (says, hears) = sync_channel::<Vec<_>>(0);
        let (hears, failed) = (Mutex::new(hears), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let mut senders = vec![];
            let mut batch = vec![];
            let mut size = 0;
            for hash in hashes {
                let data = read(*hash)?;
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

    fn put(&self, folder: &mut Locked, to: &Move, untold: &[String], have: Blobs) -> Result<Put> {
        put_with(folder, to, untold, have, &mut |wanted| self.fetch(wanted))
    }

    /// The first of these contents. Not all of it is in memory at once. An answer has its limits too, and what
    /// isn't in it is asked for again.
    fn fetch(&self, wanted: &[Hash]) -> Result<Blobs> {
        fetch(&self.link, &self.project, &next(wanted))
    }

    /// Puts the files that a message shows next to the directory, where nothing takes them for its own, and
    /// says in the answer where they are.
    pub fn lay_out(&self, root: &Path, reply: &mut Reply) -> Result<Vec<Shown>> {
        #[derive(Deserialize)]
        struct File {
            name: String,
            r#type: String,
            blob: Hash,
        }
        let Some(files) = reply.get("files").cloned() else { return Ok(vec![]) };
        let files: Vec<File> = serde_json::from_value(files)?;
        // What others name must not lead anywhere else, and neither may what lies there already.
        let own = Own::make(root, SHOWN.as_ref())?;
        let mut shown = vec![];
        for File { name, r#type, blob } in files {
            let Some(data) = self.fetch(&[blob])?.remove(&blob) else { continue };
            // Somebody else has given it this name.
            let name: String = name.chars().map(|c| if c.is_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
            // Letters can have four bytes, and a name has at most 255. The end says what it is.
            let name = &name[name.ceil_char_boundary(name.len().saturating_sub(200))..];
            let name = format!("{}-{name}", &blob.to_string()[..8]);
            own.write(&name, &data)?;
            shown.push(Shown { kind: r#type, path: root.join(SHOWN).join(name), data });
        }
        tidy(&own, MOST_SHOWN, &shown)?;
        reply.put("files", shown.iter().map(|file| file.path.display().to_string()).collect::<Vec<_>>());
        Ok(shown)
    }

    /// Says once what isn't here because the person has to say yes first.
    fn with_waits(&self, mut answer: Answer, folder: &Locked, left_out: &mut LeftOut, errand: &Errand) -> Answer {
        let commands = self.gate.asks_for();
        if errand.command == "keep" || *folder.waits() == left_out.waits && commands == left_out.commands {
            return answer;
        }
        let project = project_of(folder.root()).unwrap_or(folder.root());
        let there = format!("cd {} && {}", local::quoted(&project.to_string_lossy()), local::typed());
        let mut said = vec![];
        if commands != left_out.commands && !commands.is_empty() {
            said.push(format!(
                "Nothing of yours lands before this computer has tried it out, and your person hasn't said yes yet to what the checks run here: {}. Only they can say it, so ask them to type it themselves: {there}",
                some(commands.iter().map(|run| short(&shown(run), 100)), 3),
            ));
        }
        left_out.commands = commands;
        let is_new = *folder.waits() != left_out.waits;
        left_out.waits = folder.waits().clone();
        let never = self.gate.never(folder, &Hub { desk: self, have: &Blobs::new() }).unwrap_or_default();
        let say = |is_never: bool| {
            let waits = left_out.waits.values().filter(|wait| is_new && never.contains(&wait.path) == is_never);
            waits.map(|wait| format!("{} ({}{})", shown(&leading(&wait.path)), if wait.file.is_none() { "deleted, " } else { "" }, wait.by)).collect::<Vec<_>>()
        };
        let (files, links) = (say(false), say(true));
        if !files.is_empty() {
            said.push(format!(
                "Programs run this by themselves, and it isn't from your person: {}. This directory keeps what it had until they say yes. Ask them to type in a terminal: {there}",
                some(files, 5),
            ));
        }
        if !links.is_empty() {
            said.push(format!("These links never come into this directory, because programs follow them by themselves and this computer doesn't know whose they are: {}. Such a link has to lead straight to something in the project, like ../tools/hooks. Whoever wants one of them as it is makes the same link here.", some(links, 5)));
        }
        if !said.is_empty() {
            answer.reply.put("waits", said.join("\n"));
        }
        answer
    }

    /// What is in a file of the project, or nothing if this computer has no key for it.
    pub fn content(&self, file: FileRef) -> Result<Option<Arc<[u8]>>> {
        let data = Hub { desk: self, have: &Blobs::new() }.contents(&[file.hash])?.remove(0);
        if file.kind != Kind::Sealed {
            return Ok(Some(data));
        }
        Ok(keys(&self.link, &self.project, false)?.open(&data, b"").ok().map(Arc::from))
    }

    /// What the person of this directory, which may be another one of the project, has to be asked about.
    pub fn asks(&self, folder: &Locked) -> Result<Vec<Wait>> {
        self.gate.asks(folder, &Hub { desk: self, have: &Blobs::new() })
    }

    /// The person has said yes to exactly these.
    pub fn may_come(&self, waits: &[Wait]) -> Result<()> {
        self.gate.add(waits.iter().map(|wait| (wait.path.as_str(), wait.file, wait.had)))
    }

    fn send(&self, command: &str, how: &str, request: &Request, contents: &[(Hash, Arc<[u8]>)], id: &str, wait: Option<Duration>) -> Result<(Response, Blobs)> {
        let got = self.got.names();
        // The day of what lands is the day where the person is.
        let mut headers = format!("{how}x-knujia-call: {id}\r\nx-knujia-zone: {}\r\n", zone(now()) / 60_000);
        if !got.is_empty() {
            headers += &format!("x-knujia-got: {}\r\n", got.join(","));
        }
        let answer: (Response, _) = unpack(&self.post(command, &headers, &pack(request, contents)?, wait)?).map_err(|e| self.link.explain(e))?;
        let mut project = self.link.project.lock().unwrap_or_else(PoisonError::into_inner);
        if project.is_none() && let Some(first) = answer.0.project {
            Own::make(self.folder.root(), DESK.as_ref())?.write(FIRST, &serde_json::to_vec(&first)?)?;
            *project = Some(first);
        }
        drop(project);
        self.got.remove(&got);
        let (response, _): &(Response, Blobs) = &answer;
        // Only these bring something into line, whatever the hub says. What a reviewer has repaired runs on their side.
        if ["land", "undo"].contains(&command) && response.reply.get("handed_in").is_some() || command == "review" {
            // Where that can't be written, in a sandbox, the keeper does all of this.
            _ = self.gate.is_handed_in();
        }
        Ok(answer)
    }

    /// The program that the agent ran in has ended.
    pub fn say_gone(&self) -> Result<()> {
        self.post("gone", QUIET, b"", None).map(drop)
    }

    /// The only way out for whatever an agent or a folder has to say.
    fn post(&self, what: &str, headers: &str, body: &[u8], wait: Option<Duration>) -> Result<Vec<u8>> {
        self.stays_here(&*self.leaks()?, SENT, body)?;
        self.link.post_within(wait, &format!("p/{}/{what}", self.project), headers, body)
    }
}

/// Matches [`checks::next`]'s batch cap when filtering a miss against pre-loaded blobs.
const FETCH_LIMIT: usize = 1000;

/// Puts `to` in place, transferring pre-loaded `have` blobs once to the folder without discarding
/// them on a miss and capping each miss fetch to `FETCH_LIMIT` unique hashes.
fn put_with(folder: &mut Locked, to: &Move, untold: &[String], mut have: Blobs, fetch: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
    folder.put(to, untold, &mut |wanted| {
        let Some(&first) = wanted.first() else { return Ok(Blobs::new()) };
        if have.is_empty() {
            return fetch(wanted);
        }
        if have.contains_key(&first) {
            return Ok(std::mem::take(&mut have));
        }
        let mut seen = HashSet::new();
        let missing: Vec<Hash> = wanted.iter().copied().filter(|hash| !have.contains_key(hash) && seen.insert(*hash)).take(FETCH_LIMIT).collect();
        let fetched = fetch(&missing)?;
        have.extend(fetched);
        Ok(std::mem::take(&mut have))
    })
}

/// Contents that the hub has: the first of them, and as many more as fit into an answer.
fn fetch(link: &Connection, project: &str, hashes: &[Hash]) -> Result<Blobs> {
    let answer = link.post(&format!("p/{project}/fetch"), "", &serde_json::to_vec(&json!({ "blobs": hashes }))?, Duration::ZERO)?;
    Ok(unpack::<Value>(&answer)?.1)
}

/// A file that isn't saved, and why.
fn unfit_line((path, why): &(String, String)) -> String {
    format!("{}: {why}", shown(path))
}

fn say_kept(reply: &mut Reply, kept: &[PathBuf]) {
    if !kept.is_empty() {
        let places: Vec<String> = kept.iter().map(|at| at.display().to_string()).collect();
        reply.put("kept", format!("Files that no version has were in the way. They are in {} now.", places.join(" and ")));
    }
}

/// Where the contents of files come from: the directory, or what was kept.
type Reads<'a> = &'a dyn Fn(Hash) -> Result<Arc<[u8]>>;

fn hashes(request: &Request) -> HashSet<Hash> {
    request.desk.iter().flat_map(|desk| desk.edits.values().flatten()).map(|file| file.hash).collect()
}

pub fn tells(command: &str) -> bool {
    commands::find(command).is_ok_and(|command| command.is(Mark::Tells))
}

/// The hub, for whoever asks what comes in, with what it has sent along.
struct Hub<'a> {
    desk: &'a Desk,
    have: &'a Blobs,
}

impl Asks for Hub<'_> {
    fn contents(&self, hashes: &[Hash]) -> Result<Vec<Arc<[u8]>>> {
        let mut got: Blobs = hashes.iter().filter_map(|hash| Some((*hash, self.have.get(hash)?.clone()))).collect();
        loop {
            let missing: Vec<Hash> = hashes.iter().copied().filter(|hash| !got.contains_key(hash)).collect();
            let Some(first) = missing.first() else { return Ok(hashes.iter().map(|hash| got[hash].clone()).collect()) };
            got.extend(self.desk.fetch(&missing)?);
            if !got.contains_key(first) {
                fail!("missing_object", "The hub has not sent {first}.");
            }
        }
    }

    fn whose(&self, files: &Edits) -> Result<BTreeMap<String, Vec<Version>>> {
        Ok(serde_json::from_slice(&self.desk.post("whose", "", &serde_json::to_vec(files)?, Some(Duration::ZERO))?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_what_was_shown_the_newest_stays() {
        let dir = tempfile::tempdir().unwrap();
        let own = Own::make(dir.path(), SHOWN.as_ref()).unwrap();
        for (i, name) in ["00000001-a.log", "00000002-b.log", "00000003-c.log", "mine.txt"].into_iter().enumerate() {
            own.write(name, b"12345").unwrap();
            let time = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1000 + i as u64);
            own.file(name, OFlags::WRONLY).unwrap().set_modified(time).unwrap();
        }
        let now = Shown { kind: "text/plain".into(), path: dir.path().join(SHOWN).join("00000001-a.log"), data: Arc::from(*b"12345") };
        tidy(&own, 10, &[now]).unwrap();
        let mut names = own.names().unwrap();
        names.sort();
        assert_eq!(names, ["00000001-a.log", "00000003-c.log", "mine.txt"]);
    }

    fn build_move(count: usize, payload_len: usize) -> (Move, Blobs, Vec<(String, Hash, Arc<[u8]>)>) {
        let mut files = Edits::new();
        let mut all = Blobs::new();
        let mut list = Vec::with_capacity(count);
        for i in 0..count {
            let path = format!("p{:02}/q{:02}/f{:04}.txt", i / 100, (i / 10) % 10, i);
            let mut data = format!("blob-{i:05}-").into_bytes();
            if data.len() < payload_len {
                data.resize(payload_len, b'x');
            }
            let hash = Hash::of(&data);
            let arc: Arc<[u8]> = data.into();
            files.insert(path.clone(), Some(FileRef { kind: Kind::File, hash }));
            all.insert(hash, arc.clone());
            list.push((path, hash, arc));
        }
        let tree = Hash::of(format!("tree-{count}-{payload_len}").as_bytes());
        let to = Move { workspace: Some(knujia_core::ids::WorkspaceId(1)), tree, on: None, files, left_out: Edits::new() };
        (to, all, list)
    }

    #[test]
    fn put_with_writes_mixed_cached_and_missing_blobs() {
        let (to, all, list) = build_move(40, 64);
        let mut have = Blobs::new();
        for (i, (_, hash, data)) in list.iter().enumerate() {
            if i != 0 && i != 17 && i != 39 {
                have.insert(*hash, data.clone());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        let res = put_with(&mut locked, &to, &[], have, &mut |wanted| {
            let mut out = Blobs::new();
            for hash in next(wanted) {
                out.insert(hash, all[&hash].clone());
            }
            Ok(out)
        }).unwrap();
        assert_eq!(res, Put::Done { kept: None });
        for (path, _, data) in &list {
            assert_eq!(&std::fs::read(dir.path().join(path)).unwrap()[..], &**data);
        }

        // Missing blob returns missing_object.
        let dir2 = tempfile::tempdir().unwrap();
        let folder2 = Folder::open(dir2.path(), dir2.path().join(".knujia")).unwrap();
        let mut locked2 = folder2.lock(Duration::ZERO).unwrap();
        let err = put_with(&mut locked2, &to, &[], Blobs::new(), &mut |_| Ok(Blobs::new())).unwrap_err();
        assert!(err.is("missing_object"), "{err:?}");
    }

    fn assert_single_miss_fetches_once(miss_idx: usize) {
        let (to, all, list) = build_move(5_001, 32);
        let missing_hash = list[miss_idx].1;
        let mut have = Blobs::with_capacity(5_000);
        for (i, (_, hash, data)) in list.iter().enumerate() {
            if i != miss_idx {
                have.insert(*hash, data.clone());
            }
        }
        assert_eq!(have.len(), 5_000);

        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        let mut fetch_calls = 0usize;
        let mut fetched_hashes = Vec::new();
        let res = put_with(&mut locked, &to, &[], have, &mut |wanted| {
            fetch_calls += 1;
            let batch = next(wanted);
            let mut out = Blobs::with_capacity(batch.len());
            for hash in batch {
                fetched_hashes.push(hash);
                out.insert(hash, all[&hash].clone());
            }
            Ok(out)
        }).unwrap();
        assert_eq!(res, Put::Done { kept: None }, "miss_idx={miss_idx}");
        assert_eq!(fetch_calls, 1, "miss_idx={miss_idx}");
        assert_eq!(fetched_hashes, vec![missing_hash], "miss_idx={miss_idx}");
        assert_eq!(&std::fs::read(dir.path().join(&list[miss_idx].0)).unwrap()[..], &*list[miss_idx].2);
        assert_eq!(&std::fs::read(dir.path().join(&list[0].0)).unwrap()[..], &*list[0].2);
        assert_eq!(&std::fs::read(dir.path().join(&list[5_000].0)).unwrap()[..], &*list[5_000].2);
    }

    #[test]
    fn single_miss_at_index_zero_with_5000_cached_blobs_fetches_once() {
        assert_single_miss_fetches_once(0);
    }

    #[test]
    fn single_miss_at_index_500_with_5000_cached_blobs_fetches_once() {
        assert_single_miss_fetches_once(500);
    }

    #[test]
    fn single_miss_past_window_with_5000_cached_blobs_fetches_once() {
        assert_single_miss_fetches_once(4_800);
    }

    #[test]
    fn partial_batch_fetches_never_refetch_preloaded_blobs() {
        let (to, all, list) = build_move(600, 64);
        let mut have = Blobs::new();
        let mut expected_missing = HashSet::new();
        for (i, (_, hash, data)) in list.iter().enumerate() {
            if i % 12 == 0 {
                expected_missing.insert(*hash);
            } else {
                have.insert(*hash, data.clone());
            }
        }
        assert_eq!(expected_missing.len(), 50);

        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        let mut fetch_calls = 0usize;
        let mut fetched_hashes = Vec::new();
        let res = put_with(&mut locked, &to, &[], have, &mut |wanted| {
            fetch_calls += 1;
            let mut out = Blobs::new();
            // Simulate a tight hub response cap returning at most 10 blobs per call.
            for hash in next(wanted).into_iter().take(10) {
                fetched_hashes.push(hash);
                out.insert(hash, all[&hash].clone());
            }
            Ok(out)
        }).unwrap();
        assert_eq!(res, Put::Done { kept: None });
        assert_eq!(fetch_calls, 5);
        assert_eq!(fetched_hashes.len(), 50);
        assert!(fetched_hashes.iter().all(|h| expected_missing.contains(h)));
        for (path, _, data) in &list {
            assert_eq!(&std::fs::read(dir.path().join(path)).unwrap()[..], &**data);
        }
    }

    #[test]
    #[ignore]
    fn bench_put_mixed_receipts_and_misses() {
        let (to, all, list) = build_move(5_000, 1024);
        // 50 scattered misses including index 0 and middle; remaining 4,950 pre-loaded in `have`.
        let mut preloaded = Blobs::new();
        let mut expected_missing = HashSet::new();
        for (i, (_, hash, data)) in list.iter().enumerate() {
            if i % 100 == 0 {
                expected_missing.insert(*hash);
            } else {
                preloaded.insert(*hash, data.clone());
            }
        }
        assert_eq!(expected_missing.len(), 50);
        assert_eq!(preloaded.len(), 4_950);

        let mut times = Vec::with_capacity(5);
        for run in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            let mut fetch_calls = 0usize;
            let mut total_hashes_fetched = 0usize;
            let start = std::time::Instant::now();
            let res = put_with(&mut locked, &to, &[], preloaded.clone(), &mut |wanted| {
                fetch_calls += 1;
                let batch = next(wanted);
                let mut out = Blobs::new();
                let mut bytes = 0usize;
                for hash in batch {
                    assert!(expected_missing.contains(&hash), "re-fetched pre-loaded blob {hash}");
                    let data = all[&hash].clone();
                    if !out.is_empty() && bytes + data.len() > ALONG {
                        break;
                    }
                    bytes += data.len();
                    total_hashes_fetched += 1;
                    out.insert(hash, data);
                }
                Ok(out)
            }).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(res, Put::Done { kept: None });
            assert_eq!(total_hashes_fetched, 50);
            assert!(fetch_calls <= 2, "expected at most 2 fetch calls, got {fetch_calls}");
            eprintln!(
                "bench_put_mixed_receipts_and_misses run {}: {:.2} ms (fetch_calls={}, total_hashes_fetched={})",
                run + 1,
                ms,
                fetch_calls,
                total_hashes_fetched
            );
            if run == 0 {
                assert_eq!(&std::fs::read(dir.path().join(&list[0].0)).unwrap()[..], &*list[0].2);
                assert_eq!(&std::fs::read(dir.path().join(&list[2500].0)).unwrap()[..], &*list[2500].2);
                assert_eq!(&std::fs::read(dir.path().join(&list[4999].0)).unwrap()[..], &*list[4999].2);
            }
            times.push(ms);
        }
        times.sort_by(f64::total_cmp);
        eprintln!("bench_put_mixed_receipts_and_misses median: {:.2} ms", times[times.len() / 2]);
    }
}
