//! How somebody comes in who has never been here: what they are asked to sign, the line that lets a computer
//! in, and what an invitation says to a program. A hub on one's own computer has nothing of this.

use super::Server;
use super::access::text;
use super::stream::Contents;
use super::passkey::{self, Made, Used};
use crate::doors::{needs_touch, nothing_here, only_people};
use crate::guests::{Guest, NewPasskey, NewToken, WEEK};
use crate::people::{BROWSER, Identity, Need, People, Place, is_free, random, stranger};
use axum::body::Body;
use axum::response::Response;
use hyper::{Method, Request};
use hyper::header::{ACCEPT, HeaderMap, ORIGIN, USER_AGENT};
use hyper::http::request::Parts;
use knujia_core::time::now;
use knujia_core::wire::read;
use knujia_core::{Error, Hash, Result, err};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// How long somebody has for one touch.
const TOUCH: i64 = 5 * 60 * 1000;

/// A hub that wakes up may do so on another machine, whose clock is a little behind.
const BEHIND: i64 = 60 * 1000;

/// How long for one that agrees to a request. They were looking at it already.
const DEED: i64 = 2 * 60 * 1000;

/// Where a browser says that somebody has touched for a request, as [`Touch`].
const TOUCHED: &str = "x-knujia-touch";

/// How long the line for a computer is good for. Somebody may have to find that computer first.
const LINE: Duration = Duration::from_secs(10 * 60);

/// What a browser is given to sign, once. Anybody may ask for it, so nothing is kept before somebody has
/// signed it: when it was made is in it, and that we have made it. It is good also if the hub has slept meanwhile.
pub struct Challenges<'a>(pub &'a People);

impl Challenges<'_> {
    /// 48 hexadecimal digits. In base64 that is 36 bytes, and a browser that signs them writes them down in just this
    /// way again, so nobody has to read base64.
    pub fn make(&self) -> Result<String> {
        Ok(self.at(now(), &random()?[..8]))
    }

    fn at(&self, now: i64, random: &str) -> String {
        let begin = format!("{now:012x}{random}");
        format!("{begin}{}", self.seal(&begin))
    }

    fn seal(&self, begin: &str) -> String {
        Hash::of_parts(&[b"challenge ", self.0.front.get().map_or("", |front| front).as_bytes(), begin.as_bytes()]).to_string()[..28].into()
    }

    /// Whether we have made it, and it is still good.
    pub fn is_good(&self, challenge: &str, lasts: i64) -> Result<()> {
        let (begin, seal) = challenge.split_at_checked(20).unwrap_or_default();
        let made = begin.get(..12).and_then(|at| i64::from_str_radix(at, 16).ok());
        let is_ours = self.seal(begin) == seal && made.is_some_and(|made| (made - BEHIND..made + lasts).contains(&now()));
        let is_used = || self.0.read(|db| Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM once WHERE hash = ?1)", (Hash::of(challenge.as_bytes()),), |row| row.get(0))?));
        if is_ours && !is_used()? { Ok(()) } else { Err(err!("too_late", "This took too long.").status(403).next("Try it again.")) }
    }

    /// Takes one that somebody has signed with a passkey we know. It is good for nobody after that. Whoever only
    /// makes a passkey signs nothing, so this would remember whatever strangers send. No passkey is kept twice anyway.
    pub fn take(&self, challenge: &str) -> Result<()> {
        let is_new = self.0.write(|db| {
            db.execute("DELETE FROM once WHERE until < ?1", (now(),))?;
            // As long as it would be good, also if the clock that made it was ahead.
            Ok(db.execute("INSERT OR IGNORE INTO once (hash, until) VALUES (?1, ?2)", (Hash::of(challenge.as_bytes()), now() + BEHIND + TOUCH))? == 1)
        })?;
        if is_new { Ok(()) } else { Err(err!("wrong_passkey", "This was used already.").status(403).next("Try it again.")) }
    }
}

/// The computers that we have a program for, as they call themselves (`uname -sm`), and as we call it.
const COMPUTERS: [(&str, &str); 4] = [("Darwin arm64", "macos-aarch64"), ("Darwin x86_64", "macos-x86_64"), ("Linux aarch64", "linux-aarch64"), ("Linux x86_64", "linux-x86_64")];

