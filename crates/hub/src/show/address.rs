//! Everything has an address. What follows a project's name there is what one would say to `show`:
//! `C12`, `src/queue.rs:120-140`, `src/queue.rs:next`. An agent gets a text, a person a page, and
//! both mean the same thing by it.

use super::*;
use crate::project::Project;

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
    fn to(&self, what: &str) -> String {
        let mut out = format!("{}/", self.base);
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
        self.index.catch_up(self, Duration::from_millis(200))?;
        self.read(|view| {
            let what = what.trim_matches('/');
            // `C12/src/queue.rs` is what C12 changed there.
            let (what, path) = match what.split_once('/') {
                Some((id, path)) if matches!(parse_ref(id), Some(Ref::Change(_))) => (id, Some(path.to_string())),
                _ => (what, None),
            };
            let mut look = Look::new(view, visit.who, &Show { what: Some(what.into()), at: Some("trunk".into()), path })?;
            (look.at, look.visit) = (String::new(), Some(*visit));
            Ok(render(&found(&mut look, what)?.into()))
        })
    }
}

/// Unlike for `show`, nothing is searched for: an address either is one or it isn't.
fn found(look: &mut Look, what: &str) -> Result<Reply> {
    match what {
        "" => return front(look),
        // The pages by name win over files.
        "team" if look.is_inside() => return things::glance(look),
        _ => {}
    }
    if let Some(name) = what.strip_prefix('@').filter(|_| look.is_inside()) {
        let agent = things::agent_named(look.view, name)?.ok_or_else(|| unknown(what))?;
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
    if look.node(what)?.is_some() {
        return code::place(look, what, vec![]);
    }
    if let Some((path, rest)) = what.split_once(':').filter(|(_, rest)| !rest.starts_with(':')) {
        look.within = code::named(look, path)?.into_iter().next().ok_or_else(|| unknown(what))?;
        if let Some(lines) = code::lines(look, &look.within, rest)? {
            return Ok(lines);
        }
        return code::called(look, rest)?.ok_or_else(|| unknown(what));
    }
    code::called(look, what)?.ok_or_else(|| unknown(what))
}

/// What somebody needs who comes for the first time.
fn front(look: &Look) -> Result<Reply> {
    let root = look.view.tree(look.tree)?;
    let readme = root.entries().iter().find(|e| matches!(&*e.name.to_ascii_lowercase(), "readme.md" | "readme" | "readme.txt"));
    let about = readme.map(|e| look.file(&e.name)).transpose()?.flatten().map(|f| begins(&f.str())).unwrap_or_default();
    let last: Vec<Change> = look.view.all("WHERE id >= ?1 ORDER BY id DESC LIMIT 5", (look.since(),))?;
    let to = |what: &str| look.how(what);
    Ok(reply! {
        "project": look.view.project.name.clone(),
        "about": about,
        "landed": look.fit(last.into_iter().map(|c| change_line(&look.known(c))), 5, ""),
        "has": code::directory(look, "", look.tree)?,
        "addresses": format!("{}, {}, {} (a function) and {} (a change)", to("<path>"), to("<path>:120-140"), to("<path>:<name>"), to("C12")),
    })
}

/// The first thing that a README says in a sentence, and not with a title, a picture or a badge.
fn begins(text: &str) -> String {
    let start = &text[..text.floor_char_boundary(20_000)];
    let parts = start.split("\n\n").map(str::trim);
    one_line(parts.into_iter().find(|p| p.starts_with(|c: char| c.is_alphanumeric() || "*_".contains(c))).unwrap_or_default(), 500)
}

impl Look<'_> {
    /// Whether they are in the project. Others see what landed, and nothing of what was said about
    /// it, of what is being done or of what a check has printed.
    pub(super) fn is_inside(&self) -> bool {
        self.visit.is_none_or(|v| v.since.is_none())
    }

    /// The first change that there is for them.
    pub(super) fn since(&self) -> ChangeId {
        self.visit.and_then(|v| v.since).unwrap_or(ChangeId(0))
    }

    /// The change with which a project became public is all that was there by then. What it says
    /// itself, and whatever was before it, is the past, and stays with the team.
    pub(super) fn is_first(&self, id: ChangeId) -> bool {
        self.since().0 > 0 && id == self.since()
    }

    pub(super) fn known(&self, c: Change) -> Change {
        if !self.is_first(c.id) {
            return c;
        }
        Change { summary: "The project as it was when it became public".into(), why: String::new(), ruled_out: String::new(), agent: String::new(), task: None, submission: None, detail: Default::default(), ..c }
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
