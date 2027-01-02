//! A repository that somebody has elsewhere, such as on GitHub, by the link that people copy from their browser.

use crate::program::{ask, ask_far, failure, for_person, local, run, run_far};
use crate::{Shared, place, repository, shared, without_password};
use knujia_core::{Result, err, fail};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// How long a history may take to come.
const LIMIT: Duration = Duration::from_secs(3600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// For Git. Nobody is asked for a password, and none is in it.
    address: String,
    /// "pat/shop".
    pub title: String,
    /// "shop".
    pub name: String,
    /// The same for every way to write it.
    key: String,
}

impl Link {
    /// `None` if it is none. A name alone isn't, and no folder on this computer either: Git runs what is named there.
    pub fn read(text: &str) -> Option<Link> {
        let text = text.trim();
        if text.starts_with('-') || text.len() > 1000 || text.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return None;
        }
        let whole = text.split(['?', '#']).next()?.split("/-/").next()?.trim_end_matches('/');
        let (begin, host, path) = if let Some((scheme, rest)) = whole.split_once("://") {
            let (host, path) = rest.split_once('/')?;
            match scheme {
                "http" | "https" => (format!("{scheme}://"), host.rsplit('@').next()?, path),
                "ssh" | "git" => (format!("{scheme}://"), host, path),
                _ => return None,
            }
        } else if let Some((host, path)) = whole.split_once(':').filter(|(host, _)| !host.contains('/')) {
            (String::new(), host, path)
        } else {
            let (host, path) = whole.split_once('/')?;
            ("https://".into(), Some(host).filter(|host| host.contains('.') && !host.starts_with('.'))?, path)
        };
        let bare = host.rsplit('@').next()?.split(':').next()?.to_lowercase();
        let bare = bare.strip_prefix("www.").unwrap_or(&bare);
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let is_github = bare == "github.com";
        // Behind these two stands which page of it somebody was looking at.
        let parts = if is_github { parts.get(..2)? } else { &parts[..] };
        let name = parts.last()?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        if bare.is_empty() || host.starts_with('-') || name.is_empty() || name.starts_with('.') || parts.len() < 2 {
            return None;
        }
        let title = format!("{}/{name}", parts[parts.len() - 2]);
        let way = if begin.is_empty() { format!("{host}:") } else { format!("{begin}{host}/") };
        let address = if is_github { format!("{}{title}.git", way.replace("www.", "").replace("http://", "https://")) } else { format!("{way}{path}") };
        let key = format!("{bare}/{}", parts.join("/").trim_end_matches(".git")).to_lowercase();
        Some(Link { address, title, name: name.into(), key })
    }

    /// Whether the repository in this folder came from there.
    pub fn is_origin_of(&self, dir: &Path) -> bool {
        dir.join(".git").exists() && repository(dir).and_then(|it| Link::read(&it.remote?)).is_some_and(|link| link.key == self.key)
    }

    /// For Git.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// How somebody types it.
    pub fn title_to_type(&self) -> String {
        self.address.trim_start_matches("https://").trim_end_matches(".git").into()
    }

    /// What people call that place.
    pub fn place(&self) -> String {
        place(&self.address)
    }

    /// Many have only a key for SSH, or only a password for the other way, and it isn't in the link which.
    fn by_ssh(&self) -> Option<String> {
        self.address.strip_prefix("https://github.com/").map(|path| format!("git@github.com:{path}"))
    }

    /// Makes `dir`, which mustn't be there, a repository with all that is there, and the files of its main branch.
    /// Nothing of it runs here, and nothing changes there.
    pub fn bring(&self, dir: &Path) -> Result<()> {
        let first = match self.bring_from(&self.address, dir) {
            Err(error) if error.is("git_sign_in") => error,
            Err(error) if error.is("git_failed") => return Err(err!("git_failed", "{}", error.message).next("Look whether the link is right and the network is there, and do the same again. Nothing has changed yet.")),
            done => return done,
        };
        if let Some(address) = self.by_ssh()
            && self.bring_from(&address, dir).is_ok()
        {
            return Ok(());
        }
        let place = self.place();
        let error = err!("git_sign_in", "{place} doesn't show {} to this computer. Either there is no such project, or it is private and Git isn't signed in there.", self.title);
        Err(if place == "GitHub" {
            error.next("If the link is right, the person signs in with GitHub's own program (https://cli.github.com), in a terminal: gh auth login && gh auth setup-git. Then do the same again.")
        } else {
            error.next(format!("If the link is right, the person signs Git in, so that this works in a terminal: git ls-remote {}. Then do the same again. Git said: {}", without_password(&self.address), first.message))
        })
    }

    fn bring_from(&self, address: &str, dir: &Path) -> Result<()> {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        std::fs::create_dir_all(dir)?;
        let git = dir.join(".git");
        let far = |args: &[&str]| run_far(&git, args, &format!("get {}", self.title), LIMIT, u64::MAX, &AtomicBool::new(false));
        let near = |args: &[&str], what: &str| run(for_person(dir).args(["-c", "core.hooksPath=/dev/null"]).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()), what);
        near(&["init", "--quiet", "--template="], "make a repository")?;
        run(local(&git).args(["config", "remote.origin.url", address]), "write down where it is from")?;
        run(local(&git).args(["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]), "write down where it is from")?;
        let head = far(&["ls-remote", "--symref", "--", address, "HEAD"])?;
        let head = String::from_utf8_lossy(&head);
        let Some(branch) = head.lines().find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD")).filter(|name| !name.starts_with('-')) else {
            return Err(err!("git_empty", "There is nothing in {} yet.", self.title).next("knujia init in the folder with its files makes that a project."));
        };
        far(&["fetch", "--quiet", "--no-recurse-submodules", "--", "origin"])?;
        near(&["checkout", "--quiet", "-B", branch, "--track", &format!("origin/{branch}")], "lay out the files")?;
        // Otherwise it would count as deleted, here and there.
        let differs = ask(dir, &["status", "--porcelain", "-z", "--ignore-submodules"]).ok_or_else(|| failure("compare the files", b""))?;
        if let Some(file) = differs.split('\0').next().and_then(|line| line.get(3..)) {
            fail!("not_all_here", "Not all files of {} can be in one folder on this computer, such as {file}. Mostly that is because two names differ only in capital letters.", self.title);
        }
        Ok(())
    }

    /// Whether whoever sits here may push to where this repository came from: see [`shared`]. One that [`Link::bring`]
    /// has made remembers the way on which that works.
    pub fn shared(&self, dir: &Path, is_ours: bool) -> Option<Shared> {
        let other = || {
            let (git, address) = (dir.join(".git"), self.by_ssh().filter(|_| is_ours && !has_others(dir))?);
            let set = |address: &str| run(local(&git).args(["config", "remote.origin.url", address]), "write down where it is from").ok();
            set(&address)?;
            shared(dir).or_else(|| {
                set(&self.address);
                None
            })
        };
        shared(dir).or_else(other)
    }
}

