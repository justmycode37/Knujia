//! What a program would run by itself, and comes from another person, waits for a yes.
//!
//! Folders follow trunk. So whoever lands a `.claude/settings.json` or a `.vscode/tasks.json` would run it a
//! second later on everybody's computer. This computer decides, and not the hub, which may be somebody
//! else's: what has been made here is known here, and so is what its person has said yes to. Only the hub
//! that runs here, for nobody else, is believed when it says that something is the person's own.
//!
//! Nothing can become something that runs without a new file or a new link. So each file that programs come
//! to and that nobody knows waits, and so does each link on their way, and one that would lead them to
//! something that is here already and that nobody knows. A link that doesn't say plainly where it leads never
//! comes: the way there could be another one tomorrow.
//!
//! A yes, and that something was made here, count for a name together with its content, and never for a content
//! alone: under another name it can be something else. And they count until something later takes their place, so
//! nobody brings an old version back without a question.

use crate::local;
use knujia_core::merge::{Labels, merge_text};
use knujia_core::objects::{Edits, FileRef, Kind};
use knujia_core::paths::{fold_name, harmless, leading, only_tells, path_problem, runs_as_a_link, runs_by_itself, shown};
use knujia_core::wire::{Move, Version};
use knujia_core::{Hash, Result};
use knujia_folder::{Link, Locked, Reach, Wait, Waits, in_the_way};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub struct Gate {
    /// One line for each file with one content that may be on this computer.
    list: PathBuf,
    hub: String,
    hooks: Mutex<Option<(Instant, Vec<PathBuf>)>>,
}

/// How the gate asks the hub.
pub trait Asks {
    fn contents(&self, hashes: &[Hash]) -> Result<Vec<Arc<[u8]>>>;
    /// The versions that a file has come from, the newest first.
    fn whose(&self, files: &Edits) -> Result<BTreeMap<String, Vec<Version>>>;
}

/// What may be here, the oldest first.
pub struct Known {
    lines: Vec<String>,
    last: HashMap<String, usize>,
    /// The files that were deleted last, by [`fold_name`].
    gone: HashSet<String>,
}

/// How much text is merged to find out whether something was made of what is known, and out of how many versions.
const MERGES: usize = 64 << 20;
const VERSIONS: usize = 8;

/// What a file was made of, in the line after it, if that isn't what was known last.
const MADE_OF: &str = "of";

/// What `knujia connect` makes where nothing was: paths and texts.
pub static OURS: OnceLock<fn() -> Vec<(&'static str, String)>> = OnceLock::new();

/// Nobody has to read and allow that programs start us, who are here already. That is so in every project in which
/// somebody has another program than the others.
static OUR_LINES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let ours = OURS.get().map(|ours| ours()).unwrap_or_default();
    ours.iter().filter_map(|(path, text)| line(path, Some(FileRef { kind: Kind::File, hash: Hash::of(text.as_bytes()) }), None)).collect()
});

/// One file with one content, or that exactly this one, `had`, is gone.
fn line(path: &str, file: Option<FileRef>, had: Option<FileRef>) -> Option<String> {
    let what = file.map_or("gone", |file| match file.kind {
        Kind::Link => "link",
        Kind::Executable => "exec",
        Kind::Sealed => "sealed",
        _ => "file",
    });
    Some(format!("{what} {} {}", file.or(had)?.hash, fold_name(path)))
}

/// The path in such a line.
fn path_in(line: &str) -> &str {
    line.splitn(3, ' ').nth(2).unwrap_or_default()
}

impl Known {
    fn new(lines: Vec<String>) -> Known {
        // Ours are older than everything that was here.
        let ours = OUR_LINES.iter().map(|line| (line.clone(), 0));
        let last = ours.chain(lines.iter().enumerate().map(|(at, line)| (line.clone(), at + 1))).collect();
        let mut known = Known { last, gone: HashSet::new(), lines };
        known.gone = known.last_lines().into_iter().filter(|(_, line)| line.starts_with("gone ")).map(|(path, _)| path.into()).collect();
        known
    }

    fn at(&self, path: &str, file: Option<FileRef>, had: Option<FileRef>) -> Option<usize> {
        self.last.get(&line(path, file, had)?).copied()
    }

