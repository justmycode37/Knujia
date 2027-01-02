//! Everything under /api. Bodies are packets (core/wire.rs), errors are JSON with their status.

use super::access::{LINK, bearer, text};
use super::door::{is_random, labelled, own_way};
use super::{HERE_LASTS, Server, With, tell};
use crate::back::Brought;
use crate::doors::{self, need, nothing_here};
use crate::hub::{Caller, Hub};
use crate::open::Memory;
use crate::people::{Identity, Need, Place, random, stranger};
use crate::project::Project;
use crate::team::Newcomer;
use crate::whose::{MOST, whose};
use crate::{Topic, back, db, desk, forget};
use axum::body::Body;
use axum::response::Response;
use http_body_util::BodyExt;
use hyper::http::request::Parts;
use hyper::Request;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE, SET_COOKIE};
use knujia_core::commands::{Call, Forget, PATIENCE, Policy};
use knujia_core::objects::{Edits, MAX_FILE, NewObjects, Source, diff_trees};
use knujia_core::time::Millis;
use knujia_core::wire::{Blobs, Desk, KNOWN, On, Request as Asked, Response as Answered, pack, read, unpack};
use knujia_core::{Error, Hash, Result, VERSION, err, fail};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout};

/// Memory for all bodies that are on their way in. One that doesn't fit now waits.
pub const ROOM_KB: usize = 1 << 20;
/// What a request can have at most, if it brings no files. With them there is room for the largest one.
pub(super) const BODY: usize = 16 << 20;
const FILES: usize = MAX_FILE as usize + (1 << 20);
/// From here on a body may only come in if the disk has room. What is small may tidy up.
const LARGE: usize = 64 << 10;
/// How long nothing at all may come in the middle of a body.
const SILENCE: Duration = Duration::from_secs(30);
/// Contents in one answer. The client asks again for the rest.
const FETCHED: usize = 8 << 20;
/// Of the name of a model, a program or a conversation.
const NAME: usize = 200;
/// The header of a program that only looks whether there is something, by itself.
pub(super) const QUIET: &str = "knujia-quiet";
/// Which project a folder is from: see [`Hub::is_meant`].
const MEANT: &str = "x-knujia-project";
/// It was made while the hub was away.
const LATE: &str = "x-knujia-late";

impl Server {
    /// `Err` only when the hub ends and somebody waits.
    /// `is_through`: it came the way that people come. Any other way only a token opens something.
    pub(super) async fn api(self: Arc<Self>, request: Request<Body>, with: &Arc<With>, is_through: bool) -> io::Result<Response> {
        let (head, mut body) = request.into_parts();
        let mut cookies = vec![];
        let answer = self.route(&head, &mut body, with, is_through, &mut cookies).await;
        let (status, body) = match answer {
            Ok(Some(body)) => (200, body),
            // The caller hangs up without an answer. The client asks again then, and finds the next hub.
            Ok(None) => return Err(io::Error::other("the hub ends")),
            Err(error) => {
                let error = tell(error);
                (error.status, error.to_json().to_string().into_bytes())
            }
        };
        let kind = if body.first() == Some(&b'{') || body.first() == Some(&b'[') { "application/json" } else { "application/octet-stream" };
        let mut answer = Response::builder().status(status).header(CONTENT_TYPE, kind).header("cache-control", "no-store").header("x-knujia-version", VERSION);
        for cookie in cookies {
            answer = answer.header(SET_COOKIE, cookie);
        }
        let answer = answer.body(Body::from(body));
        Ok(answer.expect("these headers are fine"))
    }