/// Where this repository came from, for Git.
pub fn origin(dir: &Path) -> Option<String> {
    repository(dir)?.remote
}

/// Whether the newest commit here is also the newest of the main branch where it came from. `None` if nobody answers.
pub fn is_newest(dir: &Path) -> Option<bool> {
    let origin = ask(dir, &["remote", "get-url", "origin"])?;
    let there = ask_far(dir, &["ls-remote", "--", origin.trim(), "HEAD"])?;
    Some(there.split_whitespace().next()? == ask(dir, &["rev-parse", "HEAD"])?.trim())
}

/// What somebody wants to know of a repository before they bring it over.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// The short name of the newest.
    pub newest: String,
    pub commits: usize,
    pub people: usize,
    pub files: usize,
    /// Other repositories in it, which Git only names.
    pub submodules: usize,
    /// Files of which only a note is here, because Git LFS isn't.
    pub notes: usize,
}

pub fn look(dir: &Path) -> Result<Look> {
    let ask = |args: &[&str]| ask(dir, args).ok_or_else(|| failure("look at the history", b""));
    let people = ask(&["log", "--format=%ae"])?;
    let files = ask(&["ls-tree", "-r", "-z", "HEAD"])?;
    let submodules = files.split('\0').filter(|line| line.starts_with("160000 ")).count();
    let large = ask(&["ls-files", "-z", "--", ":(attr:filter=lfs)"])?;
    let is_note = |path: &&str| std::fs::metadata(dir.join(path)).is_ok_and(|file| file.len() < 1000) && std::fs::read(dir.join(path)).is_ok_and(|text| text.starts_with(b"version https://git-lfs"));
    Ok(Look {
        newest: ask(&["rev-parse", "--short", "HEAD"])?.trim().into(),
        commits: people.lines().count(),
        people: people.lines().map(str::to_lowercase).collect::<HashSet<_>>().len(),
        files: files.split_terminator('\0').count() - submodules,
        submodules,
        notes: large.split_terminator('\0').filter(is_note).count(),
    })
}

/// Whether Git has something else there than what is in the folder.
fn has_others(dir: &Path) -> bool {
    look(dir).is_ok_and(|look| look.submodules + look.notes > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_read_however_somebody_copied_it() {
        for text in ["github.com/Pat/shop", "https://github.com/Pat/shop", "https://www.github.com/Pat/shop.git", "http://github.com/Pat/shop/", "https://github.com/Pat/shop/tree/main/src?x=1#L5", "https://pat:secret@github.com/Pat/shop"] {
            let link = Link::read(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((&*link.address, &*link.title, &*link.name, &*link.key), ("https://github.com/Pat/shop.git", "Pat/shop", "shop", "github.com/pat/shop"), "{text}");
        }
        for (text, address, title) in [
            ("git@github.com:Pat/shop.git", "git@github.com:Pat/shop.git", "Pat/shop"),
            ("ssh://git@github.com/Pat/shop", "ssh://git@github.com/Pat/shop.git", "Pat/shop"),
            ("https://gitlab.com/a/b/shop/-/tree/main", "https://gitlab.com/a/b/shop", "b/shop"),
            ("git@example.org:/x/shop.git", "git@example.org:/x/shop.git", "x/shop"),
        ] {
            let link = Link::read(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((&*link.address, &*link.title), (address, title));
            assert_eq!(Link::read(&link.title_to_type()).unwrap().key, link.key);
        }
        for text in ["shop", "my shop", "pat/shop", "/home/pat/shop", "./a/b", "../a/b", "file:///a/b", "ext::sh -c x/y", "--upload-pack=x/y", "github.com", "github.com/pat", "https://github.com/pat", "-oProxyCommand=x:a/b", "https://-x/a/b", "https://github.com/a/..", "", "://", ":/", "a:b"] {
            assert_eq!(Link::read(text), None, "{text}");
        }
    }
}