    /// Whether this version was ever here with a yes.
    fn has(&self, path: &str, file: Option<FileRef>) -> bool {
        self.at(path, file, None).is_some()
    }

    /// Whether it may take the place of `had`, which is what programs run now.
    fn may(&self, path: &str, file: Option<FileRef>, had: Option<FileRef>) -> bool {
        // Whoever has deleted a later version here means this one too.
        let is_gone = || file.is_none() && self.has(path, had) && self.gone.contains(&*fold_name(path));
        self.at(path, file, had).is_some() && !self.is_back(path, file, had) || is_gone()
    }

    /// Whether it was here before `had` was.
    fn is_back(&self, path: &str, file: Option<FileRef>, had: Option<FileRef>) -> bool {
        had != file && had.and_then(|_| self.at(path, had, None)).is_some_and(|later| self.at(path, file, had).is_some_and(|at| at < later))
    }

    /// The last line about each file.
    fn last_lines(&self) -> HashMap<&str, &str> {
        self.lines.iter().filter(|line| !line.starts_with(MADE_OF)).map(|line| (path_in(line), line.as_str())).collect()
    }

    /// The last contents of each of these files, the newest first, and what each was made of.
    fn contents(&self, paths: &Edits) -> HashMap<String, Vec<(Hash, Option<Hash>)>> {
        let mut found: HashMap<String, Vec<(Hash, Option<Hash>)>> = paths.keys().map(|path| (fold_name(path).into(), vec![])).collect();
        let mut made_of = HashMap::new();
        for line in self.lines.iter().rev() {
            let mut parts = line.splitn(3, ' ');
            let (Some(what), Some(Ok(hash)), Some(path)) = (parts.next(), parts.next().map(str::parse::<Hash>), parts.next()) else { continue };
            let Some(all) = found.get_mut(path) else { continue };
            match what {
                MADE_OF => _ = made_of.insert(path, hash),
                "file" | "exec" | "sealed" => {
                    let base = made_of.remove(path);
                    if all.len() < VERSIONS && all.iter().all(|(known, _)| *known != hash) {
                        all.push((hash, base));
                    }
                }
                _ => {}
            }
        }
        found
    }
}

/// What programs run under this name now: what is here, or in a directory that hasn't got it yet, what the person's
/// folder has. As the hub calls it, and so does the list.
fn here(folder: &Locked, path: &str) -> Option<FileRef> {
    let file = folder.what_is_at(path).or_else(|| folder.what_other_has(path).filter(|_| runs_by_itself(path)))?;
    let hash = folder.known_as(path, file.hash).unwrap_or(file.hash);
    Some(if hash == file.hash { file } else { FileRef { kind: Kind::Sealed, hash } })
}

impl Gate {
    pub fn new(hub: &str, project: &str) -> Result<Gate> {
        let name = Hash::of(format!("{hub}\n{project}").as_bytes()).to_string();
        Ok(Gate { list: local::home()?.join("yes").join(&name[..32]), hub: hub.into(), hooks: Mutex::default() })
    }

    /// Something else that is kept with the list. No check can write there, and no agent in a sandbox. One without a
    /// sandbox runs as the person, so nothing on this computer could tell them apart.
    pub fn beside(&self, what: &str) -> PathBuf {
        self.list.with_extension(what)
    }

    pub fn known(&self) -> Known {
        let text = std::fs::read(&self.list).unwrap_or_default();
        let lines: Vec<String> = String::from_utf8_lossy(&text).lines().filter(|line| !line.is_empty()).map(String::from).collect();
        Known::new(lines)
    }

