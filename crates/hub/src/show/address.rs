//! Everything has an address. What follows a project's name there is what one would say to `show`:
//! `C12`, `src/queue.rs:120-140`, `src/queue.rs:next`. An agent gets a text, a person a page, and
//! both mean the same thing by it.

use super::code::Spot;
use super::*;
use crate::outside::outside;
use crate::project::Project;
use crate::view::about;

/// Who comes by address.
#[derive(Clone, Copy)]
pub struct Visit<'a> {
    pub who: &'a Caller,
    /// What stands before everything in this project: `/p/knujia`.
    pub base: &'a str,
    /// Only for whoever isn't in the project: the change with which it became public, or C0 if its
    /// past did too. Before that there is nothing for them.
    pub since: Option<ChangeId>,
}

impl Visit<'_> {
    pub fn to(&self, what: &str) -> String {
        Visit::address(self.base, what)
    }

    pub fn address(base: &str, what: &str) -> String {
        let mut out = format!("{base}/");
        for b in what.bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => out.push(b as char),
                _ if b"-._~/:@,+()!$&'*=<>".contains(&b) => out.push(b as char),
                _ => out += &format!("%{b:02X}"),
            }
        }
        out
    }
}

impl Project {
    /// What an agent reads at an address. It is about the project as everybody has it, trunk.
    pub fn text(&self, visit: &Visit, what: &str) -> Result<String> {
        self.visited(|view| {
            // `C12/src/queue.rs` is what C12 changed there.
            let (what, path) = match what.split_once('/') {
                Some((id, path)) if !path.is_empty() && matches!(parse_ref(id), Some(Ref::Change(_))) => (id, Some(path.to_string())),
                _ => (what, None),
            };
            Ok(render(&found(&mut Look::by(view, visit, what, path)?, what)?.into()))
        })
    }

    pub(super) fn visited<T>(&self, f: impl FnOnce(&View) -> Result<T>) -> Result<T> {
        self.index.catch_up(self, Duration::from_millis(200))?;
        self.read(f)
    }
}

/// Unlike for `show`, nothing is searched for: an address either is one or it isn't.
fn found(look: &mut Look, what: &str) -> Result<Reply> {
    // A folder can have the name of anything: `team/`, `C1/`.
    if what.ends_with('/') && !what.trim_matches('/').is_empty() {
        return spot(look, what.trim_matches('/'))?.0.reply(look);
    }
    let what = what.trim_matches('/');
    match what {
        "" => return front(look),
        // The pages by name win over files.
        "team" if look.is_inside() => return things::team(look),
        "chat" if look.is_inside() => return things::chat(look, None),
        _ if let Some(before) = what.strip_prefix("chat:").filter(|_| look.is_inside()).and_then(|id| id.parse().ok()) => return things::chat(look, Some(before)),
        "about" => {
            let readme = about::first(look.view)?.ok_or_else(|| unknown(what))?;
            return code::lines(look, &readme, 1..=usize::MAX);
        }
        _ => {}
    }
    // The page of the chat, at a message or at something that it points at.
    let what = what.strip_prefix("chat/").map(|id| id.split_once('/').filter(|(_, n)| n.parse::<usize>().is_ok()).map_or(id, |(id, _)| id)).filter(|id| matches!(parse_ref(id), Some(Ref::Message(_)))).unwrap_or(what);
    // A folder can have that name, too, unless the path is from the top.
    if let Some(path) = what.strip_prefix("about/") && (path.starts_with('/') || look.node(what)?.is_none()) {
        let path = path.trim_start_matches('/');
        if look.file(path)?.is_some() {
            return code::lines(look, path, 1..=usize::MAX);
        }
    }
    if let Some(name) = what.strip_prefix('@').filter(|_| look.is_inside()) && let Some(agent) = things::agent_named(look.view, name)? {
        return things::agent(look, &agent.name);
    }
    if look.is_inside() || what.starts_with(['C', 'c']) {
        match things::by_id(look, what) {
            Ok(Some(found)) => return Ok(found),
            // Its words would tell what is there and not for them.
            Err(e) if e.status != 404 => return Err(e),
            _ => {}
        }
    }
    let (spot, lines) = spot(look, what)?;
    match lines {
        Some(lines) => code::lines(look, &spot.path, lines),
        None => spot.reply(look),
    }
}

/// The place in the code that an address means, and which lines of it.
pub(super) fn spot(look: &mut Look, what: &str) -> Result<(Spot, Option<Lines>)> {
    let nothing = || unknown(what);
    if look.node(what)?.is_some() {
        return Ok((Spot { path: what.into(), part: None, also: vec![] }, None));
    }
    let Some((path, rest)) = what.split_once(':').filter(|(_, rest)| !rest.starts_with(':')) else {
        return Ok((Spot::called(look, what)?.ok_or_else(nothing)?, None));
    };
    let path = code::named(look, path)?.into_iter().next().ok_or_else(nothing)?;
    if let Some(lines) = code::range(rest) {
        return Ok((Spot { path, part: None, also: vec![] }, Some(lines)));
    }
    look.within = path;
    Ok((Spot::called(look, rest)?.ok_or_else(nothing)?, None))
}

/// What somebody needs who comes for the first time.
fn front(look: &Look) -> Result<Reply> {
    let last: Vec<Change> = look.view.all("WHERE id >= ?1 ORDER BY id DESC LIMIT 5", (look.since(),))?;
    let to = |what: &str| look.how(what);
    let clone = look.visit.filter(|visit| visit.since.is_some()).zip(look.view.project.origin()).map(|(visit, origin)| format!("git clone {origin}{}.git", visit.base));
    Ok(reply! {
        "project": look.view.project.name.clone(),
        "get": clone,
        "about": about::says(look.view)?,
        "landed": look.fit(things::known_lines(look, &last, 5)?, 5, ""),
        "has": code::contents_of(look, "", look.tree)?,
        "addresses": format!("{}, {}, {} (a function) and {} (a change)", to("<path>"), to("<path>:120-140"), to("<path>:<name>"), to("C12")),
    })
}

impl<'a> Look<'a> {
    pub(super) fn by(view: &'a View<'a>, visit: &Visit<'a>, what: &str, path: Option<String>) -> Result<Look<'a>> {
        let look = Look::new(view, visit.who, &Show { what: Some(what.into()), at: Some("trunk".into()), path })?;
        Ok(Look { at: String::new(), visit: Some(*visit), ..look })
    }

    /// Whether they are in the project. Others see what landed, and nothing of what was said about
    /// it, of what is being done or of what a check has printed.
    pub(super) fn is_inside(&self) -> bool {
        self.visit.is_none_or(|v| v.since.is_none())
    }

    /// The first change that there is for them.
    pub(super) fn since(&self) -> ChangeId {
        self.visit.and_then(|v| v.since).unwrap_or(ChangeId(0))
    }

    /// The change with which a project became public is all that was there by then.
    pub(super) fn is_first(&self, id: ChangeId) -> bool {
        self.since().0 > 0 && id == self.since()
    }

    /// Every change goes through here before anybody reads it.
    pub(super) fn known(&self, c: Change) -> Result<Change> {
        outside(self.view, c, self.since())
    }

    /// How to get to something: by command, or by address.
    pub(super) fn how(&self, what: &str) -> String {
        self.visit.map_or_else(|| format!("show {what}{}", self.at), |v| v.to(what))
    }

    /// The same for what somebody changed in a file.
    pub(super) fn how_in(&self, of: &str, path: &str) -> String {
        self.visit.map_or_else(|| format!("show {of} --path {path}"), |v| v.to(&format!("{of}/{path}")))
    }
}