    async fn route(self: Arc<Self>, head: &Parts, body: &mut Body, with: &Arc<With>, is_through: bool, cookies: &mut Vec<String>) -> Result<Option<Vec<u8>>> {
        let by = self.caller(&head.headers).ok();
        let place = doors::enter(&self.hub.people, head.method.as_str(), head.uri.path(), by.as_ref().map(|by| &by.who), by.as_ref().and_then(|by| by.project))?;
        if by.as_ref().is_some_and(|by| self.is_for(&by.who)) && !head.headers.contains_key(QUIET) {
            self.seen.lock().is_known = true;
        }
        let path: Vec<&str> = head.uri.path().split('/').skip(2).collect();
        if is_through && path.is_empty() {
            // Only somebody on the same computer can do something with the process.
            return json(match self.hub.origin() {
                // For what stands in front of it: whether strangers may wake it up today, and whether this one is a stranger by now.
                Some(_) => json!({
                    "knujia": VERSION,
                    // What is left has to be enough for a page.
                    "strangers": self.visits().is_none_or(|left| !left.awake.is_zero() && !left.work.is_zero() && left.bytes > 100 << 10),
                    "known": self.hub.people.knows(text(&head.headers, "knujia-wakes")),
                }),
                None => json!({ "knujia": VERSION, "pid": std::process::id() }),
            });
        }
        if is_through && path[..] == ["login"] {
            // Only browsers say this. A website may not guess the digits, or use them up.
            if head.headers.contains_key("sec-fetch-site") {
                return Err(err!("no_access", "A website can't use this hub.").status(403));
            }
            let body = self.receive(head, body, 1000).await?;
            let here = self.caller(&head.headers).ok().and_then(|id| Some((self.token(&head.headers)?, id.who.name.clone())));
            return self.login(here, &body).await;
        }
        if let (["door", what], true) = (&path[..], is_through) {
            let (what, headers) = (what.to_string(), head.headers.clone());
            let body = self.receive(head, body, 16 << 10).await?;
            let (said, token) = self.turn(move |server| server.door(&what, &headers, &body)).await?;
            *cookies = token.map(|token| self.cookies(&token)).unwrap_or_default();
            return json(said);
        }
        // Their hub may be another one, so we needn't know them. The keeper looks whose the directory is.
        if let ["here", command] = path[..] {
            if !is_through || head.headers.contains_key("sec-fetch-site") {
                return Err(err!("no_access", "This is only for programs on the same computer.").status(403));
            }
            return self.at_home(command, head, body, with).await;
        }
        let by = by.ok_or_else(stranger)?;
        let token = self.token(&head.headers).ok_or_else(stranger)?;
        let _place = by.places.clone().try_acquire_owned().map_err(|_| err!("too_many", "{} asks for too much at the same time.", by.who.name).status(429).next("Wait for some of the answers first."))?;
        if let Some(place) = place {
            return self.in_project(by, token, place, path[path.len() - 1], head, body).await;
        }
        if path[0] != "p" {
            self.did(&by.who);
        }
        match path[..] {
            ["link"] => {
                let code = self.access.link(&by.who.name, Some(token), None, LINK)?;
                json(json!({ "url": format!("/in/{code}") }))
            }
            // Six digits are too few where everybody can try.
            ["code"] if self.hub.origin().is_none() => json(json!({ "code": self.access.code(&by.who.name, token)? })),
            ["logout"] => {
                self.turn_of(token, move |server| json(json!(server.access.sign_out(&by.who.name, token)?))).await
            }
            ["projects"] => {
                let body = self.receive(head, body, BODY).await?;
                self.turn_of(token, move |server| server.projects(&by.who.name, &body)).await
            }
            ["join"] => {
                let (body, meant) = (self.receive(head, body, BODY).await?, text(&head.headers, MEANT).to_string());
                self.turn_of(token, move |server| server.join(&by.who.name, &body, token, &meant)).await
            }
            _ => Err(nothing_here()),
        }
    }