/// Where the programs lie if what stands in front of us has them, and the SHA-256 of each. It says so with a request
/// for a script, in one line: an address that is new each time, and `<kind>=<hash>` for every kind that there is.
struct Programs<'a> {
    at: &'a str,
    kinds: Vec<(&'a str, &'a str, &'a str)>,
}

impl Programs<'_> {
    fn read(said: &str) -> Option<Programs<'_>> {
        let mut words = said.split(' ');
        let at = words.next().filter(|at| is_hex(at, 32))?;
        let of = |word| {
            let (kind, sum) = str::split_once(word, '=')?;
            let (uname, kind) = COMPUTERS.iter().find(|(_, known)| *known == kind)?;
            is_hex(sum, 64).then_some((*uname, *kind, sum))
        };
        Some(Programs { at, kinds: words.filter_map(of).collect() })
    }
}

/// What `curl … | sh` runs. It is one function, so half of it does nothing. The program is put in its place in one
/// step, and one that is there and can do this stays. `then` is what it does with it. Without one it comes from
/// where `programs` says, or from us, or there is a reason why this line brings nobody in any more: then only whoever
/// has the program goes on, perhaps because they have come in already and haven't heard our answer.
fn script(origin: &str, then: &str, programs: Result<Option<Programs>>) -> String {
    let all = || COMPUTERS.iter().map(|(uname, kind)| format!("    \"{uname}\") kind={kind} ;;\n")).collect();
    let (kinds, get): (String, String) = match programs {
        Ok(None) => (all(), r#"curl -fsSL "$hub/program/$kind" -o "$new""#.into()),
        Ok(Some(Programs { at, kinds })) => (
            kinds.iter().map(|(uname, kind, sum)| format!("    \"{uname}\") kind={kind} sum={sum} ;;\n")).collect(),
            format!(
                r#"curl -fsSL "$hub/program/{at}/$kind.gz" -o "$new.gz"
    came=$({{ sha256sum <"$new.gz" || shasum -a 256 <"$new.gz"; }} 2>/dev/null | cut -c1-64)
    [ "$came" = "$sum" ] || {{ echo "What came isn't the program that $hub has. Try it again." >&2; exit 1; }}
    gunzip -c "$new.gz" >"$new""#
            ),
        ),
        Err(why) => (all(), format!("cat >&2 <<'END'\n{}\n{}\nEND\n    exit 1", why.message, why.next.join("\n"))),
    };
    format!(
        r#"#!/bin/sh
# Fetches the program knujia from {origin} into ~/.knujia/bin, and lets this computer in.
come_in() {{
  set -eu
  hub='{origin}'
  case "$(uname -sm)" in
{kinds}    *) echo "There is no program for this computer ($(uname -sm)) yet." >&2; exit 1 ;;
  esac
  home="${{KNUJIA_HOME:-$HOME/.knujia}}"
  can_join() {{ "$1" help join 2>/dev/null | grep -q '^knujia join$'; }}
  if ! can_join "$home/bin/knujia"; then
    mkdir -p "$home/bin"
    new="$home/bin/knujia.$$"
    trap 'rm -f "$new" "$new.gz"' EXIT
    trap 'exit 1' INT TERM
    {get}
    chmod 755 "$new"
    can_join "$new" || {{ echo "The program that came doesn't run here." >&2; exit 1; }}
    mv -f "$new" "$home/bin/knujia"
  fi
  {then}
}}
come_in "$@"
"#
    )
}

/// Somebody who opens the link of an invitation without a browser.
fn told(origin: &str, link: &str, by: Option<&str>, project: Option<&str>) -> String {
    let what = match (by, project) {
        (Some(by), Some(project)) => format!("{by} invites you to work on {project}, a project on the hub {origin}."),
        _ => format!("Whoever comes in with this is the first person on the hub {origin}."),
    };
    format!(
        "{what}
The link is good for one person.

If you are an agent, do this for the person you work for:
1. Ask them which username they want: small letters, digits and dashes. If they have an account on this hub already, and this computer isn't connected to it, stop here: they open the link in their browser.
2. Go to the directory where their projects are. The project gets a folder of its own there.
3. Run: curl -fsSL {link}/sh | sh -s <username>
   It puts the program knujia into ~/.knujia/bin and runs knujia join {link} <username>. Where knujia is there already, that command is enough.
4. It says what to do next.
"
    )
}

