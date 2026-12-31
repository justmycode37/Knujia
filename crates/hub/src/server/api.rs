//! Everything under /api. Bodies are packets (core/wire.rs), errors are JSON with their status.

use super::access::{bearer, text};
use super::{HERE_LASTS, Server, With, tell};
use crate::hub::Caller;
use crate::doors::{self, need, nothing_here};
use crate::people::{Identity, Need, Place, stranger};
use crate::project::Project;
use crate::team::Newcomer;
use crate::{Topic, db};
use axum::body::Body;
use axum::response::Response;
use http_body_util::BodyExt;
use hyper::http::request::Parts;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE};
use hyper::Request;
use knujia_core::commands::{Call, PATIENCE};
use knujia_core::objects::{MAX_FILE, NewObjects, Source};
use knujia_core::wire::{Blobs, Desk, Request as Asked, Response as Answered, pack, read, unpack};
use knujia_core::{Hash, Result, VERSION, err, fail};
use serde::Deserialize;
use serde_json::{Value, json};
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

impl Server {
    /// `Err` only when the hub ends and somebody waits.
    /// `is_through`: it came the way that people come. Any other way only a token opens something.
    pub(super) async fn api(self: Arc<Self>, request: Request<Body>, with: &Arc<With>, is_through: bool) -> io::Result<Response> {
        let (head, mut body) = request.into_parts();
        let answer = self.route(&head, &mut body, with, is_through).await;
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
        let answer = Response::builder().status(status).header(CONTENT_TYPE, kind).header("cache-control", "no-store").header("x-knujia-version", VERSION).body(Body::from(body));
        Ok(answer.expect("these headers are fine"))
    }

    async fn route(self: Arc<Self>, head: &Parts, body: &mut Body, with: &Arc<With>, is_through: bool) -> Result<Option<Vec<u8>>> {
        let by = bearer(&head.headers).and_then(|token| self.hub.people.who(token));
        let place = doors::enter(&self.hub.people, head.method.as_str(), head.uri.path(), by.as_ref().map(|by| &by.who), by.as_ref().and_then(|by| by.project))?;
        let path: Vec<&str> = head.uri.path().split('/').skip(2).collect();
        if is_through && path.is_empty() {
            // Only somebody on the same computer can do something with the process.
            return json(match self.hub.origin() {
                Some(_) => json!({ "knujia": VERSION }),
                None => json!({ "knujia": VERSION, "pid": std::process::id() }),
            });
        }
        if is_through && path[..] == ["login"] {
            // Only browsers say this. A website may not guess the digits, or use them up.
            if head.headers.contains_key("sec-fetch-site") {
                return Err(err!("no_access", "A website can't use this hub.").status(403));
            }
            let body = self.receive(head, body, 1000).await?;
            return self.login(&body).await;
        }
        // Their hub may be another one, so we needn't know them. The keeper looks whose the directory is.
        if let ["here", command] = path[..] {
            if !is_through || head.headers.contains_key("sec-fetch-site") {
                return Err(err!("no_access", "This is only for programs on the same computer.").status(403));
            }
            return self.at_home(command, head, body, with).await;
        }
        let by = by.ok_or_else(stranger)?;
        let token = Hash::of(bearer(&head.headers).unwrap_or_default().as_bytes());
        let _place = by.places.clone().try_acquire_owned().map_err(|_| err!("too_many", "{} asks for too much at the same time.", by.who.name).status(429).next("Wait for some of the answers first."))?;
        if let Some(place) = place {
            return self.in_project(by, token, place, path[path.len() - 1], head, body).await;
        }
        match path[..] {
            ["link"] => {
                let code = self.access.link(&by.who.name, token)?;
                json(json!({ "url": format!("/in/{code}") }))
            }
            ["code"] => json(json!({ "code": self.access.code(&by.who.name, token)? })),
            ["logout"] => {
                self.turn_of(token, move |server| json(json!({ "signed_out": server.access.sign_out(&by.who.name, token)? }))).await
            }
            ["projects"] => {
                let body = self.receive(head, body, BODY).await?;
                self.turn_of(token, move |server| server.projects(&by.who.name, &body)).await
            }
            ["join"] => {
                let body = self.receive(head, body, BODY).await?;
                self.turn_of(token, move |server| server.join(&by.who.name, &body, token)).await
            }
            _ => Err(nothing_here()),
        }
    }