    /// Does something with the disk when it is its turn.
    pub(super) async fn turn<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Server) -> Result<T> + Send + 'static) -> Result<T> {
        let server = self.clone();
        self.work(&self.turns, move || f(&server)).await
    }

    /// The same for somebody who may have been signed out since they came in: while the rest of what they say was on
    /// its way, which they decide, or while they waited for their turn.
    async fn turn_of<T: Send + 'static>(self: &Arc<Self>, token: Hash, f: impl FnOnce(&Server) -> Result<T> + Send + 'static) -> Result<T> {
        self.turn(move |server| server.hub.people.by_hash(token).ok_or_else(stranger).and_then(|_| f(server))).await
    }

    /// Reads a body, but not more of all of them together than there is memory for.
    pub(super) async fn receive(&self, head: &Parts, body: &mut Body, limit: usize) -> Result<Vec<u8>> {
        let size = text(&head.headers, CONTENT_LENGTH).parse::<usize>().map_err(|_| err!("bad_input", "The request has to say how long it is.").status(411))?;
        if size > limit {
            return Err(err!("too_large", "The request has {} MB, and at most {} are possible.", size >> 20, limit >> 20).status(413));
        }
        if size > LARGE && db::free(&self.dir)? < db::SPARE / 4 {
            return Err(db::disk_full());
        }
        let begun = self.clock.now();
        let busy = || err!("busy", "The hub gets too much at once.").status(503).next("Try again in a moment.");
        let _room = timeout(SILENCE * 2, self.room.acquire_many((size >> 10) as u32)).await.map_err(|_| busy())??;
        let mut all = Vec::with_capacity(size);
        // What takes long to arrive is a deed all the time, or the hub would fall asleep over it.
        let by = self.caller(&head.headers).ok().filter(|_| !head.headers.contains_key(QUIET));
        loop {
            let frame = timeout(SILENCE, body.frame()).await.map_err(|_| err!("too_slow", "Nothing came for {} seconds.", SILENCE.as_secs()).status(408))?;
            if let Some(by) = by.as_ref().filter(|_| self.clock.now() - begun > Duration::from_secs(1)) {
                self.did(&by.who);
            }
            match frame {
                None => return Ok(all),
                Some(frame) => all.extend_from_slice(&frame.map_err(|_| err!("bad_input", "The message arrived damaged."))?.into_data().unwrap_or_default()),
            }
        }
    }

    async fn at_home(&self, command: &str, head: &Parts, body: &mut Body, with: &Arc<With>) -> Result<Option<Vec<u8>>> {
        let (command, headers) = (command.to_string(), head.headers.clone());
        if bearer(&headers).is_none_or(str::is_empty) {
            return Err(err!("no_access", "This needs a token.").status(401));
        }
        let body = self.receive(head, body, BODY).await?;
        let with = with.clone();
        let work = move || {
            let here = with.here.as_ref().ok_or_else(|| err!("no_keeper", "Nobody looks after directories here.").status(404))?;
            here(&command, bearer(&headers).unwrap_or_default(), text(&headers, "x-knujia-call"), &body).map(Some)
        };
        let mut ends = self.ends.subscribe();
        tokio::select! {
            answer = self.work(&self.here, work) => answer,
            // It may wait for a hub elsewhere, which doesn't end.
            _ = async { _ = ends.wait_for(|ends| *ends).await; tokio::time::sleep(HERE_LASTS).await } => Ok(None),
        }
    }

    /// Lets a person in on another computer, with the six digits that this one shows.
    /// `here` is whose this computer is so far, and with what.
    async fn login(self: Arc<Self>, here: Option<(Hash, String)>, body: &[u8]) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Args {
            code: String,
            #[serde(default)]
            label: String,
            mine: Option<String>,
        }
        let Args { code, label, mine } = read(body)?;
        if let (Some((_, known)), Some(new)) = (&here, self.access.whose(&code))
            && *known != new
        {
            return Err(super::door::somebody_else(known, &new));
        }
        let (random, label) = (mine.filter(|mine| is_random(mine)).map_or_else(random, Ok)?, labelled(&label));
        let (typed, is_own) = (code.clone(), self.hub.origin().is_none());
        let (at, name) = (here.clone(), label.clone());
        let mut entered = self.turn(move |server| server.access.enter(&code, at.as_ref(), &name, random)).await;
        if is_own && entered.as_ref().is_err_and(|e| e.is("wrong_code"))
            && let Some(invited) = self.access.digits(&typed).await
        {
            // Whoever is in already stays in with what they have.
            let is_new = here.is_none_or(|(_, known)| known != invited.person);
            entered = self.turn(move |server| is_new.then(|| server.access.let_in(&invited, &label)).transpose().map(|token| (invited, token))).await;
        }
        let (invited, token) = entered?;
        let project = invited.project.as_ref().map(|project| own_way(project, &invited.person));
        json(json!({ "token": token, "name": invited.person, "project": project }))
    }

    fn projects(&self, person: &str, body: &[u8]) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Args {
            create: Option<String>,
        }
        match read::<Args>(body)?.create {
            None => {
                let all = self.hub.people.projects_of(person)?;
                // One's own go by their name alone.
                let projects: Vec<_> = all.iter().map(|place| if place.owner == person { place.name.clone() } else { place.address() }).collect();
                let mut said = json!({ "projects": projects });
                if let Some(asked) = self.hub.people.asked(person)? {
                    said["was_that_you"] = asked.into();
                }
                json(said)
            }
            Some(name) => {
                let created = self.hub.begin(person, &name)?;
                json(json!({ "created": created.name }))
            }
        }
    }

    fn join(&self, person: &str, body: &[u8], by: Hash, meant: &str) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Args {
            project: String,
            name: Option<String>,
            #[serde(default)]
            model: String,
            #[serde(default)]
            client: String,
            #[serde(default)]
            session: String,
        }
        let Args { project, name, model, client, session } = read(body)?;
        if [&model, &client, &session].iter().any(|text| text.len() > NAME) {
            fail!("bad_input", "The model, the client and the session have up to {NAME} letters.");
        }
        let place = self.hub.people.find(&project, Some(person))?;
        place.allow(Need::Work)?;
        self.hub.is_meant(&place, meant)?;
        self.hub.has_room(&place, body.len())?;
        let who = self.hub.enter(&place)?.join(&Newcomer { name, model, program: client, session, owner: person.into(), person: false })?;
        let token = self.hub.people.let_in(place.id, &who, by)?;
        json(json!({ "agent": who.name, "model": who.model, "token": token }))
    }

    async fn in_project(self: Arc<Self>, by: Arc<Identity>, token: Hash, place: Place, what: &str, head: &Parts, body: &mut Body) -> Result<Option<Vec<u8>>> {
        let id = text(&head.headers, "x-knujia-call").to_string();
        if id.len() > 100 {
            fail!("bad_input", "The id of a call has up to 100 letters.");
        }
        let what = what.to_string();
        let (memory, meant) = (self.hub.memory(&place), text(&head.headers, MEANT).to_string());
        if !meant.is_empty() && memory.first.get().is_none_or(|first| first.to_string() != meant) {
            let place = place.clone();
            self.turn(move |server| server.hub.is_meant(&place, &meant)).await?;
        }
        let body = self.receive(head, body, FILES).await?;
        if let Ok(minutes) = text(&head.headers, "x-knujia-zone").parse() {
            memory.presence.is_in(&by.who.name, minutes);
        }
        memory.is_ready()?;
        let (is_quiet, late) = (head.headers.contains_key(QUIET), head.headers.contains_key(LATE));
        if !is_quiet && ["blobs", "fetch", "history", "between", "news"].contains(&what.as_str()) {
            self.did(&by.who);
        }
        // It took a while until all was said, and it takes a while until it is their turn. So whether they are still in
        // is asked at the last moment.
        let inside = place.id;
        match what.as_str() {
            // What is in them is used in a moment, so it doesn't close before that.
            "blobs" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                server.hub.has_room(&place, body.len())?;
                keep(&*server.hub.enter(&place)?, &body)
            }).await,
            // The beginning of an import.
            "history" => self.turn(move |server| {
                place.allow(Need::Own)?;
                server.hub.people.is_still_in(token, inside)?;
                server.hub.has_room(&place, body.len())?;
                receive(&*server.hub.enter(&place)?, &body)
            }).await,
            "gone" => self.turn(move |server| {
                let presence = &server.hub.memory(&place).presence;
                // If nobody has heard of it since the hub began, its project has to be read first.
                if !presence.has_ended(&by.who) {
                    server.hub.reach(&place)?.memory.presence.has_ended(&by.who);
                }
                json(json!({}))
            }).await,
            "lost" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                lost(&*server.hub.enter(&place)?, &body)
            }).await,
            "back" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                let project = server.hub.enter(&place)?;
                // Before anybody gets to see what comes back.
                if let Some(at) = back::has_lost(&project, &body)?
                    && server.hub.people.went_back(Some(&place.file), at)?
                {
                    back::ask_owner(&project, &place)?;
                }
                let brought = back::bring(&project, &body)?;
                json(json!({ "kept": brought == Brought::Kept, "needs": if let Brought::Needs(missing) = brought { Some(missing) } else { None }, "forgotten": project.read(forget::last)? }))
            }).await,
            "fetch" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                fetch(&*server.hub.enter(&place)?, &body)
            }).await,
            "between" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                between(&*server.hub.enter(&place)?, &body)
            }).await,
            "whose" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                let files = read(&body)?;
                json(serde_json::to_value(server.hub.enter(&place)?.read(|view| whose(view, &by.who, &files, MOST))?)?)
            }).await,
            // What a computer says about checks is believed, and an agent could say anything.
            "checks" | "news" if !by.who.person => Err(err!("only_people", "This needs the token of a person.").status(403)),
            "checks" => self.checks(token, &by.who.name, memory, place, &body).await,
            "news" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                server.hub.reach(&place)?.hears(&by.who.name, &read(&body)?)?;
                json(json!({}))
            }).await,
            "keyring" => self.turn(move |server| {
                server.hub.people.is_still_in(token, inside)?;
                keyring(&server.hub, &place, &body)
            }).await,
            _ => {
                let got = text(&head.headers, "x-knujia-got").to_string();
                // A person's folder asks all the time. Whoever waits asks once, however often it is looked for them.
                let is_folder = by.who.person && what == "keep";
                if !is_folder {
                    memory.is_asked();
                }
                let question = (is_folder && got.is_empty()).then(|| Hash::of(&body));
                if let Some(answer) = question.and_then(|question| memory.same(&by.who.name, question)) {
                    self.hub.people.is_still_in(token, inside)?;
                    return Ok(Some(answer));
                }
                let (name, writes) = (by.who.name.clone(), memory.bell.news());
                let answer = self.command(by, token, memory.clone(), place, what, id, got, body, is_quiet, late).await?;
                if let (Some(question), Some(answer)) = (question, &answer) {
                    memory.answers(&name, question, writes, answer);
                }
                Ok(answer)
            }
        }
    }

    /// A computer hears what to check, as soon as there is something. Meanwhile it holds no project open.
    async fn checks(self: &Arc<Self>, token: Hash, person: &str, memory: Arc<Memory>, place: Place, body: &[u8]) -> Result<Option<Vec<u8>>> {
        let (inside, person, here, bell, hub) = (place.id, person.to_string(), read(body)?, memory.bell.clone(), self.hub.clone());
        let asking = Arc::new(self.turn(move |_| memory.asks_for_work(&person, here, Box::new(move || hub.reach(&place)))).await?);
        let until = Instant::now() + PATIENCE;
        let mut ends = self.ends.subscribe();
        loop {
            let (asking, since, is_last) = (asking.clone(), bell.now(), Instant::now() >= until);
            if let Some(work) = self.turn(move |server| server.hub.people.is_still_in(token, inside).and_then(|()| asking.has_work(is_last))).await? {
                return json(serde_json::to_value(work)?);
            }
            tokio::select! {
                () = bell.wait(&[Topic::Checks], since, until) => {}
                _ = ends.wait_for(|ends| *ends) => return Ok(None),
            }
        }
    }

    /// Whoever asks without a directory has time. No thread waits with them: the call is made again when
    /// something has happened. Nobody has the project in their hands meanwhile, so it can be closed.
    async fn command(self: Arc<Self>, by: Arc<Identity>, token: Hash, memory: Arc<Memory>, place: Place, name: String, id: String, got: String, body: Vec<u8>, is_quiet: bool, late: bool) -> Result<Option<Vec<u8>>> {
        let (inside, mut out) = (place.id, self.hub.people.out.subscribe());
        let bell = memory.bell.clone();
        // It may take an hour, or wait for a mirror that talks to somewhere, so it takes no turn from the others.
        let far = ["import", "forget"].contains(&&*name).then(|| place.owner.clone());
        let size = body.len();
        let first = move |server: &Server| {
            server.hub.people.is_still_in(token, inside)?;
            let calls: Vec<&str> = got.split(',').map(str::trim).filter(|id| !id.is_empty()).take(200).collect();
            server.hub.reach(&place)?.heard(&by.who.name, &calls)?;
            let asking = Asking { late, ..Asking::new(server.hub.origin(), by, memory, place, &name, id, &body)? };
            if !asking.only_looks() {
                server.hub.has_room(&asking.place, asking.brings(size))?;
            }
            asking.call(&server.hub)
        };
        let (mut answer, mut asking) = match far {
            None => self.turn(first).await?,
            Some(owner) => {
                let server = self.clone();
                self.far(owner, move || first(&server)).await?
            }
        };
        // Whoever waits is no reason for the hub to stay awake, unless it is for what they have just handed in.
        if !is_quiet && (answer.until.is_empty() || matches!(asking.call, Call::Land(_))) {
            self.did(&asking.by.who);
        }
        let until = Instant::now() + PATIENCE;
        let mut ends = self.ends.subscribe();
        while asking.desk.is_none() && !asking.late && !answer.until.is_empty() && !asking.is_last {
            tokio::select! {
                () = bell.wait(&answer.until, answer.since, until) => {}
                // Somebody is out. Whoever isn't goes on waiting.
                _ = out.changed() => {
                    self.hub.people.is_still_in(token, inside)?;
                    continue;
                }
                // To ask the next hub would be to wake it up. So they hear that there is nothing, a little early.
                _ = ends.wait_for(|ends| *ends) => match self.lasts.get() {
                    Some(_) => (asking.is_last, asking.sleeps) = (true, true),
                    None => return Ok(None),
                },
            }
            asking.is_last |= Instant::now() >= until;
            (answer, asking) = self.turn(move |server| server.hub.people.is_still_in(token, inside).and_then(|()| asking.call(&server.hub))).await?;
        }
        Ok(Some(answer.body))
    }
}