    /// From now on these may be here, made of what comes third.
    pub fn add<'a>(&self, files: impl Iterator<Item = (&'a str, Option<FileRef>, Option<FileRef>)>) -> Result<()> {
        let new: Vec<(String, Option<FileRef>)> = files.filter_map(|(path, file, had)| Some((line(path, file, had)?, had.filter(|_| file.is_some())))).collect();
        if new.is_empty() {
            return Ok(());
        }
        let known = self.known();
        let last = known.last_lines();
        let made_of = |line: &str, had: Option<FileRef>| {
            let (hash, path) = (had?.hash.to_string(), path_in(line));
            last.get(path).is_none_or(|last| last.split(' ').nth(1) != Some(&hash)).then(|| format!("{MADE_OF} {hash} {path}\n"))
        };
        let new = new.iter().filter(|(line, _)| last.get(path_in(line)) != Some(&line.as_str()));
        let new: String = new.map(|(line, had)| format!("\n{line}\n{}", made_of(line, *had).unwrap_or_default())).collect();
        if new.is_empty() {
            return Ok(());
        }
        local::private_dir(self.list.parent().unwrap_or(&self.list))?;
        Ok(std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&self.list)?.write_all(new.as_bytes())?)
    }

    /// Notes what somebody has made in this directory. In a sandbox it can't be written, and then the
    /// keeper does it, which sees the same edits.
    pub fn made_here(&self, folder: &Locked, edits: &Edits, hub: &dyn Asks) {
        _ = self.add(folder.taken().iter().map(|wait| (wait.path.as_str(), wait.file, wait.had)));
        if edits.is_empty() {
            return;
        }
        let known = self.known();
        let found = folder.reach(&waiting(folder, &known, hub).unwrap_or_default(), &hooks(folder), &Edits::new());
        // Whoever makes a link means what it leads to.
        let links: Edits = edits.iter().filter(|(_, file)| file.is_some_and(|file| file.kind == Kind::Link)).map(|(path, file)| (path.clone(), *file)).collect();
        let opened = if links.is_empty() { BTreeMap::new() } else { opened(folder, &Edits::new(), &folder.reach(&[], &[], &links), &folder.reach(&[], &[], &Edits::new())).unwrap_or_default() };
        // Git runs its hooks in the person's folder, also when one of their agents has written them.
        let persons = folder.reach_in_other(&self.persons_hooks(folder));
        let is_run = |path: &str, file: FileRef| runs(path, file.kind, &found) || persons.get(path).is_some();
        let made = edits.iter().filter(|(path, file)| file.or(folder.base(path)).is_some_and(|file| is_run(path, file)));
        _ = self.add(made.map(|(path, file)| (path.as_str(), *file, folder.base(path))).chain(opened.iter().map(|(path, file)| (path.as_str(), Some(*file), None))));
    }

    /// Where the hooks of the person's folder are. Nobody loses anything if this is a minute old.
    fn persons_hooks(&self, folder: &Locked) -> Vec<PathBuf> {
        let Some(other) = folder.other() else { return vec![] };
        let mut hooks = self.hooks.lock().unwrap_or_else(PoisonError::into_inner);
        match &*hooks {
            Some((since, hooks)) if since.elapsed() < Duration::from_secs(60) => hooks.clone(),
            _ => hooks.insert((Instant::now(), knujia_git::hooks(other).into_iter().collect())).1.clone(),
        }
    }

    /// What the person's folder still has and trunk doesn't, for a directory that is new. It waits there, so it waits here
    /// too.
    pub fn guards(&self, folder: &Locked, to: &Move, hub: &dyn Asks) -> Result<Waits> {
        if !folder.is_new() {
            return Ok(Waits::new());
        }
        let known = self.known();
        let on_trunk: HashMap<_, _> = to.files.keys().map(|path| (fold_name(path), path)).collect();
        let (mut asks, mut has) = (Edits::new(), HashMap::new());
        for (path, line) in known.last_lines() {
            let path = on_trunk.get(path).map_or(path, |path| path);
            let file = to.files.get(path).copied().flatten();
            let Some(had) = folder.what_other_has(path).filter(|had| !line.starts_with("gone ") && Some(*had) != file) else { continue };
            if path_problem(path).is_none() && runs_as_a_link(path) && !known.may(path, file, here(folder, path)) && !(file.is_none() && only_tells(path, b"")) {
                asks.insert(path.into(), file);
                has.insert(path.to_string(), had);
            }
        }
        if asks.is_empty() {
            return Ok(Waits::new());
        }
        let others = self.others(folder, &known, asks.clone(), &Reach::default(), hub)?;
        Ok(others.into_iter().map(|(path, by)| (path.clone(), Wait { file: asks[&path], had: has.get(&path).copied(), by, to: None, path })).collect())
    }

    /// Which files of a move have to wait.
    pub fn holds(&self, folder: &Locked, to: &Move, hub: &dyn Asks) -> Result<Waits> {
        if to.files.is_empty() {
            return Ok(Waits::new());
        }
        let (known, hooks) = (self.known(), hooks(folder));
        let mut links = waiting(folder, &known, hub)?;
        links.retain(|link| !to.files.contains_key(&link.path));
        let (coming, to_where) = self.coming(folder, to, &known, &links, &hooks, hub)?;
        links.extend(coming.iter().cloned());
        let found = folder.reach(&links, &hooks, &Edits::new());
        // Whoever deletes such a file may take away what keeps programs from something.
        let is_asked = |path: &str, file: &Option<FileRef>| {
            let is = file.or_else(|| folder.what_is_at(path));
            let had = here(folder, path);
            // The person's folder may be behind, so that something is there says only that it was here.
            let is_here = file.is_some_and(|file| folder.is_here(path, file)) && !known.is_back(path, *file, had);
            is.is_some_and(|is| runs(path, is.kind, &found)) && !is_here && !known.may(path, *file, had)
                && !(file.is_none() && tells(path, b"", &found))
        };
        let asks = to.files.iter().filter(|(path, file)| is_asked(path, file)).map(|(path, file)| (path.clone(), *file)).collect();
        let hold = |(path, by): (String, String)| (path.clone(), Wait { file: to.files[&path], had: None, by, to: to_where.get(&path).cloned(), path });
        let mut holds: Waits = self.others(folder, &known, asks, &found, hub)?.into_iter().map(hold).collect();
        // Where only the case of a name changes, the old one goes when the new one comes.
        let new: HashMap<_, _> = to.files.iter().filter(|(path, file)| file.is_some() && !holds.contains_key(*path)).map(|(path, _)| (fold_name(path), path)).collect();
        let is_renamed = |path: &str| to.files.get(path) == Some(&None) && new.get(&fold_name(path)).is_some_and(|new| folder.is_one_file(path, new));
        let renamed: Vec<String> = holds.keys().filter(|path| is_renamed(path)).cloned().collect();
        renamed.iter().for_each(|path| _ = holds.remove(path));

        for (path, _) in to.files.iter().filter(|(_, file)| file.is_some()) {
            if let Some(away) = folder.pushes_away(path) {
                let why = format!("it would take the place of {}", shown(&leading(&away)));
                let by = holds.get(path).map_or(why.clone(), |wait| format!("{}, and {why}", wait.by));
                holds.insert(path.clone(), hold((path.clone(), by)).1);
            }
        }

        // A link that may come can lead to something that has come before it, when nothing ran it.
        let is_new = |link: &&Link| found.get(&link.path).is_some() && !holds.contains_key(&link.path) && to.files[&link.path] != folder.what_is_at(&link.path);
        let new: Vec<Link> = coming.iter().filter(is_new).cloned().collect();
        if new.is_empty() {
            return Ok(holds);
        }
        let after = folder.reach(&new, &hooks, &Edits::new());
        let mut opened = opened(folder, &to.files, &folder.reach(&[], &hooks, &Edits::new()), &after)?;
        opened.retain(|path, _| !holds.contains_key(path) && !to_where.contains_key(path));
        if let Some((path, by)) = self.strange(folder, &known, opened, &after, hub)?.into_iter().next() {
            holds.extend(new.iter().map(|link| hold((link.path.clone(), format!("it leads to {}, {by}", shown(&path))))));
        }
        Ok(holds)
    }

    /// The links in a move, and what each of them says.
    fn coming(&self, folder: &Locked, to: &Move, known: &Known, waiting: &[Link], hooks: &[PathBuf], hub: &dyn Asks) -> Result<(Vec<Link>, HashMap<String, String>)> {
        let links: Vec<(&String, Hash)> = to.files.iter().filter_map(|(path, file)| Some((path, file.filter(|file| file.kind == Kind::Link)?.hash))).collect();
        if links.is_empty() {
            return Ok(Default::default());
        }
        let targets = hub.contents(&links.iter().map(|(_, hash)| *hash).collect::<Vec<_>>())?;
        let to_where: HashMap<String, String> = links.iter().zip(targets).map(|((path, _), to)| ((*path).clone(), String::from_utf8_lossy(&to).into_owned())).collect();
        // Only what programs follow has to be plain, and the person's own may lead wherever they like.
        let all: Vec<Link> = to_where.iter().map(|(path, to)| Link { path: path.clone(), to: Some(to.clone()) }).collect();
        let found = folder.reach(&[&all[..], waiting].concat(), hooks, &Edits::new());
        let is_odd = |path: &String, leads: &str| runs(path, Kind::Link, &found) && !folder.leads_plainly(path, leads) && !known.has(path, to.files[path]) && !to.files[path].is_some_and(|file| folder.is_here(path, file));
        let odd: Edits = to_where.iter().filter(|(path, leads)| is_odd(path, leads)).map(|(path, _)| (path.clone(), to.files[path])).collect();
        let others = if odd.is_empty() { BTreeMap::new() } else { self.others(folder, known, odd, &Reach::default(), hub)? };
        let coming = to_where.iter().map(|(path, to)| Link { path: path.clone(), to: (!others.contains_key(path)).then(|| to.clone()) }).collect();
        Ok((coming, to_where))
    }

    /// Which of the files that wait in this directory may come now: what has a yes, and what nothing runs any more.
    pub fn may_come(&self, folder: &Locked, hub: &dyn Asks) -> Result<HashSet<String>> {
        let known = self.known();
        let (mut links, hooks) = (waiting(folder, &known, hub)?, hooks(folder));
        let found = folder.reach(&links, &hooks, &Edits::new());
        let is_harmless = |wait: &Wait| !wait.file.or(wait.had).is_some_and(|is| runs(&wait.path, is.kind, &found)) && folder.pushes_away(&wait.path).is_none();
        let is_free = |wait: &&Wait| may(folder, &known, wait) || is_harmless(wait);
        let mut free: HashSet<String> = folder.waits().values().filter(is_free).map(|wait| wait.path.clone()).collect();
        links.retain(|link| free.contains(&link.path) && found.get(&link.path).is_some());
        if !self.open(folder, &known, &links, hub)?.is_empty() {
            links.iter().for_each(|link| _ = free.remove(&link.path));
        }
        let stays = folder.waits().values().filter(|wait| wait.file.is_none() && !free.contains(&wait.path)).map(|wait| (fold_name(&wait.path).into(), wait.path.clone())).collect();
        free.retain(|path| folder.waits()[path].file.is_none() || in_the_way(&stays, path).is_none());
        Ok(free)
    }

    /// What this directory's person has to be asked about: what waits, and what is here already and would run
    /// with a link that waits.
    pub fn asks(&self, folder: &Locked, hub: &dyn Asks) -> Result<Vec<Wait>> {
        let known = self.known();
        let (links, never): (Vec<Link>, Vec<Link>) = waiting(folder, &known, hub)?.into_iter().partition(|link| link.to.is_some());
        let never: HashSet<&String> = never.iter().map(|link| &link.path).collect();
        let open = self.open(folder, &known, &links, hub)?;
        let is_asked = |wait: &&Wait| {
            let is_open = !open.is_empty() && wait.file.is_some_and(|file| file.kind == Kind::Link);
            !never.contains(&wait.path) && (is_open || !may(folder, &known, wait))
        };
        let mut asks: Vec<Wait> = folder.waits().values().filter(is_asked).cloned().collect();
        asks.extend(open);
        Ok(asks)
    }

    /// The links that wait and never come, because they don't say plainly where they lead.
    pub fn never(&self, folder: &Locked, hub: &dyn Asks) -> Result<HashSet<String>> {
        let links = waiting(folder, &self.known(), hub)?;
        if links.iter().all(|link| link.to.is_some()) {
            return Ok(HashSet::new());
        }
        let found = folder.reach(&links, &hooks(folder), &Edits::new());
        Ok(links.into_iter().filter(|link| link.to.is_none() && runs(&link.path, Kind::Link, &found)).map(|link| link.path).collect())
    }

    /// What is here, and runs as soon as these links are, too.
    fn open(&self, folder: &Locked, known: &Known, links: &[Link], hub: &dyn Asks) -> Result<Vec<Wait>> {
        if links.is_empty() {
            return Ok(vec![]);
        }
        let hooks = hooks(folder);
        let after = folder.reach(links, &hooks, &Edits::new());
        let opened = opened(folder, &Edits::new(), &folder.reach(&[], &hooks, &Edits::new()), &after)?;
        let files = opened.clone();
        let strange = self.strange(folder, known, opened, &after, hub)?;
        Ok(strange.into_iter().map(|(path, by)| Wait { file: Some(files[&path]), had: Some(files[&path]), by, to: folder.leads(&path), path }).collect())
    }

    /// Those that nobody knows, and whose they are.
    fn strange(&self, folder: &Locked, known: &Known, files: BTreeMap<String, FileRef>, found: &Reach, hub: &dyn Asks) -> Result<BTreeMap<String, String>> {
        let asks: Edits = files.into_iter().map(|(path, file)| (path, Some(file))).filter(|(path, file)| !known.has(path, *file)).collect();
        if asks.is_empty() { Ok(BTreeMap::new()) } else { self.others(folder, known, asks, found, hub) }
    }

    /// Takes away what only tells something, and what is the person's own. The others with whose they are.
    fn others(&self, folder: &Locked, known: &Known, mut asks: Edits, found: &Reach, hub: &dyn Asks) -> Result<BTreeMap<String, String>> {
        let texts: Vec<(String, Hash)> = asks.iter().filter(|(path, _)| tells(path, b"", found)).filter_map(|(path, file)| Some((path.clone(), file.filter(|file| file.kind == Kind::File)?.hash))).collect();
        for part in texts.chunks(200) {
            let contents = hub.contents(&part.iter().map(|(_, hash)| *hash).collect::<Vec<_>>())?;
            part.iter().zip(contents).filter(|((path, _), data)| tells(path, data, found)).for_each(|((path, _), _)| _ = asks.remove(path));
        }
        if asks.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut whose = hub.whose(&asks)?;
        let is_own = local::is_local(&self.hub) && local::known_hub()?.as_ref() == Some(&self.hub);
        let mut others = BTreeMap::new();
        for (path, file) in &asks {
            let versions = whose.remove(path).unwrap_or_default();
            // The one that is asked about isn't new, if it is an old one that comes back.
            let is_new = |v: &&Version| !known.has(&v.path, v.file) || v.file == *file;
            // What was made of something that is known, by the person's own agents, is their own too. But they
            // may have it from somebody whose work isn't on trunk.
            let landed = versions.iter().filter(|v| v.change.is_some()).take_while(is_new);
            let strange = landed.chain(versions.iter().filter(|v| v.change.is_none()).filter(is_new)).filter(|v| !v.is_own).min_by_key(|v| v.file != *file);
            if !is_own || strange.is_some() || versions.is_empty() {
                others.insert(path.clone(), strange.map_or_else(|| "the hub says that it is yours, but this computer doesn't know it".into(), by));
            }
        }
        asks.retain(|path, _| others.contains_key(path));
        let made = self.made_of_known(folder, known, asks, hub)?;
        made.iter().for_each(|(path, _)| _ = others.remove(path));
        // The next one may be made of these. If it can't be written, the merge is done again.
        _ = self.add(made.iter().map(|(path, (file, base))| (path.as_str(), Some(*file), Some(*base))));
        Ok(others)
    }

    /// Where two agents of one person have changed the same file, the hub has put both together. This computer
    /// can do the same, and then it doesn't have to believe anybody.
    fn made_of_known(&self, folder: &Locked, known: &Known, asks: Edits, hub: &dyn Asks) -> Result<BTreeMap<String, (FileRef, FileRef)>> {
        let (mut made, mut left) = (BTreeMap::new(), MERGES);
        let labels = Labels::default();
        let versions = known.contents(&asks);
        for (path, file) in asks {
            let Some(new) = file.filter(|file| file.kind != Kind::Link) else { continue };
            let mut all = versions[&*fold_name(&path)].clone();
            let kind_is_known = |hash| known.has(&path, Some(FileRef { kind: new.kind, hash }));
            // One that is known and nevertheless asked about is an old one that comes back.
            if !all.iter().any(|(hash, _)| kind_is_known(*hash)) || all.iter().any(|(hash, _)| *hash == new.hash) {
                continue;
            }
            // What is here and isn't in the list was here before that began. The base of something that waits isn't here.
            let base = folder.base(&path).filter(|_| !folder.waits().contains_key(&path));
            for file in base.into_iter().chain(folder.what_is_at(&path)).filter(|file| file.kind != Kind::Link) {
                // The hub never hears what is in a sealed one, not even by its hash.
                if let Some(hash) = folder.known_as(&path, file.hash).filter(|hash| all.iter().all(|(known, _)| known != hash)) {
                    all.push((hash, None));
                }
            }
            if all.len() < 3 {
                continue;
            }
            let get = |hash: &Hash| match hub.contents(&[*hash]) {
                Ok(data) => Ok(data.into_iter().next()),
                // It has never landed, and the hub has cleaned up.
                Err(e) if e.is("missing_object") => Ok(None),
                Err(e) => Err(e),
            };
            let Some(text) = get(&new.hash)? else { continue };
            let mut texts = HashMap::new();
            for (hash, _) in &all {
                texts.extend(get(hash)?.map(|text| (*hash, text)));
            }
            // Two that were made beside each other, out of the same one. If the later one was made of the other, it may
            // have taken something out of it, and nobody brings that back.
            'sides: for (at, (later, base)) in all.iter().enumerate() {
                let Some((base, end)) = base.and_then(|base| Some((base, all.iter().position(|(hash, _)| *hash == base)?))) else { continue };
                for (other, _) in all.get(at + 1..end).unwrap_or_default() {
                    let (Some(text_before), Some(yours), Some(trunk)) = (texts.get(&base), texts.get(later), texts.get(other)) else { continue };
                    left = left.saturating_sub(text_before.len() + yours.len() + trunk.len());
                    if left == 0 {
                        return Ok(made);
                    }
                    let both = merge_text(text_before, yours, trunk, &labels);
                    if both.regions.is_empty() && *both.text == *text {
                        made.insert(path, (new, FileRef { kind: new.kind, hash: base }));
                        break 'sides;
                    }
                }
            }
        }
        Ok(made)
    }
}

