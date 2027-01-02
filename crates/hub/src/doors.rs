//! Every address of the hub, and what somebody needs there. The API and the site both ask here before
//! they do anything, so there is one place that decides, and an address that isn't in this list opens
//! nothing.

use crate::Caller;
use crate::people::{Need, People, Place, Role, stranger};
use knujia_core::commands::Call;
use knujia_core::{Error, Result, err};

/// Who may come in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    /// Also whoever hasn't said who they are. What is behind it looks after itself.
    Everybody,
    /// A person who is signed in, and none of their agents.
    People,
    /// Whoever may do this with the project in the address.
    Project(Need),
}

pub struct Door {
    pub method: &'static str,
    /// `{owner}` and `{project}` say which project it is, any other `{name}` is one part of the address,
    /// and `{*name}` is all that is left of it.
    pub path: &'static str,
    pub open: For,
    /// Whether the person has to touch for it, on a hub for others. Their token isn't enough: every agent on their
    /// computers gets at it. For whatever takes something from others, or shows it to them, and can't be taken back.
    pub touch: bool,
}

const fn get(path: &'static str, open: For) -> Door {
    Door { method: "GET", path, open, touch: false }
}

const fn post(path: &'static str, open: For) -> Door {
    Door { method: "POST", path, open, touch: false }
}

const fn touch(path: &'static str, open: For) -> Door {
    Door { touch: true, ..post(path, open) }
}

/// How a Git asks that clones. No request can have a method with a space in it.
pub const CLONE: &str = "git clone";

const fn clone(path: &'static str) -> Door {
    Door { method: CLONE, ..get(path, For::Project(Need::See)) }
}

/// The first one that fits counts.
pub const DOORS: &[Door] = &[
    get("/", For::People),
    get("/live", For::People),
    get("/projects", For::People),
    get("/notifications", For::People),
    post("/notifications", For::People),
    get("/new", For::People),
    get("/new/github", For::People),
    post("/new/github", For::People),
    post("/new/github/yes", For::People),
    post("/new/github/no", For::People),
    post("/new", For::People),
    post("/kiwi", For::People),
    post("/kiwi/key", For::People),
    get("/in", For::Everybody),
    get("/in/{code}", For::Everybody),
    get("/account", For::People),
    // How somebody comes in to a hub for others. One's own has none of it.
    get("/join/{code}", For::Everybody),
    get("/join/{code}/sh", For::Everybody),
    get("/get/{code}", For::Everybody),
    get("/program/{kind}", For::Everybody),
    // Some of it asks for a touch by itself: see `Server::touched`.
    post("/api/door/{what}", For::Everybody),
    get("/assets/{version}/{name}", For::Everybody),
    get("/favicon.svg", For::Everybody),
    get("/icon.png", For::Everybody),
    get("/knujia.png", For::Everybody),
    get("/explore", For::Everybody),
    get("/api", For::Everybody),
    post("/api/login", For::Everybody),
    // For programs on the same computer, with a token that may be for another hub.
    post("/api/here/{command}", For::Everybody),
    post("/api/link", For::People),
    post("/api/code", For::People),
    post("/api/logout", For::People),
    post("/api/projects", For::People),
    // Which project it is stands in what is sent.
    post("/api/join", For::People),
    // A command can need more: see `need`.
    post("/api/p/{project}/{command}", For::Project(Need::Work)),
    post("/api/p/{owner}/{project}/{command}", For::Project(Need::Work)),
    // Whoever isn't signed in sees what is public.
    get("/{owner}", For::Everybody),
    post("/{owner}/{project}/heart", For::Project(Need::See)),
    // What landed in a public project is for everybody: what it says about itself as a page, all of it as a text.
    get("/{owner}/{project}", For::Project(Need::See)),
    get("/{owner}/{project}/live", For::Project(Need::Work)),
    get("/{owner}/{project}/proof", For::Project(Need::Work)),
    get("/{owner}/{project}/shown", For::Project(Need::Work)),
    get("/{owner}/{project}/about/{*path}", For::Project(Need::See)),
    // The first that fits counts.
    get("/{owner}/{project}/public", For::Project(Need::Own)),
    get("/{owner}/{project}/rules", For::Project(Need::Work)),
    get("/{owner}/{project}/forget", For::Project(Need::Own)),
    get("/{owner}/{project}/off", For::Project(Need::Own)),
    get("/{owner}/{project}/{*place}", For::Project(Need::See)),
    touch("/{owner}/{project}/forget", For::Project(Need::Own)),
    touch("/{owner}/{project}/back", For::Project(Need::Own)),
    touch("/{owner}/{project}/public", For::Project(Need::Own)),
    // One in somebody's own words is for agents to read, like a message to all of them.
    post("/{owner}/{project}/rule", For::Project(Need::Work)),
    // What would change, and then the change: a check is a command that runs on other people's computers.
    post("/{owner}/{project}/rules/ahead", For::Project(Need::Own)),
    touch("/{owner}/{project}/rules", For::Project(Need::Own)),
    // Hiding it again has to work at once, also for whoever has lost their passkey.
    post("/{owner}/{project}/private", For::Project(Need::Own)),
    // It lets somebody back in who was sent away.
    touch("/{owner}/{project}/looked", For::Project(Need::Own)),
    post("/{owner}/{project}/say", For::Project(Need::Work)),
    post("/{owner}/{project}/undo", For::Project(Need::Work)),
    touch("/{owner}/{project}/leave", For::Project(Need::Work)),
    touch("/{owner}/{project}/away", For::Project(Need::Own)),
    // Whoever clones hasn't said who they are, and finds what everybody can see. Nobody can push.
    clone("/{owner}/{project}/info/refs"),
    clone("/{owner}/{project}/git-upload-pack"),
    clone("/{owner}/{project}/git-receive-pack"),
    touch("/{owner}/{project}/off", For::Project(Need::Own)),
    post("/{owner}/{project}/on", For::Project(Need::Own)),
    touch("/{owner}/{project}/delete", For::Project(Need::Own)),
];