fn json(value: Value) -> Result<Option<Vec<u8>>> {
    Ok(Some(serde_json::to_vec(&value)?))
}

/// A command, and all it needs to be made again.
struct Asking {
    by: Arc<Identity>,
    memory: Arc<Memory>,
    place: Place,
    id: String,
    /// What it runs on, if it says so.
    model: String,
    /// The newest first. This hub has to know that one.
    knows: Vec<On>,
    forgotten: Option<Millis>,
    computer: String,
    call: Call,
    desk: Option<Desk>,
    blobs: Blobs,
    /// Nobody waits any longer after this one.
    is_last: bool,
    /// And that is because the hub goes to sleep.
    sleeps: bool,
    /// Nobody waits at all: it was made while the hub was away.
    late: bool,
}

struct Ready {
    body: Vec<u8>,
    since: u64,
    /// Empty if there is nothing to wait for.
    until: Vec<Topic>,
}

impl Asking {
    fn new(origin: Option<&str>, by: Arc<Identity>, memory: Arc<Memory>, place: Place, name: &str, id: String, body: &[u8]) -> Result<Asking> {
        let (Asked { args, desk, model, knows, before, forgotten, computer }, blobs) = unpack(body)?;
        if model.len().max(computer.len()) > NAME {
            fail!("bad_input", "The name of a model has up to {NAME} letters.");
        }
        let call = Call::read(name, args)?;
        place.allow(need(&call)).map_err(|e| match &call {
            Call::Forget(a) => e.next(ask_the_owner(origin, &place, a)),
            _ => e,
        })?;
        let knows = knows.into_iter().chain(before.into_iter().take(KNOWN)).collect();
        Ok(Asking { by, memory, place, id, model, knows, forgotten, computer, call, desk, blobs, is_last: false, sleeps: false, late: false })
    }

