//! A project becomes public. Before that its owner reads what everybody will see then, and what of it looks
//! as if it wasn't meant for them.

use crate::hub::{Caller, Hub};
use crate::landing;
use crate::people::{Need, Place};
use crate::project::{Project, View};
use crate::talk;
use crate::view::about::picture;
use knujia_core::diff::{MAX_TEXT, is_text};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, FileRef, Kind, Node, Source, diff_trees, files};
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, Result, err, fail, keys, paths};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// So much is read before somebody gets an answer. More than that is nobody's own work.
const MOST: u64 = if cfg!(test) { 1 } else { 256 } << 20;

/// What everybody would see.
#[derive(Debug)]
pub struct Ahead {
    /// The last change that is in it, by its hash: after a hub has gone back, another one can have its number.
    pub at: Hash,
    pub files: usize,
    /// How many changes there have been, and since when.
    pub past: (usize, Millis),
    /// The file that says under which licence it is.
    pub licence: Option<String>,
    /// What one should look at first: keys, then files with secrets, then addresses.
    pub odd: Vec<Odd>,
    /// Whether something was too large to look at all of it.
    pub is_too_much: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Odd {
    pub what: What,
    /// A path, or nothing for the words of a change.
    pub path: String,
    pub line: usize,
    /// Where it was, if it isn't there any more.
    pub change: Option<ChangeId>,
    /// In so many other places it is, too.
    pub others: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    /// Whose door it opens.
    Key(&'static str),
    /// A file that is a secret by its name.
    Secret,
    Address(String),
}

/// What others may do with it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Licence {
    /// As they like, if they say whose it was.
    Mit,
    /// The same, if what they make of it stays open too.
    Agpl,
    /// They only look, and nobody has to write a file for that.
    Nothing,
}

struct Look {
    odd: BTreeMap<What, Vec<Odd>>,
    /// Contents and names that have been looked at.
    known: HashSet<Hash>,
    secrets: HashSet<String>,
    left: u64,
    is_too_much: bool,
}

impl Look {
    fn found(&mut self, what: What, path: &str, line: usize, change: Option<ChangeId>) {
        let all = self.odd.entry(what.clone()).or_default();
        // Every key counts by itself. An address is the same one everywhere.
        match all.first_mut().filter(|_| matches!(what, What::Address(_))) {
            Some(first) => first.others += 1,
            None => all.push(Odd { what, path: path.into(), line, change, others: 0 }),
        }
    }

    /// The name counts also where another file has the same content.
    fn file(&mut self, view: &View, path: &str, hash: Hash, change: Option<ChangeId>) {
        if paths::is_secret(path) && self.secrets.insert(path.into()) {
            self.found(What::Secret, path, 0, change);
        }
        // Pictures would use up the room that is for texts. An SVG is one.
        if picture(path).is_some_and(|kind| kind != "image/svg+xml") || !self.known.insert(hash) {
            return;
        }
        // What was there long ago may be gone.
        let Ok(size) = view.size(hash) else { return };
        if size > self.left {
            (self.left, self.is_too_much) = (0, true);
            return;
        }
        self.left -= size;
        let Ok(text) = view.blob(hash) else { return };
        self.is_too_much |= text.len() > MAX_TEXT && is_text(&text[..MAX_TEXT]);
        self.text(path, &text, change);
    }