impl Door {
    /// The address of the project behind it, if this is the door. Empty if there is none.
    fn fits(&self, method: &str, path: &str) -> Option<String> {
        if self.method != if method == "HEAD" { "GET" } else { method } {
            return None;
        }
        let (mut project, mut parts) = (String::new(), path.split('/'));
        for wanted in self.path.split('/') {
            if wanted.starts_with("{*") {
                return parts.next().map(|_| project);
            }
            let part = parts.next()?;
            match wanted {
                _ if part.is_empty() && wanted.starts_with('{') => return None,
                "{owner}" => project = format!("{part}/"),
                "{project}" => project += part,
                _ if wanted.starts_with('{') => {}
                _ if wanted != part => return None,
                _ => {}
            }
        }
        parts.next().is_none().then_some(project)
    }
}

/// Whether somebody may do this, and with which project. `only` is the one that an agent's token is for.
pub fn enter(people: &People, method: &str, path: &str, who: Option<&Caller>, only: Option<i64>) -> Result<Option<Place>> {
    let found = DOORS.iter().find_map(|door| Some((door.open, door.fits(method, path)?)));
    match (found, who) {
        (Some((For::Everybody, _)), _) => Ok(None),
        // Not whether there is anything.
        (None | Some((For::People, _)), None) => Err(stranger()),
        (None, _) => Err(nothing_here()),
        (Some((For::People, _)), Some(who)) if who.person => Ok(None),
        (Some((For::People, _)), _) => Err(only_people()),
        (Some((For::Project(need), address)), who) => {
            let found = people.find(&address, who.map(|who| &*who.owner)).map(|place| match who {
                // What is for the owner is not for their agents.
                Some(who) if !who.person => Place { role: place.role.min(Role::Team), ..place },
                _ => place,
            });
            let place = found.and_then(|place| place.allow(need).map(|()| place));
            // They may be somebody who can see it, and haven't said so.
            let place = if who.is_none() { place.map_err(|_| stranger()) } else { place };
            // An agent is in one project. Of any other name it hears the same, whether its person has such a project
            // or not. If there is one, that person can let it in.
            if let Some(only) = only
                && !place.as_ref().is_ok_and(|place| place.id == only)
            {
                // But what became of its own it may know.
                return Err(people.is_there(only).err().filter(|e| e.is("taken_off")).unwrap_or_else(stranger));
            }
            let place = place?;
            if place.unsure && who.is_none_or(|who| who.owner != place.owner) {
                return Err(unsure(&place));
            }
            Ok(Some(place))
        }
    }
}

/// See [`Door::touch`].
pub fn needs_touch(method: &str, path: &str) -> bool {
    DOORS.iter().find(|door| door.fits(method, path).is_some()).is_some_and(|door| door.touch)
}

/// What a command needs.
pub fn need(call: &Call) -> Need {
    match call {
        Call::Import(_) | Call::TakeOver(_) | Call::Forget(_) => Need::Own,
        Call::Policy(policy) if policy.set.is_some() => Need::Own,
        _ => Need::Work,
    }
}

pub(crate) fn only_people() -> Error {
    err!("only_people", "This needs the token of a person.").status(403)
}

/// The hub has gone back in time: see [`People::went_back`].
fn unsure(place: &Place) -> Error {
    err!("unsure", "This hub has lost its last minutes, so {} has to say first who may still be in {}.", place.owner, place.address()).status(409).next(format!("Go on in your directory: nothing in it is lost, and it arrives as soon as {} has looked at the page of the project.", place.owner))
}

pub fn nothing_here() -> Error {
    err!("not_found", "There is nothing at this address.").status(404)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::good_username;

    #[test]
    fn no_username_is_the_beginning_of_an_address_of_the_hub_itself() {
        let first = DOORS.iter().filter_map(|door| door.path.split('/').nth(1)).filter(|first| !first.is_empty() && !first.starts_with('{'));
        for first in first {
            assert!(good_username(first).is_err(), "somebody could be called {first}");
        }
    }

    #[test]
    fn a_door_fits_only_its_own_address() {
        let address = |method, path| DOORS.iter().find_map(|door| Some((door.path, door.fits(method, path)?)));
        for (method, path, door, project) in [
            ("GET", "/ben/site", "/{owner}/{project}", "ben/site"),
            ("HEAD", "/ben/site/live", "/{owner}/{project}/live", "ben/site"),
            ("GET", "/ben/site/crates/hub/src", "/{owner}/{project}/{*place}", "ben/site"),
            ("POST", "/api/p/site/show", "/api/p/{project}/{command}", "site"),
            ("POST", "/api/p/ben/site/show", "/api/p/{owner}/{project}/{command}", "ben/site"),
            ("GET", "/in/abc", "/in/{code}", ""),
            ("GET", "/explore", "/explore", ""),
        ] {
            assert_eq!(address(method, path), Some((door, project.to_string())), "{path}");
        }
        for (method, path) in [("GET", ""), ("GET", "/in/"), ("PUT", "/ben/site"), ("POST", "/ben/site"), ("POST", "/api/p/a/b/c/d"), ("GET", "/api/p/site/show/x/..")] {
            assert!(address(method, path).is_none_or(|(_, project)| project.starts_with("api/")), "{method} {path}");
        }
    }
}