    /// Whether nothing stays of it. What somebody has read is written down, too.
    fn only_looks(&self) -> bool {
        matches!(self.call, Call::Show(_)) && self.desk.as_ref().is_none_or(|desk| desk.edits.is_empty() && desk.read.is_empty())
    }

    /// How much of a message of this size may stay. The names of deleted files don't: with many of them, whoever is full
    /// couldn't tidy up.
    fn brings(&self, size: usize) -> usize {
        let edits = self.desk.iter().flat_map(|desk| &desk.edits);
        size.saturating_sub(edits.filter(|(_, file)| file.is_none()).map(|(path, _)| path.len() + "'':null,".len()).sum())
    }

    fn call(mut self, hub: &Hub) -> Result<(Ready, Asking)> {
        // Before looking, so that nothing slips through between looking and waiting.
        let since = self.memory.bell.now();
        let project = hub.reach(&self.place)?;
        let knows_more = |view: &crate::project::View| Ok(match self.knows.first() {
            Some(on) if !back::is_known(view, *on)? => true,
            _ => self.forgotten > Some(forget::last(view)?),
        });
        if project.read(knows_more)? {
            return Err(desk::unknown());
        }
        if let (Call::Policy(Policy { set: Some(set) }), Some(origin)) = (&self.call, hub.origin()) {
            return Err(rules_need_a_touch(&project, origin, &self.place, set)?);
        }
        if let (Call::Forget(a @ Forget { for_good: true, .. }), Some(origin)) = (&self.call, hub.origin()) {
            return Err(forgetting_needs_a_touch(origin, &self.place, a));
        }
        // Once is enough: while this one waits, another call may name another model.
        let who = Caller { model: std::mem::take(&mut self.model), computer: std::mem::take(&mut self.computer), ..self.by.who.clone() };
        let call = if self.late { Project::call_late } else { Project::call };
        let mut answer = call(&project, &who, &self.id, &self.call, self.desk.as_ref(), &self.blobs)?;
        if self.is_last {
            project.waited(&who, &self.id, &mut answer)?;
        }
        if who.person && !matches!(self.call, Call::Keep(_)) && let Some(asked) = hub.people.asked(&who.name)? {
            answer.reply.put("was_that_you", asked);
        }
        // If it waited again, that would wake the hub up again.
        if self.sleeps && answer.reply.get("nothing").is_some() {
            answer.reply.put("next", "Stop here. Nothing comes while everybody is away, and your next command wakes the hub.");
        }
        let landed = back::along(&project, &self.knows, self.forgotten, self.desk.as_ref(), &mut answer)?;
        let note = back::note(&project, self.forgotten)?.map(|note| (Hash::of(&note), note));
        answer.blobs.extend(note.clone());
        let body = pack(&Answered { note: note.map(|(hash, _)| hash), reply: answer.reply.into(), desk: answer.desk, later: !answer.until.is_empty(), landed, forgotten: project.read(forget::last)?, project: Some(hub.first(&self.place)?) }, &answer.blobs)?;
        Ok((Ready { body, since, until: answer.until }, self))
    }
}