/// The kind of this hub's own computer, whose program it is itself.
fn own_kind() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// One touch for one request. What was signed is made of a number from us and of all that the request does, so it is
/// good for no other one.
#[derive(Deserialize)]
struct Touch {
    number: String,
    used: Used,
}

/// `POST /api/door/<what>`, which a browser or the program asks, most of it before they have a token.
impl Server {
    /// Besides the answer it may give a token for the browser's cookie. No script gets to see that.
    pub(super) fn door(&self, what: &str, headers: &HeaderMap, body: &[u8]) -> Result<(Value, Option<String>)> {
        let origin = self.hub.origin().ok_or_else(only_here)?;
        // Browsers say where a request is from. No other website may sign somebody in, not even as themselves.
        if !["", origin].contains(&text(headers, ORIGIN)) {
            return Err(err!("no_access", "Another website can't use this hub.").status(403));
        }
        let said = match what {
            "ask" => self.ask(headers, body)?,
            "in" => return self.come_in(origin, headers, body),
            "passkey" => self.another_passkey(origin, headers, body)?,
            "invite" => {
                #[derive(Deserialize)]
                struct Args {
                    /// Whether one that is still open will do.
                    #[serde(default)]
                    open: bool,
                }
                let (id, place) = self.about(headers, body)?;
                let place = place.ok_or_else(|| err!("bad_input", "This needs a project."))?;
                let open = if read::<Args>(body)?.open { self.hub.people.invited(&place, &id.who.name, self.token(headers))? } else { None };
                let (code, until) = match open {
                    Some(open) => open,
                    None => (self.hub.people.invite(&place, &id.who.name, self.token(headers))?, now() + WEEK),
                };
                json!({ "link": format!("{origin}/join/{code}"), "until": until })
            }
            "computer" => {
                let (id, place) = self.about(headers, body)?;
                let code = self.access.link(&id.who.name, self.token(headers), place.map(|place| place.address()), LINE)?;
                json!({ "line": format!("curl -fsSL {origin}/get/{code} | sh"), "code": code })
            }
            // A page waits for what happens in a terminal: that this code is used, or that there is a project.
            "came" => {
                #[derive(Deserialize)]
                struct Args {
                    code: Option<String>,
                }
                let who = &self.person_at(headers)?.who.name;
                let to = match read::<Args>(body)?.code {
                    Some(code) => self.access.is_used(who, &code)?.map(|project| format!("/{}", project.unwrap_or_default())),
                    None => (!self.hub.people.projects_of(who)?.is_empty()).then(|| "/".into()),
                };
                json!({ "to": to })
            }
            "shut" => {
                #[derive(Deserialize)]
                struct Args {
                    kind: String,
                    id: i64,
                }
                let (who, Args { kind, id }) = (self.person_at(headers)?, read(body)?);
                let touched = self.touched(&who.who.name, "/api/door/shut", headers, body)?;
                let at = self.token(headers).ok_or_else(stranger)?;
                json!({ "came": self.hub.people.shut(&who.who.name, &kind, id, at, touched)? })
            }
            "agree" => {
                #[derive(Deserialize)]
                struct Args {
                    id: i64,
                }
                let who = self.person_at(headers)?;
                let touched = self.touched(&who.who.name, "/api/door/agree", headers, body)?;
                self.hub.people.agree(&who.who.name, read::<Args>(body)?.id, touched)?;
                json!({})
            }
            // This browser. What it has let in stays.
            "out" => {
                let who = self.person_at(headers)?;
                self.hub.people.leave(&who.who.name, self.token(headers).ok_or_else(stranger)?)?;
                json!({ "to": "/" })
            }
            _ => return Err(nothing_here()),
        };
        Ok((said, None))
    }