    fn text(&mut self, path: &str, text: &[u8], change: Option<ChangeId>) {
        keys::find(path, text).iter().for_each(|key| self.found(What::Key(key.whose), path, key.line, change));
        addresses(text).into_iter().for_each(|(line, address)| self.found(What::Address(address), path, line, change));
    }
}

/// Mail addresses of somebody, each once, with the line where it is first.
fn addresses(text: &[u8]) -> Vec<(usize, String)> {
    let mut found = HashMap::new();
    if !is_text(text) {
        return vec![];
    }
    for (at, line) in text.split(|c| *c == b'\n').enumerate().filter(|(_, line)| line.contains(&b'@')) {
        for word in line.split(|c| !c.is_ascii_alphanumeric() && !b"._%+-@".contains(c)) {
            let Ok(word) = std::str::from_utf8(word) else { continue };
            let word = word.trim_matches(['.', '-', '_', '%', '+']).to_lowercase();
            if is_address(&word) {
                found.entry(word).or_insert(at + 1);
            }
        }
    }
    let mut found: Vec<_> = found.into_iter().map(|(address, line)| (line, address)).collect();
    found.sort();
    found
}

fn is_address(word: &str) -> bool {
    let Some((name, host)) = word.split_once('@') else { return false };
    let Some((site, end)) = host.rsplit_once('.') else { return false };
    let is_end = (2..=18).contains(&end.len()) && end.bytes().all(|c| c.is_ascii_alphabetic()) && !["test", "invalid", "example", "localhost", "local"].contains(&end);
    // Names of programs and pictures have an "@" as well, and "2x.png" behind it.
    let is_site = site.len() > 1 && !site.starts_with(|c: char| c.is_ascii_digit()) && !host.contains('@') && !host.contains("..");
    let is_nobody = ["git", "noreply", "no-reply", "you", "user", "name"].contains(&name) || host.contains("noreply") || site.split('.').any(|part| part == "example");
    !name.is_empty() && word.len() < 255 && is_end && is_site && !is_nobody
}

impl Project {
    /// What everybody will see from now on, or, `with_past`, all of it since its beginning.
    pub fn ahead(&self, with_past: bool) -> Result<Arc<Ahead>> {
        // That can be long, so it is done once for every change, and only once at the same time.
        let kept = &mut self.memory.ahead.lock()[usize::from(with_past)];
        self.read(|view| {
            let head = view.head()?;
            if let Some(ahead) = kept.as_ref().filter(|ahead| ahead.at == head.hash) {
                return Ok(ahead.clone());
            }
            let all = files(view, head.tree)?;
            let mut look = Look { odd: BTreeMap::new(), known: HashSet::new(), secrets: HashSet::new(), left: MOST, is_too_much: false };
            for (path, file) in &all {
                look.file(view, path, file.hash, None);
            }
            let words = |id: ChangeId| -> Result<String> {
                let c = view.get_change(id)?;
                Ok([c.summary, c.why, c.ruled_out, c.people].join("\n"))
            };
            if with_past {
                let mut before = *EMPTY_TREE;
                for (id, tree) in view.rows::<(ChangeId, Hash)>("SELECT id, tree FROM changes ORDER BY id", ())? {
                    for (path, file) in diff_trees(view, before, tree)?.into_iter().filter_map(|d| Some((d.path, d.after?))) {
                        look.file(view, &path, file.hash, Some(id));
                    }
                    before = tree;
                    look.text("", words(id)?.as_bytes(), Some(id));
                    if look.left == 0 {
                        break;
                    }
                }
            }
            let ahead = Arc::new(Ahead {
                at: head.hash,
                files: all.len(),
                past: (head.id.0 as usize, view.get_change(ChangeId(1))?.at),
                licence: licence_of(view, head.tree)?,
                odd: look.odd.into_values().flatten().collect(),
                is_too_much: look.is_too_much,
            });
            *kept = Some(ahead.clone());
            Ok(ahead)
        })
    }
}

/// The file that says what others may do with it.
fn licence_of(view: &View, tree: Hash) -> Result<Option<String>> {
    let tree = view.tree(tree)?;
    let mut files = tree.entries().iter().filter(|e| matches!(e.node, Node::File(file) if [Kind::File, Kind::Executable].contains(&file.kind))).map(|e| &*e.name);
    Ok(files.find(|name| is_licence(name)).map(String::from))
}

/// `LICENSE`, `copying.txt` or `LICENSE-APACHE-2.0.md`, and no `license-check.py`.
fn is_licence(name: &str) -> bool {
    let name = name.to_lowercase();
    let name = [".md", ".txt", ".rst"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(&name);
    let (word, which) = name.split_once('-').unwrap_or((name, "mit"));
    let known = ["mit", "apache", "bsd", "gpl", "lgpl", "agpl", "mpl", "isc", "zlib", "cc", "bsl", "boost", "unlicense"];
    let has_ending = which.rsplit_once('.').is_some_and(|(_, end)| end.starts_with(|c: char| c.is_alphabetic()));
    ["license", "licence", "copying"].contains(&word) && !has_ending && known.contains(&which.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default())
}

impl Hub {
    /// On a hub on one's own computer there is nobody to show anything to.
    pub fn has_others(&self, place: &Place) -> Result<()> {
        self.origin().map(drop).ok_or_else(|| err!("no_others", "This hub is only for {}, so there is nobody to show {} to.", place.owner, place.address()).status(404).next("A project becomes public on a hub on the internet, on its page there."))
    }

    /// Everybody can see it from this moment on, or `with_past` all that it ever was. Only its owner decides that,
    /// and themselves, and about what they have `seen`.
    pub fn make_public(&self, place: &Place, by: &Caller, seen: Hash, with_past: bool, licence: Option<Licence>) -> Result<()> {
        place.allow(Need::Own)?;
        if !by.person {
            return Err(err!("only_people", "Only {} can make {} public, on its page.", place.owner, place.address()).status(403).next("Say so in the conversation with your person."));
        }
        self.has_others(place)?;
        let project = self.enter(place)?;
        let who = project.meet(by, true)?;
        let head = project.write(|tx| {
            let head = tx.head()?;
            if head.hash != seen {
                return Err(err!("moved", "Something has landed since you have read this. Read it again, then decide.").status(409));
            }
            if licence_of(tx, head.tree)?.is_some() {
                return Ok(head.id);
            }
            let Some(licence) = licence else { fail!("bad_input", "What may others do with it? Choose one of them.") };
            let (text, says, short) = match licence {
                Licence::Mit => (mit(&place.owner), "Everybody may use it as they like", "the MIT licence"),
                Licence::Agpl => (AGPL.to_string(), "Everybody may use it who shows what they change", "the GNU AGPL, version 3"),
                Licence::Nothing => return Ok(head.id),
            };
            // A directory, a link or `license` would keep it out, and nobody would notice.
            if let Some(there) = tx.tree(head.tree)?.entries().iter().find(|e| paths::fold_name(&e.name) == paths::fold_name("LICENSE")) {
                fail!("bad_input", "{} is in the way of {short}: it isn’t a file that says what others may do. Let an agent give it another name, or choose “Only look”.", there.name);
            }
            let mut draft = Draft::new(&**tx);
            let file = FileRef { kind: Kind::File, hash: draft.put_blob(text.into_bytes()) };
            let tree = draft.apply(head.tree, &[("LICENSE".into(), Some(file))].into())?.tree;
            tx.put(&tx.pack(draft.new)?)?;
            landing::import(tx, &who.name, head.tree, tree, says, &format!("It is public now, and that is what its owner has decided: {short}."), serde_json::Map::new())?;
            Ok(head.id)
        })?;
        self.show_from(place, by, Some(if with_past { ChangeId(0) } else { head }))
    }

    /// It is only for its team again. Whoever has a copy keeps it.
    pub fn make_private(&self, place: &Place, by: &Caller) -> Result<()> {
        place.allow(Need::Own)?;
        self.show_from(place, by, None)
    }

    /// Whoever takes it for public is careful with what they write. So that is said before it is true, and the opposite
    /// after. If something fails in between, nobody is careless, and doing it again makes up for it.
    fn show_from(&self, place: &Place, by: &Caller, since: Option<ChangeId>) -> Result<()> {
        let project = self.enter(place)?;
        if let Some(since) = since {
            let seen = if since.0 == 0 { "all of it, from its first change on".into() } else { format!("its files as they were at {since}, and every change after that") };
            let text = format!("{} has made this project public. Everybody sees {seen}, with its words. The chat, the tasks and what is in line stay with the team.", by.name);
            project.write(|tx| talk::tell_all(tx, &text))?;
        }
        let is_new = self.people.set_public(place, since)?;
        // The numbers for everybody are gone now, also if it begins again where it did before.
        *project.memory.told.lock() = None;
        if since.is_some() {
            return Ok(());
        }
        let text = format!("{} has made this project private again: only its team sees it now. Whoever has a copy keeps it.", by.name);
        project.write(|tx| if is_new || talk::told_all(tx)?.is_some() { talk::tell_all(tx, &text) } else { Ok(()) })
    }
}

/// Byte for byte as at gnu.org/licenses/agpl-3.0.txt: nobody may change it.
const AGPL: &str = include_str!("agpl.txt");

fn mit(owner: &str) -> String {
    let year = 1970 + now() / 31_556_952_000;
    include_str!("mit.txt").replace("{year}", &year.to_string()).replace("{owner}", owner)
}
