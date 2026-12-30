//! Everything under /api. Bodies are packets (core/wire.rs), errors are JSON with their status.

use super::access::{Identity, bearer, text};
use super::{NoAnswer, Server, With, tell};
use crate::project::Project;
use crate::team::Newcomer;
use crate::Topic;
use axum::body::Body;
use axum::response::Response;
use http_body_util::BodyExt;
use hyper::http::request::Parts;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE};
use hyper::{Method, Request};
use knujia_core::commands::{Call, Say, Start};
use knujia_core::objects::{NewObjects, Source};
use knujia_core::wire::{Blobs, Desk, Request as Asked, Response as Answered, pack, unpack};
use knujia_core::{Hash, Result, VERSION, err, fail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout};

/// Memory for all bodies that are on their way in. One that doesn't fit now waits.
pub const ROOM_KB: usize = 1 << 20;
/// Besides one file as large as the project allows, a request has at most this.
const BODY: usize = 16 << 20;
/// How long nothing at all may come in the middle of a body.
const SILENCE: Duration = Duration::from_secs(30);
/// How long somebody who is refused may go on sending, and pause meanwhile.
const LINGER: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_millis(100);
/// Contents in one answer. The client asks again for the rest.
const FETCHED: usize = 8 << 20;
/// The longest that a call waits for something to happen, in seconds.
const LONGEST: u32 = 240;

impl Server {
    /// `Err` only when the hub ends and somebody waits.
    pub(super) async fn api(self: Arc<Self>, request: Request<Body>, with: &Arc<With>) -> Result<Response, NoAnswer> {
        let (head, mut body) = request.into_parts();
        let answer = self.route(&head, &mut body, with).await;
        if answer.is_err() {
            // Closing the connection while they still send would take the answer from them.
            _ = timeout(LINGER, async { while let Ok(Some(Ok(_))) = timeout(PAUSE, body.frame()).await {} }).await;
        }
        let (status, body) = match answer {
            Ok(Some(body)) => (200, body),
            Ok(None) => return Err(NoAnswer),
            Err(error) => {
                let error = tell(error);
                (error.status, error.to_json().to_string().into_bytes())
            }
        };
        let kind = if body.first() == Some(&b'{') || body.first() == Some(&b'[') { "application/json" } else { "application/octet-stream" };
        let answer = Response::builder().status(status).header(CONTENT_TYPE, kind).header("cache-control", "no-store").body(Body::from(body));
        Ok(answer.expect("these headers are fine"))
    }

    async fn route(self: Arc<Self>, head: &Parts, body: &mut Body, with: &Arc<With>) -> Result<Option<Vec<u8>>> {
        let path = head.uri.path();
        let path: Vec<&str> = path.split('/').skip(2).collect();
        if head.method == Method::GET && matches!(path[..], [] | [""]) {
            return json(json!({ "knujia": VERSION, "pid": std::process::id() }));
        }
        let by = self.caller(head)?;
        if head.method != Method::POST {
            return Err(nothing_here());
        }
        match path[..] {
            ["here", command] => self.at_home(command, head, body, with).await,
            ["p", project, what] => {
                if by.project.as_deref().is_some_and(|own| own != project) {
                    return Err(err!("no_access", "This token is for the project {}.", by.project.as_deref().unwrap_or_default()).status(403));
                }
                self.in_project(by, project, what, head, body).await
            }
            _ if !by.who.person => Err(err!("only_people", "This needs the token of a person.").status(403)),
            ["link"] => {
                let code = self.access.link(&by.who.name)?;
                json(json!({ "url": format!("/in/{code}") }))
            }
            ["projects"] => {
                let body = self.receive(head, body, BODY).await?;
                let server = self.clone();
                self.work(&self.turns, move || server.projects(&body)).await
            }
            ["join"] => {
                let body = self.receive(head, body, BODY).await?;
                let server = self.clone();
                self.work(&self.turns, move || server.join(&body)).await
            }
            _ => Err(nothing_here()),
        }
    }

    /// Reads a body, but not more of all of them together than there is memory for.
    async fn receive(&self, head: &Parts, body: &mut Body, limit: usize) -> Result<Vec<u8>> {
        let size = text(&head.headers, CONTENT_LENGTH).parse::<usize>().map_err(|_| err!("bad_input", "The request has to say how long it is.").status(411))?;
        if size > limit {
            return Err(err!("too_large", "The request has {} MB, and at most {} are possible.", size >> 20, limit >> 20).status(413));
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
        if with.here.is_none() {
            return Err(err!("no_keeper", "Nobody looks after directories here.").status(404));
        }
        let (command, headers) = (command.to_string(), head.headers.clone());
        let body = self.receive(head, body, BODY).await?;
        let with = with.clone();
        let work = move || match &with.here {
            Some(here) => here(&command, bearer(&headers).unwrap_or_default(), text(&headers, "x-knujia-call"), &body),
            None => fail!("no_keeper", "Nobody looks after directories here."),
        };
        self.work(&self.here, work).await.map(Some)
    }

    fn projects(&self, body: &[u8]) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Args {
            create: Option<String>,
        }
        match read::<Args>(body)?.create {
            None => json(json!({ "projects": self.hub.projects()? })),
            Some(name) => json(json!({ "created": self.hub.create(&name)?.name })),
        }
    }