/// Agents can read the token of their person, and a check is a command that runs on other people's computers. So the
/// person changes the rules on the site. What is to change stands behind the #, which browsers keep to themselves: the
/// address of a mirror can have a password in it, and that doesn't belong into anybody's log.
fn rules_need_a_touch(project: &Project, origin: &str, place: &Place, set: &Map<String, Value>) -> Result<Error> {
    project.rules_with(&project.policy(), set)?;
    let wanted = serde_json::to_string(set)?;
    let link = format!("{origin}/{}/rules#{}", place.address(), utf8_percent_encode(&wanted, NON_ALPHANUMERIC));
    Ok(err!("needs_touch", "On this hub, the rules of a project change only with a touch of its owner.").status(403).next(format!("Give your person this link. They see there what would change, and agree with one touch: {link}")))
}

/// The same for what nothing brings back. The link says what it is about, and the page what would be gone.
fn forgetting_needs_a_touch(origin: &str, place: &Place, a: &Forget) -> Error {
    err!("needs_touch", "On this hub, something goes for good only with a touch of the project's owner.").status(403).next(format!("Give your person this link. They see there what would be gone, and agree with one touch: {}", link(origin, place, a)))
}

/// It is mostly an agent that finds a password where it doesn't belong.
fn ask_the_owner(origin: Option<&str>, place: &Place, a: &Forget) -> String {
    match origin {
        Some(origin) => format!("Give {} this link. They see there what would be gone, and agree with one touch: {}", place.owner, link(origin, place, a)),
        None => format!("Ask {} to type this, which first says what would be gone: {}", place.owner, forget::command(a)),
    }
}