fn by(version: &Version) -> String {
    if version.by.is_empty() {
        return "nobody knows any more whose it is".into();
    }
    let who = if version.of.is_empty() || version.of == version.by { harmless(&version.by, 60) } else { format!("{} of {}", harmless(&version.by, 60), harmless(&version.of, 60)) };
    version.change.map_or_else(|| format!("by {who}, not on trunk"), |change| format!("{change} by {who}"))
}

/// Whether programs may run this by themselves. A link counts like the directory that it could be.
fn runs(path: &str, kind: Kind, found: &Reach) -> bool {
    runs_by_itself(path) || kind == Kind::Link && runs_as_a_link(path) || found.get(path).is_some()
}

/// Whether it is only read, under every name by which programs find it.
fn tells(path: &str, data: &[u8], found: &Reach) -> bool {
    only_tells(path, data) && found.get(path) != Some(true)
}

/// Whether the yes for this one was given, and not for something that came before what is here.
fn may(folder: &Locked, known: &Known, wait: &Wait) -> bool {
    known.may(&wait.path, wait.file, if wait.file.is_none() { wait.had } else { here(folder, &wait.path) })
}

/// The links that wait, and where they lead if they can ever come.
fn waiting(folder: &Locked, known: &Known, hub: &dyn Asks) -> Result<Vec<Link>> {
    let links = folder.waits().values().filter_map(|wait| Some((wait, wait.file.filter(|file| file.kind == Kind::Link)?.hash)));
    links.map(|(wait, hash)| {
        let to = match &wait.to {
            Some(to) => to.clone(),
            None => hub.contents(&[hash])?.iter().map(|to| String::from_utf8_lossy(to)).collect(),
        };
        let can_come = folder.leads_plainly(&wait.path, &to) || known.has(&wait.path, wait.file);
        Ok(Link { path: wait.path.clone(), to: can_come.then_some(to) })
    }).collect()
}

/// Where Git has its hooks. It looks there only in the person's folder.
fn hooks(folder: &Locked) -> Vec<PathBuf> {
    folder.is_persons().then(|| knujia_git::hooks(folder.root())).flatten().into_iter().collect()
}

/// What may run only now.
fn opened(folder: &Locked, coming: &Edits, before: &Reach, after: &Reach) -> Result<BTreeMap<String, FileRef>> {
    // Not at all, as far as it is no more than a text, and whatever it says.
    let how = |path: &str, found: &Reach| if !runs(path, Kind::File, found) { 0 } else if tells(path, b"", found) { 1 } else { 2 };
    folder.those(coming, &|path| how(path, after) > how(path, before))
}