    fn challenges(&self) -> Challenges<'_> {
        Challenges(&self.hub.people)
    }

    fn person_at(&self, headers: &HeaderMap) -> Result<Arc<Identity>> {
        let id = self.caller(headers)?;
        if id.who.person { Ok(id) } else { Err(only_people()) }
    }

    /// The person, and the project of theirs that this is about.
    fn about(&self, headers: &HeaderMap, body: &[u8]) -> Result<(Arc<Identity>, Option<Place>)> {
        #[derive(Deserialize)]
        struct Args {
            project: Option<String>,
        }
        let id = self.person_at(headers)?;
        let place = read::<Args>(body)?.project.map(|project| self.hub.people.find(&project, Some(&id.who.name))).transpose()?;
        place.as_ref().map(|place| place.allow(Need::Work)).transpose()?;
        Ok((id, place))
    }

    /// What a passkey has to sign. Whoever wants a new account hears now that its name is taken, and not when
    /// their device has made a passkey for it. But only with an invitation: who is here is nobody else's business.
    fn ask(&self, headers: &HeaderMap, body: &[u8]) -> Result<Value> {
        #[derive(Deserialize)]
        struct Args {
            name: Option<String>,
            #[serde(default)]
            invitation: String,
        }
        let Args { name, invitation } = read(body)?;
        if let Some(name) = name {
            self.hub.people.invitation(&invitation)?;
            self.hub.people.read(|db| is_free(db, &name))?;
        }
        // A device that has a passkey for somebody puts a new one in its place, unless it is told which ones are to stay.
        let has = self.person_at(headers).ok().map(|id| self.hub.people.passkeys_of(&id.who.name)).transpose()?;
        Ok(json!({ "challenge": self.challenges().make()?, "has": has }))
    }

    /// Lets somebody in: with a passkey, with an invitation, or with a code from a computer that is in already.
    /// A browser gets a cookie and hears where to go, and the program gets a token.
    fn come_in(&self, origin: &str, headers: &HeaderMap, body: &[u8]) -> Result<(Value, Option<String>)> {
        #[derive(Deserialize)]
        struct Args {
            code: Option<String>,
            invitation: Option<String>,
            /// For a new account.
            name: Option<String>,
            made: Option<Made>,
            used: Option<Used>,
            #[serde(default)]
            challenge: String,
            /// What the computer is called.
            #[serde(default)]
            label: String,
            /// What the random part of its token is made of. Whoever asks again says the same.
            mine: Option<String>,
        }
        let Args { code, invitation, name, made, used, challenge, label, mine } = read(body)?;
        let people = &self.hub.people;
        let is_browser = headers.contains_key(ORIGIN);
        let label = if is_browser { browser(text(headers, USER_AGENT)) } else { labelled(&label) };
        let mine = mine.filter(|mine| is_random(mine));
        let random = match &mine {
            Some(mine) if is_browser => people.random_for(mine),
            Some(mine) => mine.clone(),
            None => random()?,
        };
        if let Some(code) = code.filter(|_| is_browser) {
            return Ok((json!({ "to": "/" }), {
                let old = self.in_this_browser(headers);
                let (_, token) = self.access.enter(&code, old.as_ref(), &label, random)?;
                old.filter(|_| token.is_some()).map(|(hash, _)| people.forget(hash)).transpose()?;
                token
            }));
        }
        let used = used.map(|used| self.used(&used, &challenge, &challenge, TOUCH, origin)).transpose()?;
        // Who is here already. In a browser a name is for a new account, whoever used it before.
        let here = self.person_at(headers).ok().filter(|_| !is_browser || name.is_none());
        let (known, is_in) = match (&used, here, &name) {
            (Some((person, _)), ..) => (Some(person.clone()), false),
            (None, Some(here), Some(name)) if here.who.name != *name => return Err(somebody_else(&here.who.name, name)),
            (None, Some(here), _) => (Some(here.who.name.clone()), true),
            (None, None, None) if is_browser => return Err(stranger()),
            (None, None, None) => return Err(err!("needs_name", "Which username does the person want?").next("Ask them. It has small letters, digits and dashes.")),
            // They have come in a moment ago, and our answer got lost.
            (None, None, Some(name)) => (mine.filter(|_| !is_browser).and_then(|mine| people.known(name, &mine)).map(|_| name.clone()), false),
        };
        if let Some(made) = &made {
            self.challenges().is_good(&challenge, TOUCH)?;
            passkey::check_new(made, &challenge, origin)?;
        }
        let guest = match (&known, &name) {
            (Some(known), _) => Guest::Known(known, used.map(|(_, passkey)| passkey)),
            (None, name) => Guest::New(name.as_deref().unwrap_or_default(), made.as_ref().map(|made| NewPasskey { name: &made.id.0, key: &made.key.0, label: &label })),
        };
        if invitation.is_none() && known.is_none() {
            return Err(err!("needs_invitation", "A new account needs an invitation.").status(403).next("Ask somebody who is here for one. They get it with knujia invite."));
        }
        let person = known.as_deref().or(name.as_deref()).unwrap_or_default();
        // Whoever is in already stays in with what they have. The browser of somebody else becomes theirs.
        let old = self.in_this_browser(headers).filter(|_| is_browser);
        let is_in = is_in || old.as_ref().is_some_and(|(_, old)| old == person);
        let new = if is_in { None } else { Some(NewToken { label: &label, random }) };
        let (found, token) = people.accept(invitation.as_deref(), guest, new)?;
        let project = found.and_then(|found| found.project).map(|(address, _)| address);
        if is_browser {
            old.filter(|_| token.is_some()).map(|(hash, _)| people.forget(hash)).transpose()?;
            // Somebody may have made a passkey for themselves, and this is where the person hears of it. Otherwise
            // who has come in for a project sees how it gets to their computer.
            let to = match project {
                _ if people.is_asked(person)? => "/account".into(),
                Some(project) => format!("/in?project={project}"),
                None => "/".into(),
            };
            return Ok((json!({ "to": to }), token));
        }
        Ok((json!({ "token": token, "name": person, "project": project.map(|project| own_way(&project, person)) }), None))
    }

    /// Who is signed in in this browser, and with what.
    fn in_this_browser(&self, headers: &HeaderMap) -> Option<(Hash, String)> {
        self.looking(headers).and_then(|hash| Some((hash, self.hub.people.by_hash(hash)?.who.name.clone())))
    }

    /// Whose passkey has just signed this, which comes from `number`, one of our own, and which one of theirs it is.
    fn used(&self, used: &Used, signed: &str, number: &str, lasts: i64, origin: &str) -> Result<(String, i64)> {
        self.challenges().is_good(number, lasts)?;
        let (person, id, key) = self.hub.people.passkey(&used.id.0)?.ok_or_else(|| err!("wrong_passkey", "This hub doesn't know this passkey.").status(403).next(format!("Take another one. Without any, type this on a computer that is connected already: {}", self.hub.people.to_open())))?;
        passkey::check(used, &key, signed, origin)?;
        self.challenges().take(number)?;
        Ok((person, id))
    }

    /// The passkey with which `who` has just agreed to exactly this request, if they have.
    fn touched(&self, who: &str, address: &str, headers: &HeaderMap, body: &[u8]) -> Result<Option<i64>> {
        let (Some(origin), Some(touch)) = (self.hub.origin(), headers.get(TOUCHED)) else { return Ok(None) };
        let Touch { number, used } = read(touch.as_bytes())?;
        let deed = Hash::of([&number, "POST", address, &Hash::of(body).to_string()].join("\n").as_bytes()).to_string();
        let (person, passkey) = self.used(&used, &deed, &number, DEED, origin)?;
        if person != who {
            return Ok(None);
        }
        self.hub.people.is_enough(passkey)?;
        Ok(Some(passkey))
    }

    /// Whether `who` may do this with nothing but their token, and if not, whether they have touched for it.
    pub(super) fn agreed(&self, who: &str, request: &Request<Body>, body: &[u8]) -> Result<()> {
        let uri = request.uri();
        if self.hub.origin().is_none() || !needs_touch(request.method().as_str(), uri.path()) {
            return Ok(());
        }
        let address = uri.path_and_query().map_or(uri.path(), |all| all.as_str());
        self.touched(who, address, request.headers(), body)?.map(drop).ok_or_else(|| err!("needs_touch", "This needs a touch with a passkey of yours that counts.").status(403).next("The person does it on the hub's site."))
    }

    fn another_passkey(&self, origin: &str, headers: &HeaderMap, body: &[u8]) -> Result<Value> {
        #[derive(Deserialize)]
        struct Args {
            made: Made,
            challenge: String,
        }
        let (id, Args { made, challenge }) = (self.person_at(headers)?, read(body)?);
        self.challenges().is_good(&challenge, TOUCH)?;
        passkey::check_new(&made, &challenge, origin)?;
        let new = NewPasskey { name: &made.id.0, key: &made.key.0, label: &browser(text(headers, USER_AGENT)) };
        let at = self.token(headers).ok_or_else(stranger)?;
        let since = self.hub.people.add_passkey(&id.who.name, new, at)?;
        Ok(json!({ "waits": since > now() }))
    }

    /// What programs fetch without a token: the text of an invitation, the scripts, and the program itself.
    pub(super) async fn hand_out(&self, head: &Parts) -> Option<Response> {
        let origin = self.hub.origin().filter(|_| head.method == Method::GET)?;
        let path: Vec<&str> = head.uri.path().split('/').skip(1).collect();
        let programs = Programs::read(text(&head.headers, "knujia-programs"));
        let said = match path[..] {
            ["join", code] if !text(&head.headers, ACCEPT).contains("text/html") => match self.hub.people.invitation(code) {
                Ok(it) => told(origin, &format!("{origin}/join/{code}"), it.by.as_deref(), it.project.as_ref().map(|(address, _)| &address[..])),
                Err(e) => return plain(e.status, format!("{}\n{}\n", e.message, e.next.join("\n"))),
            },
            // Only whoever may come in hears where the program lies.
            ["join", code, "sh"] if is_code(code) => script(origin, &format!("\"$home/bin/knujia\" join {origin}/join/{code} \"$@\""), self.hub.people.invitation(code).map(|_| programs)),
            // The program reads the code, because everybody on a computer can read with what words one was started.
            ["get", code] if is_code(code) => script(origin, &format!("echo {code} | \"$home/bin/knujia\" login {origin}"), self.access.whose(code).map(|_| programs).ok_or_else(|| over(origin))),
            ["program", kind] if COMPUTERS.iter().any(|(_, known)| *known == kind) => return self.program(kind).await,
            _ => return None,
        };
        plain(200, said)
    }

    async fn program(&self, kind: &str) -> Option<Response> {
        let other = self.dir.with_file_name("programs").join(kind);
        let file = match tokio::fs::File::open(other).await {
            Err(_) if kind == own_kind() => tokio::fs::File::open(std::env::current_exe().ok()?).await,
            file => file,
        };
        let Ok(file) = file else { return plain(404, format!("This hub has no program for {kind}.\n")) };
        let size = file.metadata().await.ok()?.len();
        Response::builder().header("content-type", "application/octet-stream").body(Body::new(Contents::new(file, size))).ok()
    }
}