fn link(origin: &str, place: &Place, a: &Forget) -> String {
    let encoded = |path: &str| utf8_percent_encode(path, NON_ALPHANUMERIC).to_string();
    let also: String = a.also.iter().map(|path| format!("&also={}", encoded(path))).collect();
    format!("{origin}/{}/forget?path={}{also}", place.address(), encoded(&a.path))
}

/// Keeps contents that a later request refers to.
fn keep(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    let (_, blobs) = unpack::<Value>(body)?;
    project.change(|view| view.pack(NewObjects { blobs: blobs.clone(), ..NewObjects::default() }), |tx, packed| Ok(tx.put(&packed)?.then_some(())))?;
    json(json!({}))
}

/// A piece of the history that a project will begin with.
fn receive(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Args {
        head: String,
        at: u64,
    }
    let (Args { head, at }, pieces) = unpack(body)?;
    let Some(piece) = pieces.values().next().filter(|_| pieces.len() == 1) else { fail!("bad_input", "It takes one piece at a time.") };
    project.receive(&head, at, piece)?;
    json(json!({}))
}

/// In which files a snapshot differs from another one, with their contents if they fit into an answer.
fn between(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Args {
        from: Hash,
        to: Hash,
    }
    let Args { from, to } = read(body)?;
    project.read(|view| {
        let files: Edits = diff_trees(view, from, to)?.into_iter().map(|d| (d.path, d.after)).collect();
        let mut wanted: Vec<Hash> = files.values().flatten().map(|file| file.hash).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let mut total = 0;
        for hash in &wanted {
            total += view.size(*hash)? as usize;
            if total > FETCHED {
                wanted.clear();
                break;
            }
        }
        let blobs = wanted.into_iter().map(|hash| Ok((hash, forget::content(view, hash)?))).collect::<Result<Vec<_>>>()?;
        pack(&json!({ "files": files }), &blobs).map(Some)
    })
}