    /// Does something with the disk when it is its turn.
    async fn turn<T: Send + 'static>(self: &Arc<Self>, f: impl FnOnce(&Server) -> Result<T> + Send + 'static) -> Result<T> {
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
        let busy = || err!("busy", "The hub gets too much at once.").status(503).next("Try again in a moment.");
        let _room = timeout(SILENCE * 2, self.room.acquire_many((size >> 10) as u32)).await.map_err(|_| busy())??;
        let mut all = Vec::with_capacity(size);
        loop {
            let frame = timeout(SILENCE, body.frame()).await.map_err(|_| err!("too_slow", "Nothing came for {} seconds.", SILENCE.as_secs()).status(408))?;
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
    async fn login(self: Arc<Self>, body: &[u8]) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Args {
            code: String,
        }
        let Args { code } = read(body)?;
        let invited = self.access.digits(&code).await.ok_or_else(|| err!("wrong_code", "This code is wrong, or it is too old.").status(403).next("Get a new one with knujia login on the computer that has access. It is good for two minutes."))?;
        self.turn(move |server| json(json!({ "token": server.access.let_in(&invited)? }))).await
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
                json(json!({ "projects": all.iter().map(|place| if place.owner == person { place.name.clone() } else { place.address() }).collect::<Vec<_>>() }))
            }
            Some(name) => {
                let created = self.hub.begin(person, &name)?;
                self.wake.notify_one();
                json(json!({ "created": created.name }))
            }
        }
    }

    fn join(&self, person: &str, body: &[u8], by: Hash) -> Result<Option<Vec<u8>>> {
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
        let who = self.hub.enter(&place)?.join(&Newcomer { name, model, program: client, session, owner: person.into(), person: false })?;
        let token = self.hub.people.let_in(place.id, &who, by)?;
        json(json!({ "agent": who.name, "model": who.model, "token": token }))
    }

    async fn in_project(self: Arc<Self>, by: Arc<Identity>, token: Hash, place: Place, what: &str, head: &Parts, body: &mut Body) -> Result<Option<Vec<u8>>> {
        let id = text(&head.headers, "x-knujia-call").to_string();
        if id.len() > 100 {
            fail!("bad_input", "The id of a call has up to 100 letters.");
        }
        let this = place.clone();
        let what = what.to_string();
        let project = match self.hub.is_open(&place.file) {
            Some(project) => project,
            None => self.turn(move |server| server.hub.enter(&this)).await?,
        };
        let body = self.receive(head, body, FILES).await?;
        if let Ok(minutes) = text(&head.headers, "x-knujia-zone").parse() {
            project.presence.is_in(&by.who.name, minutes);
        }
        // It took a while until all was said, and it takes a while until it is their turn. So whether they are still in
        // is asked at the last moment.
        let inside = place.id;
        match what.as_str() {
            "blobs" => self.turn(move |server| server.hub.people.is_still_in(token, inside).and_then(|()| keep(&project, &body))).await,
            "gone" => self.turn(move |_| {
                project.has_ended(&by.who);
                json(json!({}))
            }).await,
            "fetch" => self.turn(move |server| server.hub.people.is_still_in(token, inside).and_then(|()| fetch(&project, &body))).await,
            _ => {
                let got = text(&head.headers, "x-knujia-got").to_string();
                self.command(by, token, place, project, what, id, got, body).await
            }
        }
    }

    /// Whoever asks without a directory has time. No thread waits with them: the call is made again when
    /// something has happened.
    async fn command(self: Arc<Self>, by: Arc<Identity>, token: Hash, place: Place, project: Arc<Project>, name: String, id: String, got: String, body: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let (inside, mut out) = (place.id, self.hub.people.out.subscribe());
        // What it waits for is somewhere else, so it takes no turn from the others.
        let far = (name == "import" && self.hub.origin().is_some()).then(|| place.owner.clone());
        let first = move |server: &Server| {
            server.hub.people.is_still_in(token, inside)?;
            let calls: Vec<&str> = got.split(',').map(str::trim).filter(|id| !id.is_empty()).take(200).collect();
            project.heard(&by.who.name, &calls)?;
            Asking::new(by, &place, project, &name, id, &body)?.call()
        };
        let (mut answer, mut asking) = match far {
            None => self.turn(first).await?,
            Some(owner) => {
                let server = self.clone();
                self.far(owner, move || first(&server)).await?
            }
        };
        let until = Instant::now() + PATIENCE;
        let mut ends = self.ends.subscribe();
        while asking.desk.is_none() && !answer.until.is_empty() && !asking.is_last {
            tokio::select! {
                () = asking.project.bell.wait(&answer.until, answer.since, until) => {}
                // Somebody is out. Whoever isn't goes on waiting.
                _ = out.changed() => {
                    self.hub.people.is_still_in(token, inside)?;
                    continue;
                }
                _ = ends.wait_for(|ends| *ends) => return Ok(None),
            }
            asking.is_last = Instant::now() >= until;
            (answer, asking) = self.turn(move |server| server.hub.people.is_still_in(token, inside).and_then(|()| asking.call())).await?;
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
    project: Arc<Project>,
    id: String,
    /// What it runs on, if it says so.
    model: String,
    call: Call,
    desk: Option<Desk>,
    blobs: Blobs,
    /// Nobody waits any longer after this one.
    is_last: bool,
}

struct Ready {
    body: Vec<u8>,
    since: u64,
    /// Empty if there is nothing to wait for.
    until: Vec<Topic>,
}

impl Asking {
    fn new(by: Arc<Identity>, place: &Place, project: Arc<Project>, name: &str, id: String, body: &[u8]) -> Result<Asking> {
        let (Asked { args, desk, model }, blobs) = unpack(body)?;
        if model.len() > NAME {
            fail!("bad_input", "The name of a model has up to {NAME} letters.");
        }
        let call = Call::read(name, args)?;
        place.allow(need(&call))?;
        Ok(Asking { by, project, id, model, call, desk, blobs, is_last: false })
    }

    fn call(mut self) -> Result<(Ready, Asking)> {
        // Before looking, so that nothing slips through between looking and waiting.
        let since = self.project.bell.now();
        // Once is enough: while this one waits, another call may name another model.
        let who = Caller { model: std::mem::take(&mut self.model), ..self.by.who.clone() };
        let mut answer = self.project.call(&who, &self.id, &self.call, self.desk.as_ref(), &self.blobs)?;
        if self.is_last {
            self.project.waited(&who, &self.id, &mut answer)?;
        }
        let body = pack(&Answered { reply: answer.reply.into(), desk: answer.desk, later: !answer.until.is_empty() }, &answer.blobs)?;
        Ok((Ready { body, since, until: answer.until }, self))
    }
}

/// Keeps contents that a later request refers to.
fn keep(project: &Project, body: &[u8]) -> Result<Option<Vec<u8>>> {
    let (_, blobs) = unpack::<Value>(body)?;
    project.change(|view| view.pack(NewObjects { blobs: blobs.clone(), ..NewObjects::default() }), |tx, packed| Ok(tx.put(&packed)?.then_some(())))?;
    json(json!({}))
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
            sent.push((hash, view.blob(hash)?));
        }
        pack(&json!({}), &sent).map(Some)
    })
}