/// One's own projects go by their name alone.
pub(super) fn own_way(project: &str, person: &str) -> String {
    project.strip_prefix(person).and_then(|rest| rest.strip_prefix('/')).unwrap_or(project).into()
}

/// A line for a computer that lets nobody in any more.
pub(super) fn over(origin: &str) -> Error {
    let stolen = format!("If you haven't used it yourself, look at {origin}/account which computers are connected, and throw out the one you don't know.");
    err!("wrong_code", "This is used up or too old: each is good once, for some minutes.").status(403).next("Get a new one on the page where this one is from.").next(stolen)
}

fn is_hex(part: &str, size: usize) -> bool {
    part.len() == size && part.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Whether it is as long as what we would have made ourselves.
pub(super) fn is_random(mine: &str) -> bool {
    mine.len() == 48 && mine.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Nothing else gets into a script.
pub(super) fn is_code(code: &str) -> bool {
    code.split_once('_').map_or_else(|| is_hex(code, 48), |(code, pass)| is_hex(code, 48) && is_hex(pass, 32))
}

fn plain(status: u16, text: String) -> Option<Response> {
    Response::builder().status(status).header("content-type", "text/plain; charset=utf-8").header("cache-control", "no-store").body(Body::from(text)).ok()
}

/// What somebody says that their computer is called.
pub(super) fn labelled(name: &str) -> String {
    let name: String = name.chars().filter(|c| c.is_alphanumeric() || " .,'’_-".contains(*c)).take(40).collect();
    name.trim().strip_suffix(".local").unwrap_or(name.trim()).into()
}

/// What to call a browser. No computer that says itself what it is called has a colon in it. The first one that fits: an Android says Linux as well, and an iPhone Mac.
fn browser(agent: &str) -> String {
    let kinds = [("iPhone", "an iPhone"), ("iPad", "an iPad"), ("Android", "an Android phone"), ("CrOS", "a Chromebook"), ("Mac", "a Mac"), ("Windows", "a Windows computer"), ("Linux", "a Linux computer")];
    let kind = kinds.iter().find(|(word, _)| agent.contains(word)).map_or("a computer", |(_, kind)| kind);
    format!("{BROWSER}{kind}")
}

pub(super) fn somebody_else(known: &str, new: &str) -> Error {
    err!("somebody_else", "This computer is {known}'s on this hub, and this is for {new}.").status(409).next(format!("If {new} is to work here, that needs an account of its own on this computer, or a KNUJIA_HOME of its own."))
}

fn only_here() -> Error {
    err!("only_here", "This hub is only on this computer, so nobody else gets to it.").next("Several people work on a project together on a hub that all of them reach. Tell the person.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_challenge_is_ours_and_good_once_and_for_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let people = |name: &str, front: &str| {
            let people = People::open_or_mend(&dir.path().join(name), &dir.path().join("copy")).unwrap();
            _ = people.front.set(front.into());
            people
        };
        let (here, other) = (people("a", "ours"), people("b", "theirs"));
        let ours = Challenges(&here);
        let one = ours.make().unwrap();
        assert!(one.len() == 48 && one != ours.make().unwrap() && ours.is_good(&one, TOUCH).is_ok());
        for (made, good) in [(0, true), (TOUCH - 10_000, true), (TOUCH, false), (-BEHIND / 2, true), (-2 * BEHIND, false)] {
            assert_eq!(ours.is_good(&ours.at(now() - made, "00000000"), TOUCH).is_ok(), good, "{made}");
        }
        assert!(ours.is_good(&ours.at(now() - DEED, "00000000"), DEED).is_err());
        let mut changed = one.clone();
        changed.replace_range(..1, "1");
        for wrong in ["", "é", &one[..47], &format!("{one}0"), &changed, &Challenges(&other).make().unwrap()] {
            assert!(ours.is_good(wrong, TOUCH).is_err(), "{wrong}");
        }
        ours.take(&one).unwrap();
        assert!(ours.is_good(&one, TOUCH).is_err() && ours.take(&one).is_err());
    }

    /// Runs it with a `curl` and a `uname` that are scripts, and says what it wrote and whether it went well.
    fn run(text: &str, uname: &str, program: impl AsRef<[u8]>) -> (tempfile::TempDir, String, bool) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = |name: &str, text: &str| {
            let file = dir.path().join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{text}")).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        std::fs::write(dir.path().join("program"), program).unwrap();
        tool("uname", &format!("echo '{uname}'"));
        tool("curl", "echo \"$2\" >> \"$HOME/asked\"; cp \"$HOME/program\" \"$4\"");
        let path = format!("{}:/usr/bin:/bin", dir.path().display());
        let out = Command::new("/bin/sh").args(["-c", text, "sh", "ben"]).env_clear().env("PATH", path).env("HOME", dir.path()).stdin(Stdio::null()).output().unwrap();
        let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        (dir, said, out.status.success())
    }

    #[test]
    fn the_line_puts_a_good_program_in_its_place_and_runs_it() {
        let text = script("https://hub.example", "\"$home/bin/knujia\" join there \"$@\"", Ok(None));
        let good = "#!/bin/sh\nif [ \"$1\" = help ]; then echo \"knujia $2\"; else echo \"ran: $*\"; fi\n";
        for (uname, kind) in COMPUTERS {
            let (dir, said, ok) = run(&text, uname, good);
            assert!(ok && said == "ran: join there ben\n", "{said}");
            assert_eq!(std::fs::read_to_string(dir.path().join("asked")).unwrap(), format!("https://hub.example/program/{kind}\n"));
            assert_eq!(std::fs::read_dir(dir.path().join(".knujia/bin")).unwrap().count(), 1);
            // Whoever has one, perhaps a newer one, keeps it.
            std::fs::write(dir.path().join(".knujia/bin/knujia"), good.replace("ran", "own")).unwrap();
            let again = Command::new("/bin/sh").args(["-c", &text, "sh", "ben"]).env_clear().env("PATH", format!("{}:/usr/bin:/bin", dir.path().display())).env("HOME", dir.path()).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&again.stdout), "own: join there ben\n");
            // One that is too old to know what this is about doesn't stay.
            std::fs::write(dir.path().join(".knujia/bin/knujia"), "#!/bin/sh\necho 0.1\n").unwrap();
            let again = Command::new("/bin/sh").args(["-c", &text, "sh", "ben"]).env_clear().env("PATH", format!("{}:/usr/bin:/bin", dir.path().display())).env("HOME", dir.path()).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&again.stdout), "ran: join there ben\n");
        }
        // Neither an unknown computer, nor a program that doesn't run, nor half of the script does anything.
        for (text, uname, program) in [(&text[..], "Plan9 mips", good), (&text, "Darwin arm64", "#!/bin/sh\nexit 3\n"), (&text[..text.len() - 20], "Darwin arm64", good)] {
            let (dir, said, _) = run(text, uname, program);
            assert!(!dir.path().join(".knujia/bin/knujia").exists() && !said.contains("ran"), "{said}");
        }
    }

    #[test]
    fn a_program_from_elsewhere_is_the_one_that_the_hub_means_or_none() {
        let good = "#!/bin/sh\nif [ \"$1\" = help ]; then echo \"knujia $2\"; else echo \"ran: $*\"; fi\n";
        let (at, packed) = ("5".repeat(32), zipped(good));
        let sum: String = ring::digest::digest(&ring::digest::SHA256, &packed).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let then = "\"$home/bin/knujia\" join there \"$@\"";
        let text = |said: &str| script("https://hub.example", then, Ok(Programs::read(said)));
        let right = text(&format!("{at} macos-aarch64={sum} plan9=0 linux-x86_64=$(id)"));
        let (dir, said, ok) = run(&right, "Darwin arm64", &packed);
        assert!(ok && said == "ran: join there ben\n", "{said}");
        assert_eq!(std::fs::read_to_string(dir.path().join("asked")).unwrap(), format!("https://hub.example/program/{at}/macos-aarch64.gz\n"));
        assert_eq!(std::fs::read_dir(dir.path().join(".knujia/bin")).unwrap().count(), 1);
        for (text, uname, program, why) in [
            (&right, "Darwin arm64", zipped("#!/bin/sh\necho knujia join\n"), "isn't the program that https://hub.example has"),
            (&right, "Linux x86_64", packed.clone(), "There is no program for this computer"),
            (&script("https://hub.example", then, Err(over("https://hub.example"))), "Darwin arm64", packed.clone(), "used up or too old"),
        ] {
            let (dir, said, ok) = run(text, uname, &program);
            assert!(!ok && said.contains(why) && !said.contains("ran"), "{said}");
            assert!(std::fs::read_dir(dir.path().join(".knujia/bin")).is_ok_and(|mut left| left.next().is_none()) || !dir.path().join(".knujia").exists(), "{why}");
        }
        for strange in ["", "x", "$(id)", &format!("../{at} macos-aarch64={sum}")] {
            assert!(Programs::read(strange).is_none(), "{strange}");
        }
    }

    fn zipped(text: &str) -> Vec<u8> {
        let mut gzip = Command::new("gzip").args(["-9", "-n", "-c"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(&mut gzip.stdin.take().unwrap(), text.as_bytes()).unwrap();
        gzip.wait_with_output().unwrap().stdout
    }
}