/// Which of these changes the hub has forgotten. It wants the receipts of those, oldest first. No computer
/// has more of them than that.
fn lost(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Args {
        changes: Vec<On>,
    }
    let Args { mut changes } = read(body)?;
    changes.sort_unstable();
    changes.drain(..changes.len().saturating_sub(10_000));
    project.read(|view| {
        let lost = changes.into_iter().filter_map(|on| back::is_known(view, on).map(|known| (!known).then_some(on)).transpose());
        json(json!({ "lost": lost.collect::<Result<Vec<_>>>()?, "forgotten": forget::last(view)? }))
    })
}

/// The lines of the keyring after the first `after`. Somebody can only add the first one, which says what the
/// key of the project is called. Nobody could seal anything with a second one that isn't real.
fn keyring(hub: &Hub, place: &Place, body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Args {
        after: i64,
        line: Option<Line>,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Line {
        key: String,
    }
    let Args { after, line } = read(body)?;
    let project = hub.enter(place)?;
    if let Some(line) = line {
        if line.key.len() != 32 || !line.key.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            fail!("bad_input", "A key is called by 32 hexadecimal digits.");
        }
        let line = serde_json::to_string(&line)?;
        hub.has_room(place, line.len())?;
        project.write(|tx| tx.run("INSERT INTO keyring (line) SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM keyring)", (line,)).map(drop))?;
    }
    let lines: Vec<(String,)> = project.read(|view| view.rows("SELECT line FROM keyring WHERE n > ?1 ORDER BY n", (after,)))?;
    let lines: Vec<Value> = lines.iter().map(|(line,)| serde_json::from_str(line)).collect::<Result<_, _>>()?;
    json(json!({ "lines": lines }))
}

/// Contents by their hashes: as many as fit into an answer, and at least one.
fn fetch(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    #[derive(Deserialize)]
    struct Args {
        blobs: Vec<Hash>,
    }
    let Args { blobs } = read(body)?;
    project.read(|view| {
        let mut total = 0;
        let mut sent = vec![];
        for hash in blobs {
            total += view.size(hash)? as usize;
            if total > FETCHED && !sent.is_empty() {
                break;
            }
            sent.push((hash, forget::content(view, hash)?));
        }
        pack(&json!({}), &sent).map(Some)
    })
}