    fn join(&self, body: &[u8]) -> Result<Option<Vec<u8>>> {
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
        if let Some(name) = name.as_ref().filter(|name| self.access.is_person(name)) {
            return Err(err!("name_taken", "{name} is a person.").status(409).next("Choose another name."));
        }
        if [&model, &client, &session].iter().any(|text| text.len() > 200) {
            fail!("bad_input", "The model, the client and the session have up to 200 letters.");
        }
        let project = self.hub.project(&project)?;
        let who = project.join(&Newcomer { name, model, program: client, session, person: false })?;
        let token = self.access.let_in(Some(&project.name), &who)?;
        json(json!({ "agent": who.name, "model": who.model, "token": token }))
    }

    async fn in_project(self: Arc<Self>, by: Arc<Identity>, project: &str, what: &str, head: &Parts, body: &mut Body) -> Result<Option<Vec<u8>>> {
        let id = text(&head.headers, "x-knujia-call").to_string();
        if id.len() > 100 {
            fail!("bad_input", "The id of a call has up to 100 letters.");
        }
        let (server, name, what) = (self.clone(), project.to_string(), what.to_string());
        let project = match self.hub.is_open(project) {
            Some(project) => project,
            None => self.work(&self.turns, move || server.hub.project(&name)).await?,
        };
        let body = self.receive(head, body, BODY.max(((project.policy().max_file_mb as usize) << 20) + (1 << 20))).await?;
        match what.as_str() {
            "blobs" => self.work(&self.turns, move || keep(&project, &body)).await,
            "fetch" => self.work(&self.turns, move || fetch(&project, &body)).await,
            _ => self.command(by, project, what, id, body).await,
        }
    }

    /// A command that waits has no thread while it does: it is made again when something happened.
    async fn command(&self, by: Arc<Identity>, project: Arc<Project>, name: String, id: String, body: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let ready = self.work(&self.turns, move || Waiting::new(by, project, &name, id, &body)?.call()).await?;
        let (mut answer, mut waiting) = (ready.0, ready.1);
        let until = Instant::now() + Duration::from_secs(waiting.wait_s.into());
        let mut ends = self.ends.subscribe();
        while !answer.until.is_empty() && Instant::now() < until {
            tokio::select! {
                () = waiting.project.bell.wait(&answer.until, answer.since, until) => {}
                _ = ends.wait_for(|ends| *ends) => return Ok(None),
            }
            (answer, waiting) = self.work(&self.turns, move || waiting.call()).await?;
        }
        Ok(Some(answer.body))
    }
}

fn nothing_here() -> knujia_core::Error {
    err!("not_found", "There is nothing at this address.").status(404)
}

fn json(value: Value) -> Result<Option<Vec<u8>>> {
    Ok(Some(serde_json::to_vec(&value)?))
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(if body.is_empty() { b"{}" } else { body }).map_err(|e| err!("bad_input", "The input is not valid: {e}."))
}

/// A command, and all it needs to be made again.
struct Waiting {
    by: Arc<Identity>,
    project: Arc<Project>,
    id: String,
    call: Call,
    desk: Option<Desk>,
    blobs: Blobs,
    wait_s: u32,
}

struct Ready {
    body: Vec<u8>,
    since: u64,
    /// Empty if there is nothing to wait for.
    until: Vec<Topic>,
}

impl Waiting {
    fn new(by: Arc<Identity>, project: Arc<Project>, name: &str, id: String, body: &[u8]) -> Result<Waiting> {
        let (Asked { args, desk }, blobs) = unpack(body)?;
        let call = Call::read(name, args)?;
        let wait_s = match &call {
            Call::Start(Start { wait_s, .. }) | Call::Say(Say { wait_s, .. }) => wait_s.unwrap_or(0).min(LONGEST),
            _ => 0,
        };
        Ok(Waiting { by, project, id, call, desk, blobs, wait_s })
    }

    fn call(self) -> Result<(Ready, Waiting)> {
        // Before looking, so that nothing slips through between looking and waiting.
        let since = self.project.bell.now();
        let answer = self.project.call(&self.by.who, &self.id, &self.call, self.desk.as_ref(), &self.blobs)?;
        // News is an answer too. It would be lost if this were asked again.
        let until = if answer.reply.get("news").is_some() { vec![] } else { answer.until };
        let body = pack(&Answered { reply: answer.reply.into(), desk: answer.desk }, &answer.blobs)?;
        Ok((Ready { body, since, until }, self))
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
