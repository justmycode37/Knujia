//! `git clone https://<hub>/ben/site`, also with `.git` at the end, for public projects. Nobody can push there.

use super::access::text;
use super::spent::with_git;
use super::stream::OnItsWay;
use super::{Server, tell};
use crate::clones::busy;
use crate::project::Project;
use crate::{db, doors};
use axum::body::Body;
use axum::response::Response;
use hyper::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap, RETRY_AFTER};
use hyper::{Method, Request};
use knujia_core::ids::ChangeId;
use knujia_core::{Result, err};
use knujia_git::{Ask, refusal};
use miniz_oxide::inflate::decompress_to_vec_with_limit;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

/// Of a question. Git says which commits it has, and gives up long before this.
const MOST: usize = 1 << 20;
/// How long somebody waits for their turn. Then Git says that the hub is busy.
const TURN: Duration = Duration::from_secs(30);

/// What a Git wants: it asks at addresses that no page has.
pub struct Wanted {
    /// The path, and the same without ".git" behind the name of the project.
    paths: [String; 2],
    /// The first question, which has no body.
    is_hello: bool,
    is_new: bool,
    is_push: bool,
}

impl Wanted {
    pub fn of(request: &Request<Body>) -> Option<Wanted> {
        let path = request.uri().path();
        let (_, project, rest) = { let mut parts = path.splitn(4, '/').skip(1); (parts.next()?, parts.next()?, parts.next()?) };
        let service = match (request.method(), rest) {
            (&Method::GET, "info/refs") => request.uri().query()?.strip_prefix("service=")?,
            (&Method::POST, "git-upload-pack" | "git-receive-pack") => rest,
            _ => return None,
        };
        let short = path.replacen(&format!("/{project}/"), &format!("/{}/", project.strip_suffix(".git").unwrap_or(project)), 1);
        let is_new = text(request.headers(), "git-protocol").split(':').any(|word| word == "version=2");
        Some(Wanted { paths: [path.into(), short], is_hello: request.method() == Method::GET, is_new, is_push: service != "git-upload-pack" })
    }
}

impl Server {
    pub(super) async fn clone_of(self: &Arc<Self>, wanted: Wanted, request: Request<Body>) -> Response {
        let is_hello = wanted.is_hello;
        let kind = if is_hello { "application/x-git-upload-pack-advertisement" } else { "application/x-git-upload-pack-result" };
        let answer = Response::builder().header(CONTENT_TYPE, kind).header(CACHE_CONTROL, "no-cache");
        let error = match self.for_clone(wanted, request).await {
            Ok(file) => return answer.body(Body::new(file)).expect("this is fine"),
            // What Git says about this computer is nobody's business either.
            Err(e) if e.code.starts_with("git_") => tell(err!("internal", "{}", e.message)),
            Err(e) => tell(e),
        };
        // Git shows its person the text only if everything seems fine, and for all else the number.
        match error.status {
            400 if !is_hello => answer.body(Body::from(refusal(&error.message))),
            status => Response::builder().status(status).header(CONTENT_TYPE, "text/plain; charset=utf-8").header(CACHE_CONTROL, "no-store").header(RETRY_AFTER, "30").body(Body::from(format!("{}\n", error.message))),
        }
        .expect("this is fine")
    }

    /// The project, and the change with which it became public. Its owner can hide it at any moment, so this is asked
    /// again after every wait.
    fn is_open(&self, paths: &[String]) -> Result<(Arc<Project>, ChangeId)> {
        // The same answer whether there is no such project or only nothing for everybody.
        let place = paths.iter().find_map(|path| doors::enter(&self.hub.people, doors::CLONE, path, None, None).ok().flatten());
        let place = place.ok_or_else(|| err!("no_project", "There is nothing to clone here.").status(404))?;
        Ok((self.hub.reach(&place)?, place.since.unwrap_or(ChangeId(0))))
    }

    async fn for_clone(self: &Arc<Self>, wanted: Wanted, request: Request<Body>) -> Result<OnItsWay> {
        let paths = Arc::new(wanted.paths);
        let ours = paths.clone();
        let (project, since) = self.turn(move |server| server.is_open(&*ours)).await?;
        if wanted.is_push {
            return Err(err!("read_only", "Nobody can push here. Work comes in with knujia, from whoever is in the project.").status(403));
        }
        let ask = if wanted.is_hello {
            Ask::hello(wanted.is_new)
        } else {
            let (head, mut body) = request.into_parts();
            let body = self.receive(&head, &mut body, MOST).await?;
            Ask::read(wanted.is_new, &plain(&head.headers, body)?)?
        };
        let still = move |server: &Server| match server.is_open(&*paths)? {
            (_, now) if now == since => Ok(()),
            _ => Err(busy()),
        };
        let known = || {
            let (project, ask, still) = (project.clone(), ask.clone(), still.clone());
            self.turn(move |server| {
                let known = project.known_to_all(since, &ask)?;
                still(server).map(|()| known)
            })
        };
        // So many at once. Whoever still waits for something has no place among them.
        let send = |file| Ok(OnItsWay::new(file, self.out.clone().try_acquire_owned().map_err(|_| busy())?)?);
        if let Some(known) = known().await? {
            return send(known);
        }
        // One at a time for each project, so that one alone can't keep the others waiting.
        let turn = timeout(TURN, project.clones.turn.clone().acquire_owned()).await.map_err(|_| busy())??;
        // Whoever had it before may have asked the same.
        if let Some(known) = known().await? {
            return send(known);
        }
        let one_of_all = timeout(TURN, self.clones.clone().acquire_owned()).await.map_err(|_| busy())??;
        let server = self.clone();
        let file = Server::with(one_of_all, move || {
            if db::free(&server.dir)? < db::SPARE / 4 {
                return Err(db::disk_full());
            }
            // Those before them may have used up the day while they waited.
            if server.visits().is_some_and(|left| left.work.is_zero()) {
                return Err(err!("used_up", "Visitors have had today what this hub can give them for nothing. Clone it again tomorrow.").status(503));
            }
            with_git(&server.spent, || project.told_to_all(since, &ask, &|| still(&server), turn))
        });
        send(file.await?)
    }
}

/// Git packs a question that is longer than a kilobyte.
fn plain(headers: &HeaderMap, body: Vec<u8>) -> Result<Vec<u8>> {
    if !["gzip", "x-gzip"].contains(&text(headers, CONTENT_ENCODING)) {
        return Ok(body);
    }
    let packed = without_head(&body).ok_or_else(|| err!("bad_input", "This can't be unpacked."))?;
    decompress_to_vec_with_limit(packed, MOST).map_err(|_| err!("bad_input", "This can't be unpacked, or is too large."))
}

/// What `gzip` has written, without what it says about it first (RFC 1952).
fn without_head(data: &[u8]) -> Option<&[u8]> {
    let (head, mut rest) = data.split_at_checked(10).filter(|(head, _)| head.starts_with(&[0x1f, 0x8b, 8]))?;
    let says = |bit: u8| head[3] & bit != 0;
    if says(4) {
        let (size, more) = rest.split_first_chunk::<2>()?;
        rest = more.get(u16::from_le_bytes(*size) as usize..)?;
    }
    for text in [8, 16] {
        if says(text) {
            rest = &rest[rest.iter().position(|c| *c == 0)? + 1..];
        }
    }
    if says(2) { rest.get(2..) } else { Some(rest) }
}
