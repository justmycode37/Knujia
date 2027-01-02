//! How somebody comes in: invitations, the passkeys that show who somebody is, and all that opens an account.

use crate::hub::Caller;
use crate::people::{BROWSER, By, Fresh, MANY, Need, People, Place, add_person, forget, hashes, is_in, kept, put_in, random, stranger};
use knujia_core::time::{Millis, now};
use knujia_core::wire::{Came, SignedOut};
use knujia_core::{Error, Hash, Result, err};
use rusqlite::{Connection, OptionalExtension, Params, ToSql};
use std::collections::HashSet;

/// How long an invitation is good for.
const DAY: Millis = 24 * 3600 * 1000;
pub(crate) const WEEK: Millis = 7 * DAY;
/// How many somebody can have open at the same time.
const OPEN: i64 = 10;

/// What an invitation says before somebody takes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Invitation {
    /// Nobody, if it is for the first person of a new hub.
    pub by: Option<String>,
    /// The project's address, and its number.
    pub project: Option<(String, i64)>,
}

/// Who takes it.
#[derive(Clone, Copy)]
pub enum Guest<'a> {
    /// And the passkey with which they have shown it.
    Known(&'a str, Option<i64>),
    /// The username they want, and the passkey they have just made.
    New(&'a str, Option<NewPasskey<'a>>),
}

#[derive(Clone, Copy)]
pub struct NewPasskey<'a> {
    /// What its device calls it.
    pub name: &'a [u8],
    pub key: &'a [u8],
    /// Which device that is.
    pub label: &'a str,
}

/// What somebody gets who comes in. A program makes the random part itself, so that it gets the same one again.
pub struct NewToken<'a> {
    pub label: &'a str,
    pub random: String,
}

/// One thing that opens an account, or has let somebody else in.
#[derive(Clone, Debug, PartialEq)]
pub struct Way {
    /// `computer`, which may be a browser, `passkey` or `invitation`.
    pub kind: &'static str,
    pub id: i64,
    /// Which device, or which project somebody is invited to. Computers say themselves what they are called, and one
    /// with a colon is from us: "browser: a Mac".
    pub label: String,
    pub at: Millis,
    /// From when on a passkey counts, and until when an invitation does.
    pub when: Millis,
    /// Who has come by this invitation, and whether they are still in the project.
    pub guest: Option<String>,
    pub is_in: bool,
    /// The computer or browser that has added this passkey, and what it is called.
    pub by: Option<(i64, String)>,
}

impl Way {
    /// Whether it is a new passkey that doesn't count yet.
    pub fn waits(&self) -> bool {
        self.kind == "passkey" && self.when != self.at && self.when > now()
    }

    /// Whether it is a passkey that can only be theirs. See [`sure`].
    pub fn is_sure(&self) -> bool {
        self.kind == "passkey" && (self.when == self.at || self.at <= now() - WEEK)
    }

    /// See [`Way::when`]. An hour that has begun counts, so it never says too few.
    pub fn hours(&self) -> i64 {
        hours_until(self.when)
    }
}

fn hours_until(when: Millis) -> i64 {
    (when - now() + 3_599_999) / 3_600_000
}

impl People {
    /// A code that lets one person into a project, and into this hub if they are new here. Only its owner makes one,
    /// so nobody is in it whom they haven't chosen.
    /// `via` is the token of `by`: if its computer is lost, the open ones are too.
    pub fn invite(&self, place: &Place, by: &str, via: Option<Hash>) -> Result<String> {
        place.allow(Need::Own).map_err(|e| e.next("Whoever wants somebody in tells them so in the project's chat."))?;
        self.new_invitation(Some((place.id, by)), via)
    }

    /// The newest that nobody has used of those that the token `via` has made, and until when it is good: whoever asks
    /// for a link twice has lost the first one, or hasn't sent it yet. Nothing if it ends within a day. One that another
    /// computer has made stays there, or it would still be good when the computer that has read it is thrown out.
    pub fn invited(&self, place: &Place, by: &str, via: Option<Hash>) -> Result<Option<(String, Millis)>> {
        place.allow(Need::Own)?;
        let newest = "SELECT hash, at, until FROM invitations WHERE project = ?1 AND inviter = ?2 AND guest IS NULL AND until > ?3 AND via IS ?4 ORDER BY at DESC LIMIT 1";
        let found: Option<(Hash, Millis, Millis)> = self.read(|db| Ok(db.query_row(newest, (place.id, by, now() + DAY, via.map(kept)), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).optional()?))?;
        let Some((hash, at, until)) = found else { return Ok(None) };
        Ok(Some((self.code(Some((place.id, by)), at)?, until)).filter(|(code, _)| self.kept_code(code) == hash))
    }

    /// We keep only its hash, so that nobody gets in with a copy of our data. Behind a front it comes from the secret that
    /// they share, and we can say it again.
    fn code(&self, to: Option<(i64, &str)>, at: Millis) -> Result<String> {
        let begin = match self.front.get() {
            Some(front) => {
                let (project, by) = to.unwrap_or_default();
                Hash::of_parts(&[b"invitation ", front.as_bytes(), format!(" {project} {by} {at}").as_bytes()]).to_string()[..48].into()
            }
            None => random()?,
        };
        Ok(begin + &self.ends(at + WEEK))
    }

    /// The code for whoever has set up this hub. Only they can read what it says when it begins. The one from the last
    /// time may be open in their browser, so it stays good, and as soon as somebody is here none of them is.
    pub fn invite_first(&self) -> Result<Option<String>> {
        if self.read(|db| Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM people)", (), |row| row.get(0))?))? {
            return Ok(None);
        }
        self.new_invitation(None, None).map(Some)
    }

    fn new_invitation(&self, to: Option<(i64, &str)>, via: Option<Hash>) -> Result<String> {
        self.write(|db| {
            db.execute("DELETE FROM invitations WHERE guest IS NULL AND until < ?1", (now(),))?;
            let (project, by) = to.unzip();
            let open: i64 = db.query_row("SELECT count(*) FROM invitations WHERE inviter = ?1 AND guest IS NULL", (by,), |row| row.get(0))?;
            if open >= OPEN {
                return Err(err!("too_many", "{OPEN} invitations of {} are still open.", by.unwrap_or_default()).status(429).next("Whoever has one can still use it. The person can take them back on the hub's site, at /account."));
            }
            // No two have the same code.
            let at = now().max(db.query_row("SELECT ifnull(max(at), 0) + 1 FROM invitations", (), |row| row.get(0))?);
            let code = self.code(to, at)?;
            db.execute("INSERT INTO invitations (hash, via, project, inviter, at, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", (self.kept_code(&code), via.map(kept), project, by, at, at + WEEK))?;
            Ok(code)
        })
    }

    pub fn invitation(&self, code: &str) -> Result<Invitation> {
        self.read(|db| invitation(db, self.kept_code(code)))
    }

    /// Somebody comes in: the account, the passkey, the project, that the invitation is used up, and their token, or
    /// nothing of it. Whoever is in the project already leaves the invitation for somebody else.
    pub fn accept(&self, code: Option<&str>, guest: Guest, token: Option<NewToken>) -> Result<(Option<Invitation>, Option<String>)> {
        self.with_token(|db| {
            let (name, by) = match guest {
                Guest::Known(name, passkey) => (name, passkey.map_or(By::Nobody, By::Passkey)),
                Guest::New(name, _) => (name, By::Nobody),
            };
            let (found, by) = match code {
                Some(code) => take(db, self.kept_code(code), guest).map(|(found, made)| (Some(found), made.map_or(by, By::Passkey)))?,
                None => (None, by),
            };
            let new = token.map(|NewToken { label, random }| self.make(db, &Fresh { project: None, who: Caller::person(name), by, label, random })).transpose()?;
            let (token, made) = new.unzip();
            let made = made.flatten();
            // They have only said the same as a moment ago, and what they had then is thrown out.
            if made.is_some() && matches!(guest, Guest::Known(_, None)) {
                return Err(stranger());
            }
            Ok(((found, token), made))
        })
    }

    /// One more passkey, and from when on it counts: in a day. Any program on a connected computer could have made it,
    /// and so the person has time to see it. See [`People::agree`].
    pub fn add_passkey(&self, person: &str, new: NewPasskey, via: Hash) -> Result<Millis> {
        self.write(|db| {
            let has: i64 = db.query_row("SELECT count(*) FROM passkeys WHERE person = ?1", (person,), |row| row.get(0))?;
            if has >= MANY as i64 {
                return Err(err!("too_many", "This account has {has} passkeys already.").status(429).next("Remove one that nobody uses any more."));
            }
            add_passkey(db, person, new, DAY, Some(via))
        })
    }

    /// A new passkey is as good as the one with which its person has touched for it. So that has to be a sure one: a
    /// new one makes nobody trust another one more than itself.
    pub fn agree(&self, person: &str, id: i64, touched: Option<i64>) -> Result<()> {
        self.write(|db| {
            if !is_sure(db, touched)? {
                return Err(needs_touch("This needs a touch with a passkey that is a week old, or didn't have to wait."));
            }
            if db.execute("UPDATE passkeys SET since = at WHERE person = ?1 AND id = ?2", (person, id))? == 0 { Err(not_there()) } else { Ok(()) }
        })
    }

    /// What their devices call them.
    pub fn passkeys_of(&self, person: &str) -> Result<Vec<String>> {
        self.read(|db| Ok(db.prepare_cached("SELECT lower(hex(name)) FROM passkeys WHERE person = ?1")?.query_map((person,), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?))
    }

    /// Whether they have a passkey that may be somebody else's. They have to hear of it wherever they are.
    pub fn is_asked(&self, person: &str) -> Result<bool> {
        self.read(|db| Ok(db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM passkeys WHERE person = ?1 AND NOT {})", sure()), (person,), |row| row.get(0))?))
    }

    /// The same in words, for whatever a program of theirs prints. Many don't open the site for weeks.
    pub fn asked(&self, person: &str) -> Result<Option<String>> {
        let Some(origin) = self.origin.get() else { return Ok(None) };
        Ok(self.is_asked(person)?.then(|| format!("There is a new passkey for the account of {person}. They look at {origin}/account whether it is theirs, and throw it out there if it isn't.")))
    }

    /// Whether a touch with this passkey is enough to do something that can't be taken back. Whoever has nothing but a
    /// token could have made it, and only waited until it counts. But somebody who has no other one has to get on.
    pub fn is_enough(&self, passkey: i64) -> Result<()> {
        let sql = format!("SELECT {0} OR NOT EXISTS (SELECT 1 FROM passkeys o WHERE o.person = k.person AND {0}) FROM passkeys k WHERE id = ?1", sure());
        let is_enough = self.read(|db| Ok(db.query_row(&sql, (passkey,), |row| row.get(0)).optional()?))?;
        if is_enough == Some(true) { Ok(()) } else { Err(needs_touch("This passkey is new. For this it has to be a week old, or an older one of yours has to agree to it.")) }
    }

    /// Whose passkey this is, its number, and its public key.
    pub fn passkey(&self, name: &[u8]) -> Result<Option<(String, i64, Vec<u8>)>> {
        let found = self.read(|db| Ok(db.query_row("SELECT person, id, key, CASE WHEN since = at THEN 0 ELSE since END FROM passkeys WHERE name = ?1", (name,), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, Millis>(3)?))).optional()?))?;
        let hours = found.as_ref().map_or(0, |(.., since)| hours_until(*since));
        if hours > 0 {
            return Err(err!("wrong_passkey", "This passkey is new, and counts in {hours} hours.").status(403).next(format!("Take another one, or type this on a computer that is connected already: {}", self.to_open())));
        }
        Ok(found.map(|(person, id, key, _)| (person, id, key)))
    }

    /// Everything that opens somebody's account, and whom they have invited, the newest first.
    pub fn ways_in(&self, person: &str) -> Result<Vec<Way>> {
        self.read(|db| {
            let mut all = db.prepare_cached(
                "SELECT 0, id, label, at, at, NULL, NULL, NULL, 0 FROM tokens WHERE person = ?1 AND project IS NULL
                 UNION ALL SELECT 1, k.id, k.label, k.at, k.since, NULL, t.id, t.label, 0 FROM passkeys k LEFT JOIN tokens t ON t.hash = k.via WHERE k.person = ?1
                 UNION ALL SELECT 2, i.id, p.owner || '/' || p.name, i.at, i.until, i.guest, NULL, NULL,
                   EXISTS (SELECT 1 FROM members WHERE project = i.project AND person = i.guest) FROM invitations i JOIN projects p ON p.id = i.project AND p.gone IS NULL
                   WHERE i.inviter = ?1 AND (i.guest IS NOT NULL OR i.until > ?2)
                 ORDER BY 4 DESC, 1, 2 DESC",
            )?;
            let all = all.query_map((person, now()), |row| {
                Ok(Way { kind: KINDS[usize::from(row.get::<_, u8>(0)?)], id: row.get(1)?, label: row.get(2)?, at: row.get(3)?, when: row.get(4)?, guest: row.get(5)?, by: row.get::<_, Option<_>>(6)?.zip(row.get(7)?), is_in: row.get(8)? })
            })?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Takes one of them away, and whatever has come in with it. Only `at`, where the person is now, stays. Every agent
    /// can read a token, so a passkey that counts goes only if they have `touched` for it. That of a new one helps
    /// only against what has come in later.
    pub fn shut(&self, person: &str, kind: &str, id: i64, at: Hash, touched: Option<i64>) -> Result<Vec<Came>> {
        if !self.ways_in(person)?.iter().any(|way| way.kind == kind && way.id == id && way.guest.is_none()) {
            return Err(not_there());
        }
        let at = kept(at);
        let begin = |db: &Connection| {
            let mut begin = Lost::default();
            match kind {
                "computer" => begin.tokens = hashes(db, "SELECT hash FROM tokens WHERE project IS NULL AND person = ?1 AND id = ?2", (person, id))?,
                "passkey" => _ = begin.passkeys.insert(id),
                _ => return Ok(begin),
            }
            let is_later = match self.first(db, person, at)? {
                Some(first) => Some(later(db, person, first, at)?.has(&begin)),
                None => None,
            };
            let counts = db.query_row("SELECT EXISTS (SELECT 1 FROM passkeys WHERE id = ?1 AND (since = at OR since <= ?2))", (id, now()), |row| row.get(0))?;
            match is_later {
                _ if kind == "passkey" && is_sure(db, touched)? => Ok(begin),
                None if kind == "passkey" && counts => Err(needs_touch("Removing a passkey that counts needs a touch.")),
                Some(false) => Err(too_late()),
                _ => Ok(begin),
            }
        };
        self.read(begin)?;
        let (gone, came) = self.with_new_copy(|| {
            self.lock_out(|db| {
                if kind == "invitation" {
                    db.execute("DELETE FROM invitations WHERE inviter = ?1 AND id = ?2 AND guest IS NULL", (person, id))?;
                }
                take_away(db, lost(db, begin(db)?, &[at])?)
            })
        })?;
        if !gone.is_empty() {
            self.out.send_replace(());
        }
        Ok(came)
    }

    /// One of their computers is lost, and they can't say which token was on it. So all of them have
    /// to come in again, and the agents there too. Only the computer they are at stays, and this one:
    /// whoever has it has everything anyway. Some others may stay as well: see [`People::first`].
    pub fn sign_out(&self, person: &str, at: Hash) -> Result<SignedOut> {
        let stays = [kept(at), kept(self.own.get().copied().unwrap_or(at))];
        // Whoever has that computer may have invited somebody already, or made a passkey for themselves. One that is
        // theirs for sure stays: with only a computer nobody takes away what somebody comes in with.
        let which = |db: &Connection| {
            let first = self.first(db, person, stays[0])?;
            let of = (person, first, stays[0]);
            let computers = hashes(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL AND (?2 IS NULL OR via IN (?2, ?3))", of)?;
            let new = numbers(db, &format!("SELECT id FROM passkeys WHERE person = ?1 AND NOT {} AND (?2 IS NULL OR via IN (?2, ?3))", sure()), of)?;
            let open = numbers(db, "SELECT id FROM invitations WHERE inviter = ?1 AND guest IS NULL AND (?2 IS NULL OR via IN (?2, ?3))", of)?;
            Ok((Lost { tokens: computers.into_iter().filter(|hash| !stays.contains(hash)).collect(), passkeys: new }, open))
        };
        let (begin, open) = self.read(which)?;
        let (mut gone, mut came) = (vec![], vec![]);
        if !(begin.tokens.is_empty() && begin.passkeys.is_empty() && open.is_empty()) {
            (gone, came) = self.with_new_copy(|| {
                self.lock_out(|db| {
                    let (begin, open) = which(db)?;
                    for id in open {
                        db.execute("DELETE FROM invitations WHERE id = ?1", (id,))?;
                    }
                    take_away(db, lost(db, begin, &stays)?)
                })
            })?;
        }
        if !gone.is_empty() {
            self.out.send_replace(());
        }
        let left = self.read(|db| hashes(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL", (person,)))?;
        Ok(SignedOut { signed_out: gone.iter().filter(|id| id.who.person).count(), left: left.iter().filter(|hash| !stays.contains(hash)).count(), came })
    }

    /// This browser is out, and what it has let in stays. A program can't do that: what it has let in would count as let
    /// in by an older computer, and could do as much as that. See [`People::first`].
    pub fn leave(&self, person: &str, at: Hash) -> Result<()> {
        if self.by_hash(at).is_some_and(|id| !id.label.starts_with(BROWSER)) {
            return Err(err!("only_browsers", "Only a browser signs itself out.").status(403).next("The person throws this computer out on the hub's site, at /account."));
        }
        self.lock_out(|db| {
            let has_another = "SELECT EXISTS (SELECT 1 FROM passkeys WHERE person = ?1) OR EXISTS (SELECT 1 FROM tokens WHERE person = ?1 AND project IS NULL AND hash <> ?2)";
            if !db.query_row(has_another, (person, kept(at)), |row| row.get(0))? {
                return Err(err!("needs_passkey", "Nothing else opens this account, so nobody would come in to it any more.").status(403).next("Make a passkey first, at /account."));
            }
            Ok((forget(db, kept(at))?, ()))
        })
        .map(drop)
    }

    /// As long as an account has no passkey that is theirs for sure, nobody can show who they are if a program throws
    /// them out. So a token shuts only what has come in after it, and never what it came in with itself: that is the
    /// computer with which the account began, if somebody asks there. `None` if they have one, or need none here.
    /// A browser can do as much as the computer that has opened it.
    fn first(&self, db: &Connection, person: &str, at: Hash) -> Result<Option<Hash>> {
        let has_one = || Ok::<bool, Error>(db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM passkeys WHERE person = ?1 AND {})", sure()), (person,), |row| row.get(0))?);
        if self.origin.get().is_none() || has_one()? {
            return Ok(None);
        }
        let mut first = at;
        let opened_by = |hash: Hash| db.query_row("SELECT via FROM tokens WHERE hash = ?1 AND substr(label, 1, length(?2)) = ?2", (hash, BROWSER), |row| row.get::<_, Option<Hash>>(0)).optional();
        while let Some(via) = opened_by(first)?.flatten() {
            first = via;
        }
        Ok(Some(first))
    }
}

/// Tokens as they are kept, and passkeys.
#[derive(Default)]
struct Lost {
    tokens: HashSet<Hash>,
    passkeys: HashSet<i64>,
}

impl Lost {
    fn has(&self, other: &Lost) -> bool {
        other.tokens.is_subset(&self.tokens) && other.passkeys.is_subset(&self.passkeys)
    }
}

/// All that has come in with one of these, and with that in turn. What `stays` lets in does as well.
fn lost(db: &Connection, begin: Lost, stays: &[Hash]) -> Result<Lost> {
    let (mut tokens, mut passkeys): (Vec<Hash>, Vec<i64>) = (begin.tokens.iter().copied().collect(), begin.passkeys.iter().copied().collect());
    let mut all = begin;
    let of = |by: &str, id: &dyn ToSql| Ok::<_, Error>((hashes(db, &format!("SELECT hash FROM tokens WHERE {by} = ?1"), [id])?, numbers(db, &format!("SELECT id FROM passkeys WHERE {by} = ?1 AND NOT {}", sure()), [id])?));
    loop {
        let (more, new) = if let Some(hash) = tokens.pop() {
            of("via", &hash)?
        } else if let Some(id) = passkeys.pop() {
            of("passkey", &id)?
        } else {
            return Ok(all);
        };
        tokens.extend(more.into_iter().filter(|hash| !stays.contains(hash) && all.tokens.insert(*hash)));
        passkeys.extend(new.into_iter().filter(|id| all.passkeys.insert(*id)));
    }
}

/// All that has come in after `first`, or after `at`, a browser that it has opened.
fn later(db: &Connection, person: &str, first: Hash, at: Hash) -> Result<Lost> {
    let of = (person, first, at);
    let tokens = hashes(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL AND via IN (?2, ?3)", of)?;
    lost(db, Lost { tokens, passkeys: numbers(db, "SELECT id FROM passkeys WHERE person = ?1 AND via IN (?2, ?3)", of)? }, &[])
}

/// Says who has come into a project through any of it.
fn take_away(db: &Connection, lost: Lost) -> Result<(HashSet<Hash>, Vec<Came>)> {
    let mut came: Vec<Came> = vec![];
    let mut invited = |by: &str, id: &dyn ToSql| {
        db.execute(&format!("DELETE FROM invitations WHERE guest IS NULL AND {by} = ?1"), [id])?;
        let mut all = db.prepare_cached(&format!(
            "SELECT i.id, i.guest, p.owner || '/' || p.name FROM invitations i JOIN projects p ON p.id = i.project
             JOIN members m ON m.project = i.project AND m.person = i.guest WHERE i.{by} = ?1"
        ))?;
        for one in all.query_map([id], |row| Ok(Came { id: row.get(0)?, person: row.get(1)?, project: row.get(2)? }))? {
            came.push(one?);
        }
        Ok::<_, Error>(())
    };
    for hash in &lost.tokens {
        invited("via", hash)?;
        db.execute("DELETE FROM tokens WHERE hash = ?1", (hash,))?;
    }
    for id in &lost.passkeys {
        invited("passkey", id)?;
        db.execute("DELETE FROM passkeys WHERE id = ?1", (id,))?;
    }
    // Whoever was sent away in between and came back has used two.
    came.sort_by(|a, b| (&a.project, &a.person, b.id).cmp(&(&b.project, &b.person, a.id)));
    came.dedup_by(|a, b| (&a.project, &a.person) == (&b.project, &b.person));
    Ok((lost.tokens, came))
}

fn numbers(db: &Connection, sql: &str, of: impl Params) -> Result<HashSet<i64>> {
    Ok(db.prepare(sql)?.query_map(of, |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// Which passkeys are theirs for sure: one that never had to wait, because it came with the account or another sure one
/// has agreed to it. And one that is a week old, because by then they have heard of it. Without that, nobody who has lost
/// their only one could ever do again what needs a touch.
fn sure() -> String {
    format!("(since = at OR at <= {})", now() - WEEK)
}

fn is_sure(db: &Connection, passkey: Option<i64>) -> Result<bool> {
    Ok(db.query_row(&format!("SELECT EXISTS (SELECT 1 FROM passkeys WHERE id = ?1 AND {})", sure()), (passkey,), |row| row.get(0))?)
}

const KINDS: [&str; 3] = ["computer", "passkey", "invitation"];

fn needs_touch(why: &str) -> Error {
    err!("needs_touch", "{why}").status(403).next("The person does it on the hub's site, at /account.")
}

fn too_late() -> Error {
    err!("too_late", "This was here before, and the account has no passkey yet that could show who is right.").status(403).next("On the computer with which the person first came in, they type ~/.knujia/bin/knujia logout. It throws out all others.")
}

fn not_there() -> Error {
    err!("not_found", "This is gone already.").status(404)
}

/// It is only good as long as whoever has made it could make it again.
fn invitation(db: &Connection, code: Hash) -> Result<Invitation> {
    let is_open = "i.guest IS NULL AND ?3 = '' AND CASE WHEN i.inviter IS NULL THEN NOT EXISTS (SELECT 1 FROM people)
        ELSE EXISTS (SELECT 1 FROM members m WHERE m.project = i.project AND m.person = i.inviter) END";
    invitations(db, code, is_open, "")?.ok_or_else(used_up)
}

fn invitations(db: &Connection, code: Hash, which: &str, guest: &str) -> Result<Option<Invitation>> {
    let found = db.query_row(
        &format!("SELECT i.inviter, p.owner || '/' || p.name, p.id FROM invitations i LEFT JOIN projects p ON p.id = i.project WHERE i.hash = ?1 AND i.until > ?2 AND p.gone IS NULL AND {which}"),
        (code, now(), guest),
        |row| Ok(Invitation { by: row.get(0)?, project: row.get::<_, Option<String>>(1)?.zip(row.get(2)?) }),
    );
    Ok(found.optional()?)
}

fn used_up() -> Error {
    err!("no_invitation", "This invitation isn't good any more. Each is for one person and seven days.").status(410).next("Ask whoever has sent it for a new one. They get it with knujia invite.")
}

/// And the number of the passkey, if they have made one for it.
fn take(db: &Connection, code: Hash, guest: Guest) -> Result<(Invitation, Option<i64>)> {
    // Whoever has used it already may not have heard our answer. But nobody who was sent away comes back.
    if let Guest::Known(name, _) = guest
        && let Some(found) = invitations(db, code, "i.guest = ?3", name)?
        && found.project.as_ref().map(|(_, id)| is_in(db, *id, name)).transpose()? != Some(false)
    {
        return Ok((found, None));
    }
    let found = invitation(db, code)?;
    let (name, made) = match guest {
        Guest::Known(name, _) if found.project.as_ref().map(|(_, id)| is_in(db, *id, name)).transpose()? == Some(true) => return Ok((found, None)),
        Guest::Known(name, _) => (name, None),
        Guest::New(name, passkey) => {
            add_person(db, name)?;
            let made = passkey.map(|passkey| add_passkey(db, name, passkey, 0, None)).transpose()?;
            (name, made.map(|_| db.last_insert_rowid()))
        }
    };
    found.project.as_ref().map(|(_, id)| put_in(db, *id, name, found.by.as_deref())).transpose()?;
    db.execute("UPDATE invitations SET guest = ?1 WHERE hash = ?2", (name, code))?;
    Ok((found, made))
}

fn add_passkey(db: &Connection, person: &str, NewPasskey { name, key, label }: NewPasskey, waits: Millis, via: Option<Hash>) -> Result<Millis> {
    let at = now();
    // Two devices never make the same one, so this is somebody who wants to be taken for another person.
    if db.execute("INSERT OR IGNORE INTO passkeys (name, person, key, via, label, at, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", (name, person, key, via.map(kept), label, at, at + waits))? == 0 {
        return Err(err!("wrong_passkey", "This passkey is known here already.").status(403).next("Sign in with it."));
    }
    Ok(at + waits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::{add_person, explain_plan};

    fn people(dir: &std::path::Path) -> People {
        let p = People::open_or_mend(&dir.join("hub.db"), &dir.join("copy.db")).unwrap();
        _ = p.origin.set("https://hub.example".into());
        _ = p.front.set("0123456789abcdef0123456789abcdef".into());
        p
    }

    #[test]
    fn ways_in_leave_and_sign_out_cascade_through_via_passkeys_and_invitations() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let kim_pc = people.own("kim", None).unwrap();
        let kim_pc_hash = Hash::of(kim_pc.as_bytes());
        let site = people.begin("kim", "site", |_| false).unwrap();

        // Add a second computer, a browser, a passkey via the second computer, and an invitation via the second computer.
        let kim_pc2 = people.let_in_person("kim", Some(kept(kim_pc_hash)), "laptop").unwrap();
        let kim_pc2_hash = Hash::of(kim_pc2.as_bytes());
        let kim_browser = people.let_in_person("kim", Some(kept(kim_pc_hash)), &format!("{BROWSER}Mac")).unwrap();
        let kim_browser_hash = Hash::of(kim_browser.as_bytes());
        people.add_passkey("kim", NewPasskey { name: b"pk-new", key: b"key-new", label: "Phone" }, kim_pc2_hash).unwrap();
        let open_code = people.invite(&site, "kim", Some(kim_pc2_hash)).unwrap();
        let used_code = people.invite(&site, "kim", Some(kim_pc2_hash)).unwrap();
        people.accept(Some(&used_code), Guest::New("ben", None), None).unwrap();
        people.write(|db| add_person(db, "eve")).unwrap();

        assert_eq!(people.ways_in("kim").unwrap().len(), 6);

        // Browser leaves cleanly; other ways remain.
        people.leave("kim", kim_browser_hash).unwrap();
        assert!(people.who(&kim_browser).is_none());
        assert_eq!(people.ways_in("kim").unwrap().len(), 5);

        // Signing out from `kim_pc` revokes `kim_pc2`, its new passkey, and its open invitation, and reports `ben`.
        let out = people.sign_out("kim", kim_pc_hash).unwrap();
        assert_eq!(out.signed_out, 1);
        assert_eq!(out.left, 0);
        assert_eq!(out.came.len(), 1);
        assert_eq!(out.came[0].person, "ben");
        assert!(people.who(&kim_pc2).is_none());
        assert!(people.invitation(&open_code).is_err());
        assert!(people.passkeys_of("kim").unwrap().is_empty());
    }

    #[test]
    fn guests_auth_queries_use_indexes_without_full_scans() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let kim_pc = people.own("kim", None).unwrap();
        let via = kept(Hash::of(kim_pc.as_bytes()));
        let site = people.begin("kim", "site", |_| false).unwrap();
        people.add_passkey("kim", NewPasskey { name: b"pk-1", key: b"key-1", label: "Touch ID" }, Hash::of(kim_pc.as_bytes())).unwrap();
        people.invite(&site, "kim", Some(Hash::of(kim_pc.as_bytes()))).unwrap();

        people
            .read(|db| {
                let ways_in = explain_plan(
                    db,
                    "SELECT 0, id, label, at, at, NULL, NULL, NULL, 0 FROM tokens WHERE person = ?1 AND project IS NULL
                     UNION ALL SELECT 1, k.id, k.label, k.at, k.since, NULL, t.id, t.label, 0 FROM passkeys k LEFT JOIN tokens t ON t.hash = k.via WHERE k.person = ?1
                     UNION ALL SELECT 2, i.id, p.owner || '/' || p.name, i.at, i.until, i.guest, NULL, NULL,
                       EXISTS (SELECT 1 FROM members WHERE project = i.project AND person = i.guest) FROM invitations i JOIN projects p ON p.id = i.project AND p.gone IS NULL
                       WHERE i.inviter = ?1 AND (i.guest IS NOT NULL OR i.until > ?2)
                     ORDER BY 4 DESC, 1, 2 DESC",
                    ("kim", now()),
                );
                assert!(ways_in.contains("tokens_person_project"), "ways_in: {ways_in}");
                assert!(ways_in.contains("passkeys_person"), "ways_in: {ways_in}");
                assert!(ways_in.contains("invitations_inviter"), "ways_in: {ways_in}");
                assert!(!ways_in.contains("SCAN tokens"), "ways_in: {ways_in}");
                assert!(!ways_in.contains("SCAN passkeys"), "ways_in: {ways_in}");
                assert!(!ways_in.contains("SCAN invitations"), "ways_in: {ways_in}");

                let sign_out_computers = explain_plan(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL AND (?2 IS NULL OR via IN (?2, ?3))", ("kim", None::<Hash>, via));
                assert!(sign_out_computers.contains("tokens_person_project"), "sign_out computers: {sign_out_computers}");
                assert!(!sign_out_computers.contains("SCAN tokens"), "sign_out computers: {sign_out_computers}");

                let sign_out_left = explain_plan(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL", ("kim",));
                assert!(sign_out_left.contains("tokens_person_project"), "sign_out left: {sign_out_left}");
                assert!(!sign_out_left.contains("SCAN tokens"), "sign_out left: {sign_out_left}");

                let leave = explain_plan(db, "SELECT EXISTS (SELECT 1 FROM passkeys WHERE person = ?1) OR EXISTS (SELECT 1 FROM tokens WHERE person = ?1 AND project IS NULL AND hash <> ?2)", ("kim", via));
                assert!(leave.contains("passkeys_person"), "leave: {leave}");
                assert!(leave.contains("tokens_person_project"), "leave: {leave}");
                assert!(!leave.contains("SCAN tokens"), "leave: {leave}");
                assert!(!leave.contains("SCAN passkeys"), "leave: {leave}");

                let later_tokens = explain_plan(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL AND via IN (?2, ?3)", ("kim", via, via));
                assert!(later_tokens.contains("tokens_person_project"), "later tokens: {later_tokens}");
                assert!(!later_tokens.contains("SCAN tokens"), "later tokens: {later_tokens}");

                let lost_tokens = explain_plan(db, "SELECT hash FROM tokens WHERE via = ?1", (via,));
                assert!(lost_tokens.contains("tokens_via"), "lost tokens: {lost_tokens}");
                assert!(!lost_tokens.contains("SCAN tokens"), "lost tokens: {lost_tokens}");

                let lost_passkeys = explain_plan(db, &format!("SELECT id FROM passkeys WHERE via = ?1 AND NOT {}", sure()), (via,));
                assert!(lost_passkeys.contains("passkeys_via"), "lost passkeys: {lost_passkeys}");
                assert!(!lost_passkeys.contains("SCAN passkeys"), "lost passkeys: {lost_passkeys}");

                let take_away_del = explain_plan(db, "DELETE FROM invitations WHERE guest IS NULL AND via = ?1", (via,));
                assert!(take_away_del.contains("invitations_via"), "take_away delete: {take_away_del}");
                assert!(!take_away_del.contains("SCAN invitations"), "take_away delete: {take_away_del}");

                let take_away_sel = explain_plan(
                    db,
                    "SELECT i.id, i.guest, p.owner || '/' || p.name FROM invitations i JOIN projects p ON p.id = i.project
                     JOIN members m ON m.project = i.project AND m.person = i.guest WHERE i.via = ?1",
                    (via,),
                );
                assert!(take_away_sel.contains("invitations_via"), "take_away select: {take_away_sel}");
                assert!(!take_away_sel.contains("SCAN i"), "take_away select: {take_away_sel}");
                assert!(!take_away_sel.contains("SCAN invitations"), "take_away select: {take_away_sel}");
                Ok(())
            })
            .unwrap();
    }
}
