//! A review is work like any other: the reviewer gets the result in its directory, and what it
//! repairs there goes along. Nobody hears a verdict before the submission is decided, so reviewers
//! can't influence each other.

use crate::hub::{Caller, Ctx};
use crate::models::{self, Past, Ran};
use crate::project::{Tx, View};
use crate::rows::{Agent, Json, Landing, MADE_ON, Review as Given, Submission, TaskState, WorkState, Workspace};
use crate::show::edits;
use crate::{Topic, chat, checking, landing, merging, taken, talk, work};
use knujia_core::commands::{Review, Verdict};
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::objects::{Draft, Source, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Hash, Result, err, reply};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

fn all(view: &View, s: SubmissionId) -> Result<Vec<Given>> {
    view.all("WHERE submission = ?1 ORDER BY at", (s,))
}

/// Why an agent's word about a submission doesn't count.
enum Unfit {
    Author,
    /// Two names in one conversation are one author.
    SameTalk,
    /// Somebody is here who runs on another model than the author, and nobody can say that of this one.
    Model { mine: Ran, authors: Ran },
}

/// Who may judge a submission. Only this decides it, and what counts is the answer at the verdict:
/// when a review is opened, it is only given earlier. What the submission was made on is what its
/// author ran on from the beginning of the work until it was handed in, which nothing changes later.
struct Judges {
    author: String,
    session: String,
    began: Millis,
    made_on: Ran,
    /// Everybody who is here, except those in the author's conversation, who are the author.
    here: Vec<(String, Ran)>,
    author_is_here: bool,
    /// Whether one of them is another model than all of the author's.
    another_is_here: bool,
    /// Each model of the author that one of them could judge.
    each: Vec<Ran>,
    /// Whoever was the last to change something in it as a reviewer, and nobody else has seen it yet.
    unseen: Option<String>,
}

impl Judges {
    fn of(view: &View, s: &Submission) -> Result<Judges> {
        Judges::among(view, &here(view)?, s)
    }

    fn among(view: &View, team: &[(Agent, Past)], s: &Submission) -> Result<Judges> {
        // Somebody else may have taken the work over since.
        let began = view.value(
            "SELECT min(at) FROM (SELECT at FROM workspaces WHERE id = ?1 UNION ALL SELECT at FROM workspaces WHERE task = ?2 AND agent = ?3)",
            (s.workspace, s.task, &s.agent),
        )?;
        let began = began.unwrap_or(s.at);
        let session = view.agent(&s.agent)?.map(|a| a.session).unwrap_or_default();
        let others = team.iter().filter(|(a, _)| a.name != s.agent && (session.is_empty() || a.session != session));
        let here: Vec<(String, Ran)> = others.map(|(a, past)| (a.name.clone(), past.between(began, Millis::MAX))).collect();
        // Anybody can write any name into a commit.
        let author_is_here = !s.detail.contains_key("origin") && team.iter().any(|(a, _)| a.name == s.agent);
        let made_on = models::between(view, &s.agent, began, s.at)?;
        let is_here = |one: &Ran| here.iter().any(|(_, ran)| differ(ran, one));
        let (another_is_here, each) = (is_here(&made_on), made_on.each().filter(is_here).collect());
        Ok(Judges { author: s.agent.clone(), session, began, made_on, here, author_is_here, another_is_here, each, unseen: unseen(view, s)? })
    }

    fn unfit(&self, view: &View, who: &Caller) -> Result<Option<Unfit>> {
        let me = view.agent(&who.name)?;
        if me.as_ref().is_some_and(|me| me.person) {
            return Ok(None);
        }
        if who.name == self.author {
            // What a reviewer has added isn't their own.
            return Ok(self.unseen.is_none().then_some(Unfit::Author));
        }
        if me.is_some_and(|me| !me.session.is_empty() && me.session == self.session) {
            return Ok(Some(Unfit::SameTalk));
        }
        let mine = models::since(view, who, self.began)?;
        Ok((!self.can_judge(&mine)).then(|| Unfit::Model { mine, authors: self.made_on.clone() }))
    }

    /// Another model finds other mistakes. A team of one model still has to be able to land, so only
    /// what somebody here is can be asked for.
    fn can_judge(&self, mine: &Ran) -> bool {
        if self.another_is_here {
            return differ(mine, &self.made_on);
        }
        // Whoever names many models must not get rid of everybody that way: each still needs another one.
        self.each.is_empty() || self.each.iter().any(|one| differ(mine, one))
    }

    /// Those of the author's models that none of these reviewers could judge. Whoever was let in when nobody could has
    /// judged them all.
    fn unjudged(&self, reviewers: &[Ran]) -> Vec<Ran> {
        if self.made_on.on.len() < 2 || reviewers.iter().any(|r| !self.made_on.each().any(|one| differ(r, &one))) {
            return vec![];
        }
        self.each.iter().filter(|one| !reviewers.iter().any(|r| differ(r, one))).cloned().collect()
    }
}

/// The agents who are here.
fn here(view: &View) -> Result<Vec<(Agent, Past)>> {
    let mut team = vec![];
    for a in view.all::<Agent>("WHERE NOT person", ())? {
        if view.project.is_here(&a.name) {
            let past = Past::of(view, &a.name)?;
            team.push((a, past));
        }
    }
    Ok(team)
}

/// Every line that lands was seen by somebody who hasn't written it. So whoever adds something in a
/// review is one of the authors from then on, and their yes is only for the rest. What was said before
/// that doesn't count any more, so any other yes is for what they have added too.
fn unseen(view: &View, s: &Submission) -> Result<Option<String>> {
    let Some(by) = s.detail.get(ADDED).and_then(|all| all.as_array()?.last()?.get("by")?.as_str()) else { return Ok(None) };
    let session = |name: &str| Ok::<_, Error>(view.agent(name)?.map(|a| a.session).unwrap_or_default());
    let theirs = session(by)?;
    for r in all(view, s.id)?.iter().filter(|r| r.verdict == Verdict::Approve && r.agent != by) {
        if theirs.is_empty() || session(&r.agent)? != theirs {
            return Ok(None);
        }
    }
    Ok(Some(by.into()))
}

/// Which reviewers have changed what in it, in the order they did.
pub const ADDED: &str = "changed_in_review";

fn differ(who: &Ran, author: &Ran) -> bool {
    who.differs(author) == Some(true)
}

impl Unfit {
    fn error(self, id: SubmissionId, who: &Caller, author: &str) -> Error {
        let cannot = |why: String| err!("cannot_review", "You can't review {id}. {why}").status(403);
        let wants = "this project wants another model than the author's, and one is here";
        let error = match self {
            Unfit::Author => return cannot("It is your own work.".into()).next("Call start for the next thing.").next(format!("To take it out of the line: undo {id}.")),
            Unfit::SameTalk => cannot(format!("{author} has made it in the conversation that you are in, so it is your own work.")),
            Unfit::Model { mine, .. } if mine.on.is_empty() => {
                return cannot(format!("Nobody knows which model you run on, and {wants}."))
                    .next(format!("Say it once, in a shell: knujia --as {} --model <its full name> start {id}", who.name))
                    .next("Or call start for the next thing.");
            }
            Unfit::Model { authors, .. } if authors.on.is_empty() => cannot(format!("Nobody knows which model {author} runs on, so it may be yours, and {wants}.")),
            Unfit::Model { mine, authors } => cannot(format!("Since the work on it began, you have run on {}, {author} on {}, and {wants}.", some(mine.on, 3), some(authors.on, 3))),
        };
        error.next("Call start for the next thing.").next(format!("If it must not land: review --verdict changes --what {id} --text <why>."))
    }
}

/// How many approvals it needs. Whoever makes the checks weaker needs one in any project, if there
/// is anybody who could give it.
fn wanted(view: &View, s: &Submission, judges: &Judges) -> usize {
    let wanted = view.project.policy().approvals as usize;
    if wanted > 0 || !s.detail.contains_key(WEAKER) {
        return wanted;
    }
    judges.here.iter().any(|(_, ran)| judges.can_judge(ran)) as usize
}

/// Whether it has all the approvals that it needs. The word of a person is enough.
pub fn approved(view: &View, s: &Submission) -> Result<bool> {
    Ok(needs_none(view, s)? || approved_by(view, s, &Judges::of(view, s)?)?)
}

fn needs_none(view: &View, s: &Submission) -> Result<bool> {
    Ok(view.project.policy().approvals == 0 && !s.detail.contains_key(WEAKER) || by_person(view, s)?)
}

fn approved_by(view: &View, s: &Submission, judges: &Judges) -> Result<bool> {
    let wanted = wanted(view, s, judges);
    let Some(given) = approvals(view, s, judges)? else { return Ok(true) };
    // Where only weaker checks need a yes, nobody waits for somebody who isn't there.
    let is_seen = |by: &String| {
        let others = judges.here.iter().any(|(name, ran)| name != by && view.project.is_here(name) && judges.can_judge(ran));
        view.project.policy().approvals == 0 && !judges.author_is_here && !others
    };
    Ok(wanted == 0 || given.len() >= wanted && judges.unjudged(&given).is_empty() && judges.unseen.as_ref().is_none_or(is_seen))
}

/// Whether only the author's yes to what a reviewer has changed is missing. As long as it needs another
/// review anyway, that one is for all of it.
fn is_for_author(view: &View, s: &Submission, judges: &Judges) -> Result<bool> {
    let wanted = wanted(view, s, judges);
    Ok(judges.unseen.is_some() && judges.author_is_here && approvals(view, s, judges)?.is_none_or(|given| given.len() >= wanted))
}

/// What those who approve ran on, up to their verdict. `None` if a person is among them. Whoever gave
/// one was allowed to, and that stays so whoever joins the team later.
fn approvals(view: &View, s: &Submission, judges: &Judges) -> Result<Option<Vec<Ran>>> {
    let mut given = vec![];
    for r in all(view, s.id)?.iter().filter(|r| r.verdict == Verdict::Approve) {
        if is_person(view, &r.agent)? {
            return Ok(None);
        }
        // Hers is only for what others have added.
        if r.agent != s.agent {
            given.push(models::between(view, &r.agent, judges.began, r.at)?);
        }
    }
    Ok(Some(given))
}

/// Anybody can write any name into a commit.
fn by_person(view: &View, s: &Submission) -> Result<bool> {
    Ok(!s.detail.contains_key("origin") && is_person(view, &s.agent)?)
}

fn is_person(view: &View, name: &str) -> Result<bool> {
    Ok(view.agent(name)?.is_some_and(|a| a.person))
}

/// The oldest submission that waits for a review which this agent may give.
pub fn next(view: &View, who: &Caller) -> Result<Option<SubmissionId>> {
    let mut team = None;
    for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        if needs_none(view, &s)? || all(view, s.id)?.iter().any(|r| r.agent == who.name) {
            continue;
        }
        let team = match &mut team {
            Some(team) => team,
            none => none.insert(here(view)?),
        };
        let judges = Judges::among(view, team, &s)?;
        if judges.unfit(view, who)?.is_some() || approved_by(view, &s, &judges)? {
            continue;
        }
        let mut reviewers = approvals(view, &s, &judges)?.unwrap_or_default();
        let mut unseen = judges.unseen.is_some();
        // Whoever has gone silent, or does something else, isn't at it any more.
        for name in view.column::<String>("SELECT agent FROM workspaces WHERE review = ?1 AND id IN (SELECT workspace FROM agents)", (s.id,))? {
            unseen &= judges.unseen.as_ref() == Some(&name);
            if name != s.agent {
                reviewers.push(models::between(view, &name, judges.began, Millis::MAX)?);
            }
        }
        if who.name == s.agent {
            if unseen && is_for_author(view, &s, &judges)? {
                return Ok(Some(s.id));
            }
            continue;
        }
        if unseen && !judges.author_is_here {
            return Ok(Some(s.id));
        }
        let mine = models::since(view, who, judges.began)?;
        if reviewers.len() < wanted(view, &s, &judges) || judges.unjudged(&reviewers).iter().any(|one| differ(&mine, one)) {
            return Ok(Some(s.id));
        }
    }
    Ok(None)
}

/// What a reviewer looks at. Others go on meanwhile: the step before it lands, somebody else repairs
/// something, the checks find something out.
#[derive(Default, Serialize, Deserialize)]
struct Seen {
    /// The submission goes from this snapshot to that one, and its result stands on the third: trunk
    /// with the steps before it.
    snapshots: Option<[Hash; 3]>,
    /// What it takes away from the checks.
    weaker: Value,
}

impl Seen {
    /// A yes is for what somebody has seen, so nothing if there is more to see by now.
    fn of(self, s: &Submission) -> Option<[Hash; 3]> {
        let is_known = s.detail.get(WEAKER).is_none_or(|now| *now == self.weaker);
        self.snapshots.filter(|[from, to, _]| is_known && [*from, *to] == [s.base_tree, s.tree])
    }
}

/// Nothing, if an older hub has opened it.
fn seen(view: &View, w: &Workspace) -> Result<Seen> {
    let seen: Option<Option<Json<Seen>>> = view.value("SELECT seen FROM workspaces WHERE id = ?1", (w.id,))?;
    Ok(seen.flatten().unwrap_or_default().0)
}

fn sees(tx: &Tx, w: &Workspace, seen: Seen) -> Result<()> {
    tx.run("UPDATE workspaces SET seen = ?1 WHERE id = ?2", (Json(seen), w.id)).map(drop)
}

/// Gives an agent a workspace that holds the result of a submission, merged with trunk.
pub fn open(tx: &Tx, who: &Caller, id: SubmissionId) -> Result<Workspace> {
    let s = tx.submission(id)?;
    if s.state != Landing::Open {
        return Err(err!("over", "{id} doesn't wait for a review: it is {}.", s.state).status(409).next("Call start for the next thing."));
    }
    if let Some(unfit) = Judges::of(tx, &s)?.unfit(tx, who)? {
        return Err(unfit.error(id, who, &s.agent));
    }
    if let Some(w) = tx.first("WHERE review = ?1 AND agent = ?2 AND state = 'active'", (id, &who.name))? {
        return Ok(w);
    }
    let mut draft = Draft::new(&**tx);
    let head = tx.head()?;
    let result = result(tx, &mut draft, &s, head.tree)?;
    let mut w = Workspace { review: Some(id), ..work::blank(tx, &who.name)? };
    let mut before = s.base_tree;
    if let Some((on, tree)) = result {
        tx.put(&tx.pack(draft.new)?)?;
        (before, w.base_tree, w.tree) = (on, tree, tree);
    } else {
        // The line will notice in a moment. Until then its own state is good enough.
        (w.base, w.base_tree, w.tree) = (s.base, s.tree, s.tree);
    }
    work::open(tx, &mut w)?;
    sees(tx, &w, Seen { snapshots: Some([s.base_tree, s.tree, before]), weaker: s.detail.get(WEAKER).cloned().unwrap_or_default() })?;
    tx.event("reviewing", &who.name, id, &s.summary)?;
    Ok(w)
}

/// What a submission makes of trunk, and what it stands on there: the steps before it land first.
/// `None` if that collides.
fn result(view: &View, draft: &mut Draft, s: &Submission, trunk: Hash) -> Result<Option<(Hash, Hash)>> {
    let author = view.workspace(s.workspace)?;
    let Some(before) = landing::with_steps(view, draft, &author, s.id, trunk, |step| [step.base_tree, step.tree])? else { return Ok(None) };
    let from = taken::basis_of(view, draft, s, s.base_tree)?;
    let (tree, merged) = merging::merge(view, draft, &author, from, s.tree, before)?;
    Ok(merged.conflicts.is_empty().then_some((before, tree)))
}

// --- Work that makes the checks weaker ---

/// Where a submission has what it takes away from the checks.
pub const WEAKER: &str = "weaker";

/// Finds out what a submission takes away from the checks, and keeps that with it. A person may do
/// that.
pub fn note_weaker(tx: &Tx, s: &mut Submission) -> Result<()> {
    let known = s.detail.shift_remove(WEAKER);
    if !by_person(tx, s)? {
        let mut draft = Draft::new(&**tx);
        // What is taken back takes its tests along. What somebody did by hand after that doesn't.
        let before = match s.undoes {
            None => s.base_tree,
            Some(id) => {
                let (undone, kept) = (tx.get_change(id)?, tx.get_change(ChangeId(id.0 - 1))?);
                merging::merge(tx, &mut draft, &tx.workspace(s.workspace)?, undone.tree, kept.tree, s.base_tree)?.0
            }
        };
        let found = weaker(tx, &draft, before, s.tree)?;
        if !found.is_empty() {
            s.detail.insert(WEAKER.into(), found.into_iter().take(20).collect());
        }
    }
    if known.as_ref() != s.detail.get(WEAKER) {
        tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (&s.detail, s.id))?;
    }
    Ok(())
}

fn weaker(view: &View, source: &dyn Source, before: Hash, after: Hash) -> Result<Vec<String>> {
    let changed: Vec<String> = diff_trees(source, before, after)?.into_iter().map(|d| d.path).collect();
    let policy = view.project.policy();
    let checks: Vec<&str> = policy.checks.iter().map(|c| &*c.run).collect();
    knujia_code::weaker(&checks, &changed.iter().map(|p| &**p).collect::<Vec<_>>(), &|path| read(source, before, path), &|path| read(source, after, path))
}

pub fn read(source: &dyn Source, tree: Hash, path: &str) -> Result<Option<Vec<u8>>> {
    match find(source, tree, path)? {
        Some(file) if source.size(file.hash)? <= knujia_code::MAX_TEXT as u64 => Ok(Some(source.blob(file.hash)?.to_vec())),
        _ => Ok(None),
    }
}

/// Whether somebody still has to hear that fewer tests ran on this.
pub fn is_new(view: &View, s: &Submission, fewer: &[String]) -> Result<bool> {
    Ok(!fewer.is_empty() && !knows_fewer(s) && !by_person(view, s)?)
}

/// Whether an agent has repaired something in it as a reviewer.
pub fn is_repaired(view: &View, s: &Submission) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM workspaces w JOIN agents a ON a.name = w.agent WHERE w.review = ?1 AND w.joined AND NOT a.person LIMIT 1", (s.id,))?.is_some())
}

/// Whether it was noted that fewer tests ran.
pub fn knows_fewer(s: &Submission) -> bool {
    let all = s.detail.get(WEAKER).and_then(|w| w.as_array());
    all.is_some_and(|all| all.iter().any(|l| l.as_str().is_some_and(|l| l.starts_with("The check "))))
}

/// The checks have passed and ran fewer tests. Whoever said yes before didn't know that.
pub fn note_fewer(tx: &Tx, s: &mut Submission, fewer: &[String]) -> Result<()> {
    let mut all: Vec<Value> = s.detail.get(WEAKER).and_then(|w| w.as_array()).cloned().unwrap_or_default();
    all.extend(fewer.iter().cloned().map(Value::from));
    s.detail.insert(WEAKER.into(), all.into());
    tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (&s.detail, s.id))?;
    tx.run("DELETE FROM reviews WHERE submission = ?1", (s.id,))?;
    if !approved(tx, s)? {
        talk::update(tx, &[&s.agent], s.id, &format!("{} waits for a review: {}.", s.id, some(fewer, 3)), s.task)?;
    }
    tx.ring(Topic::Landing);
    Ok(())
}

// --- What a reviewer gets to read ---

/// Everything about the submission that somebody is on, except for what the files themselves say:
/// they are in the directory.
pub fn describe(view: &View, w: &Workspace, id: SubmissionId) -> Result<Reply> {
    let s = view.submission(id)?;
    let trunk = view.get_change(w.base)?.tree;
    let files: Vec<String> = diff_trees(view, s.base_tree, s.tree)?.into_iter().map(|d| d.path).collect();
    let task = s.task.map(|id| view.task(id)).transpose()?;
    // Whoever looks a second time only needs what is new since the first. What others have landed
    // meanwhile isn't.
    let earlier: Option<Submission> = view.first(
        "JOIN reviews r ON r.submission = submissions.id WHERE submissions.workspace = ?1 AND submissions.id < ?2 AND submissions.state NOT IN ('open', 'landed') AND r.agent = ?3
         ORDER BY submissions.id DESC LIMIT 1",
        (s.workspace, s.id, &w.agent),
    )?;
    let mine = earlier.as_ref().map(|e| all(view, e.id)).transpose()?.and_then(|all| all.into_iter().find(|r| r.agent == w.agent));
    let before = earlier.as_ref().map_or(Ok(vec![]), |e| diff_trees(view, e.base_tree, e.tree))?;
    let theirs: HashSet<&str> = files.iter().map(String::as_str).chain(before.iter().map(|d| &*d.path)).collect();
    let edits = edits::between(view, earlier.map_or(s.base_tree, |e| e.tree), s.tree, |path| theirs.contains(path))?;
    let mut changed = edits::in_words(view, &edits[..edits.len().min(FILES)])?;
    if edits.len() > FILES {
        changed.push(format!("and {} more files", edits.len() - FILES));
    }
    let known = checking::results(view, trunk, w.base_tree)?;
    let checks: Vec<String> = known.get("checks").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|c| {
        Some(format!("{} {}", c.get("name")?.as_str()?, if c.get("failed").is_some() { "failed" } else { "passed" }))
    }).collect();
    let undone = s.undoes.map(|id| view.get_change(id)).transpose()?;
    let read = format!("Diff: show {} --path .", s.id);
    Ok(reply! {
        "review": format!("{} by {}: {}", s.id, s.agent, s.summary),
        "stands_on": landing::stands_on(view, &s)?.map(|before| format!("{before}, lands first (also in your dir, reviewed separately).")),
        "checked_differently": s.detail.get(WEAKER),
        "changed_in_review": s.detail.get(ADDED),
        // A "task" would be the reader's own.
        "for": task.as_ref().map(|t| format!("{} {}", t.id, t.title)),
        "spec": task.as_ref().map(|t| &t.spec),
        "why": &s.why,
        "ruled_out": &s.ruled_out,
        "takes_back": undone.map(|c| format!("{} by {}: {}. {}", c.id, c.agent, c.summary, short(&c.why, 200))),
        "your_last_review": mine.map(|r| format!("{}: {}", r.verdict, r.text)),
        "changed": changed,
        "checks": some(checks, 20),
        "known_here": chat::about_paths(view, &files, &w.agent)?,
        "you_repaired": some(work::edited(view, w)?, 20),
        "next": if s.detail.contains_key(WEAKER) {
            format!("Weakens checks (see checked_differently): approve only if nothing is lost or requested; else restore it. {read}")
        } else {
            format!("Test and try to break it in your dir (repair what you can), then call review. {read}")
        },
    })
}

/// How many files a reviewer reads about before it opens them.
const FILES: usize = 60;

/// The verdicts that somebody may see. Whoever could still give one only learns that there are some.
pub fn visible(view: &View, who: &Caller, s: &Submission) -> Result<Vec<String>> {
    let all = all(view, s.id)?;
    let own = all.iter().any(|r| r.agent == who.name);
    if s.state == Landing::Open && !own && !who.person && !all.is_empty() {
        return Ok(vec![format!("{} given. What they say is hidden until {} is decided.", all.len(), s.id)]);
    }
    Ok(all.iter().map(line).collect())
}

fn line(r: &Given) -> String {
    let repaired = if r.repaired.is_empty() { String::new() } else { format!(" (repaired {})", some(&*r.repaired, 5)) };
    let word = if r.verdict == Verdict::Approve { "approves" } else { "wants changes" };
    format!("{} {word}{repaired}: {}", r.agent, r.text)
}

/// The reviews of a submission, for the change that it becomes.
pub fn given(view: &View, s: &Submission) -> Result<Vec<Reply>> {
    Ok(all(view, s.id)?.into_iter().map(|r| reply! { "by": r.agent, "model": r.model, "text": r.text, "repaired": &*r.repaired }).collect())
}

/// What the reviewers said about what has landed. Of a long yes only its beginning.
pub fn words(view: &View, s: SubmissionId) -> Result<Vec<String>> {
    let brief = |r: &Given| {
        let line = line(r);
        if r.verdict == Verdict::Approve && line.chars().nth(180).is_some() { format!("{} (all of it: show {s})", short(&line, 180)) } else { line }
    };
    Ok(all(view, s)?.iter().map(brief).collect())
}

// --- The verdict ---

pub fn review(ctx: &Ctx, a: &Review) -> Result<Reply> {
    let text = a.text.trim();
    ctx.commit(|tx| {
        let (w, id) = match work::current(tx, &ctx.who.name)?.map(|w| (w.review, w)) {
            Some((Some(id), w)) if a.what.is_none_or(|what| what == id) => (w, id),
            _ if let Some(s) = asked(tx, &ctx.who.name)?.filter(|s| a.what.is_none_or(|id| id == s.id)) => return second_yes(tx, ctx.who, a.verdict, text, &s),
            _ if let Some(id) = a.what => return unopened(tx, ctx.who, a.verdict, text, &tx.submission(id)?),
            _ if let Some(s) = decided_without(tx, &ctx.who.name)? => {
                return Err(err!("not_reviewing", "{} is {} by now, so it needs no review any more.", s.id, s.state).status(409).next("Call start for the next thing."));
            }
            _ => return Err(err!("not_reviewing", "You are on no review.").status(409).next("start <submission> begins a certain one. Or call start for the best next thing.")),
        };
        let s = tx.submission(id)?;
        merging::check_settled(tx, &w)?;
        let seen = seen(tx, &w)?;
        let repaired = work::edited(tx, &w)?;
        if a.verdict == Verdict::Approve {
            // Since it was opened, either of the two may have named another model.
            if let Some(unfit) = Judges::of(tx, &s)?.unfit(tx, ctx.who)? {
                let error = unfit.error(id, ctx.who, &s.agent);
                let repair = if repaired.is_empty() { String::new() } else { goes_back(tx, &s, &w)? };
                work::close(tx, &w, WorkState::Closed)?;
                return Ok(reply! { "not_given": &error.message, "your_repair": repair, "next": &error.next });
            }
            let Some([_, _, before]) = seen.of(&s) else { return look_again(tx, ctx.who, &s, &w) };
            if !repaired.is_empty() {
                check_repair(tx, ctx.who, &s, &w)?;
                join(tx, &s, &w, before)?;
            }
        }
        give(tx, ctx.who, id, a.verdict, text, &repaired)?;
        tx.ring(Topic::Landing);
        work::close(tx, &w, WorkState::Closed)?;
        if a.verdict == Verdict::Changes {
            let proposed = !repaired.is_empty() && propose(tx, &s, &w)?;
            let detail = reply! {
                "by": &ctx.who.name,
                "text": text,
                "proposal": if proposed { some(&repaired, 10) } else { String::new() },
                "see": (!proposed && !repaired.is_empty()).then(|| format!("What they would change doesn't fit to your files as they are now: show {}.", w.id)),
            };
            landing::give_back(tx, &s, Landing::Changes, detail)?;
            return Ok(reply! { "now": format!("{} gets it back, with your words{}.", s.agent, if proposed { " and your changes" } else { "" }) });
        }
        let s = tx.submission(id)?;
        if !repaired.is_empty() && is_for_author(tx, &s, &Judges::of(tx, &s)?)? && !approved(tx, &s)? {
            let edits = edits::in_words(&**tx, &edits::between(tx, w.base_tree, w.tree, |_| true)?)?;
            let text = format!(
                "{} approves {} \"{}\" and has changed something in it, which lands in your name: {}. Look at it with show {} --path . and say so: review --verdict approve --text <words>. With --verdict changes you get it back.",
                ctx.who.name, s.id, short(&s.summary, 80), some(edits, 10), w.id
            );
            talk::update(tx, &[&s.agent], s.id, &text, s.task)?;
        }
        Ok(reply! { "now": what_now(tx, &s)? })
    })
}

fn give(tx: &Tx, who: &Caller, id: SubmissionId, verdict: Verdict, text: &str, repaired: &[String]) -> Result<()> {
    tx.run(
        "INSERT OR REPLACE INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (id, &who.name, &who.model, verdict, text, Json(repaired), now()),
    )?;
    // What they think stays hidden until it is decided.
    tx.event("reviewed", &who.name, id, "")
}

/// Whoever sees a mistake can hold it up, whatever they run on, and needn't take it into their directory
/// first. A yes is for what somebody has seen.
fn unopened(tx: &Tx, who: &Caller, verdict: Verdict, text: &str, s: &Submission) -> Result<Reply> {
    let id = s.id;
    if let Some(change) = s.change {
        return Err(err!("over", "{id} has landed as {change}.").status(409).next(format!("To take that back: undo {change} --why <why>.")));
    }
    if verdict == Verdict::Approve && all(tx, id)?.iter().any(|r| r.agent == who.name && r.verdict == Verdict::Changes) && s.state == Landing::Changes {
        return after_all(tx, who, text, s);
    }
    if s.state != Landing::Open {
        return Err(err!("over", "{id} isn't in line any more: it is {}.", s.state).status(409));
    }
    if s.agent == who.name {
        return Err(err!("cannot_review", "{id} is your own work.").status(403).next(format!("undo {id} takes it out of the line.")));
    }
    if verdict == Verdict::Approve {
        return Err(err!("not_reviewing", "You haven't seen {id} yet.").status(409).next(format!("start {id} gives it to you.")));
    }
    give(tx, who, id, verdict, text, &[])?;
    landing::give_back(tx, s, Landing::Changes, reply! { "by": &who.name, "text": text })?;
    Ok(reply! { "now": format!("{} gets it back, with your words.", s.agent) })
}

/// The first word needn't be the last: whoever wanted changes says yes after all, and it goes on where it
/// stood in the line. Their yes counts like any other. But only as long as it is all that its author has:
/// what they have done since, or what it stood on, would be left behind.
fn after_all(tx: &Tx, who: &Caller, text: &str, s: &Submission) -> Result<Reply> {
    let id = s.id;
    let is_last = landing::last(tx, s.workspace)?.is_some_and(|last| last.id == id);
    let mut detail = s.detail.0.clone();
    ["by", "text", "proposal", "see", "also_back"].iter().for_each(|key| _ = detail.shift_remove(*key));
    tx.run("UPDATE submissions SET state = 'open', detail = ?1, updated = ?2 WHERE id = ?3", (Json(&detail), now(), id))?;
    let w = tx.workspace(s.workspace)?;
    if !is_last || w.state != WorkState::Active || landing::handed(tx, &mut Draft::new(&**tx), &w)? != Some(w.tree) {
        let task = s.task.map(|id| tx.task(id)).transpose()?;
        let on_it = task.and_then(|task| task.agent.map(|agent| format!("{agent} has gone on with {} since", task.id)));
        return Err(err!("over", "{id} can't land as it is any more: {}.", on_it.unwrap_or("nobody is on it".into())).status(409).next("Call start for the next thing."));
    }
    tx.run("DELETE FROM reviews WHERE submission = ?1 AND agent = ?2", (id, &who.name))?;
    let s = tx.submission(id)?;
    let has_seen = tx.first::<Workspace>("WHERE review = ?1 AND agent = ?2 ORDER BY id DESC LIMIT 1", (id, &who.name))?.map(|w| seen(tx, &w)).transpose()?;
    let has_seen = has_seen.and_then(|seen| seen.of(&s)).is_some();
    let is_fit = Judges::of(tx, &s)?.unfit(tx, who)?.is_none();
    if is_fit && has_seen {
        give(tx, who, id, Verdict::Approve, text, &[])?;
    }
    talk::update(tx, &[&s.agent], id, &format!("{id} \"{}\" is in line again, where it was. {}: {text}", short(&s.summary, 80), who.name), s.task)?;
    tx.ring(Topic::Landing);
    let missing = match approved(tx, &s)? {
        false if !is_fit => " For a yes it needs another model than the author's.".into(),
        false if !has_seen => format!(" For your yes you have to see it: start {id}."),
        _ => String::new(),
    };
    Ok(reply! { "now": format!("{id} is in line again. {}{missing}", what_now(tx, &s)?) })
}

fn what_now(view: &View, s: &Submission) -> Result<String> {
    if approved(view, s)? {
        return Ok("It goes on to trunk.".into());
    }
    Ok(if is_for_author(view, s, &Judges::of(view, s)?)? { format!("{} has to see what was changed in it.", s.agent) } else { "It needs another review.".into() })
}

/// Work of this agent in which a reviewer has changed something, as it was told.
fn asked(view: &View, who: &str) -> Result<Option<Submission>> {
    for s in view.all::<Submission>("WHERE agent = ?1 AND state = 'open' AND json_extract(detail, '$.changed_in_review') IS NOT NULL ORDER BY id", (who,))? {
        // A yes is only for what somebody knows of. Whatever is newer comes with this answer.
        let has_heard = view.value::<bool>(
            "SELECT ifnull(r.read, r.given) IS NOT NULL FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND m.sender = '' AND m.target = ?2 ORDER BY m.id DESC LIMIT 1",
            (who, s.id.to_string()),
        )?;
        if has_heard == Some(true) && !s.detail.contains_key("origin") && unseen(view, &s)?.is_some() {
            return Ok(Some(s));
        }
    }
    Ok(None)
}

/// Whoever has made it says what they think of the changes, without a review of their own work.
fn second_yes(tx: &Tx, who: &Caller, verdict: Verdict, text: &str, s: &Submission) -> Result<Reply> {
    if verdict == Verdict::Changes {
        landing::give_back(tx, s, Landing::Changes, reply! { "by": &who.name, "text": text })?;
        return Ok(reply! { "now": format!("{} is yours again.", s.id) });
    }
    give(tx, who, s.id, verdict, text, &[])?;
    tx.ring(Topic::Landing);
    Ok(reply! { "now": what_now(tx, s)? })
}

/// It isn't what this reviewer has opened any more: somebody else has repaired something, or the checks
/// have found something out. So it is opened once more as it is now, with their own repair in it.
fn look_again(tx: &Tx, who: &Caller, s: &Submission, w: &Workspace) -> Result<Reply> {
    let weaker_now = s.detail.get(WEAKER);
    work::close(tx, w, WorkState::Closed)?;
    let mut now = open(tx, who, s.id)?;
    let mut draft = Draft::new(&**tx);
    let (tree, merged) = merging::merge(tx, &mut draft, w, w.base_tree, w.tree, now.tree)?;
    let fits = merged.conflicts.is_empty();
    if !fits {
        hand_over(tx, s, w)?;
    } else if tree != now.tree {
        tx.put(&tx.pack(draft.new)?)?;
        let before = now.clone();
        now.tree = tree;
        work::store(tx, Some(&before), &mut now, "", true)?;
    }
    work::go_to(tx, &mut now)?;
    let others: Vec<String> = all(tx, s.id)?.into_iter().filter(|r| r.agent != who.name).flat_map(|r| r.repaired.0).collect();
    Ok(reply! {
        "not_given": format!("{} isn't what you have opened any more. Your directory has it as it is now.", s.id),
        "repaired_since": some(&others, 20),
        "checked_differently": weaker_now,
        "your_repair": (!fits).then(|| format!("It doesn't fit to that any more, so {} gets it as a proposal.", s.agent)),
        "next": if weaker_now.is_none() { "Look at what is new, and call review again." } else { "It changes what keeps mistakes out. Say yes only if nothing is lost, or if the task asks for that. Call review again." },
    })
}

/// Nobody would look at a repair any more: whoever repairs also says yes. So it can't make the checks
/// weaker, unless it is a person's.
fn check_repair(tx: &Tx, who: &Caller, s: &Submission, w: &Workspace) -> Result<()> {
    if who.person {
        return Ok(());
    }
    let mine = weaker(tx, &**tx, w.base_tree, w.tree)?;
    let still = weaker(tx, &**tx, s.base_tree, w.tree)?;
    let file = |line: &str| line.split([':', ',']).next().unwrap_or_default().to_string();
    match mine.iter().find(|m| still.iter().any(|s| file(s) == file(m))) {
        Some(less) => Err(err!("weaker", "What you changed takes away something that keeps mistakes out: {less}.").status(409).next("Put it back. Or, if it should go, call review --verdict changes: its author gets your files, and somebody else looks at them.")),
        None => Ok(()),
    }
}

/// What an agent was reviewing last, if that was decided before it has said anything.
fn decided_without(view: &View, who: &str) -> Result<Option<Submission>> {
    let last: Option<Workspace> = view.first("WHERE agent = ?1 AND review IS NOT NULL ORDER BY id DESC LIMIT 1", (who,))?;
    let Some(s) = last.and_then(|w| w.review).map(|id| view.submission(id)).transpose()? else { return Ok(None) };
    let has_said = all(view, s.id)?.iter().any(|r| r.agent == who);
    Ok((s.state != Landing::Open && !has_said).then_some(s))
}

/// What a reviewer has repaired becomes part of the submission, which stands on the snapshot that
/// they had in front of them from now on. Whoever said yes before has seen something else.
fn join(tx: &Tx, s: &Submission, w: &Workspace, before: Hash) -> Result<()> {
    let mut detail = s.detail.clone();
    detail.entry(MADE_ON).or_insert_with(|| s.base_tree.to_string().into());
    if !is_person(tx, &w.agent)? {
        let edits = edits::in_words(&**tx, &edits::between(tx, w.base_tree, w.tree, |_| true)?)?;
        let mut added = detail.get(ADDED).and_then(|all| all.as_array()).cloned().unwrap_or_default();
        added.push(serde_json::to_value(reply! { "by": &w.agent, "edits": &edits[..edits.len().min(FILES)] })?);
        detail.insert(ADDED.into(), added.into());
    }
    tx.run("UPDATE submissions SET base = ?1, base_tree = ?2, tree = ?3, detail = ?4, updated = ?5 WHERE id = ?6", (w.base, before, w.tree, detail, now(), s.id))?;
    tx.run("UPDATE workspaces SET joined = 1 WHERE id = ?1", (w.id,))?;
    tx.run("DELETE FROM reviews WHERE submission = ?1", (s.id,))?;
    note_weaker(tx, &mut tx.submission(s.id)?)
}

/// Puts what a reviewer would change into the work it is about, and whoever is on that can undo it. `false` if that
/// has moved on, or doesn't go together with it.
fn propose(tx: &Tx, s: &Submission, from: &Workspace) -> Result<bool> {
    let before = tx.workspace(s.workspace)?;
    // What was given back to the team goes on, and what was cancelled doesn't.
    let goes_on = before.state == WorkState::Active || before.task.map(|id| tx.task(id)).transpose()?.is_some_and(|task| task.state != TaskState::Cancelled);
    if !goes_on || before.conflicts.iter().any(|c| c.marked) {
        return Ok(false);
    }
    let mut draft = Draft::new(&**tx);
    let (tree, merged) = merging::merge(tx, &mut draft, &before, from.base_tree, before.tree, from.tree)?;
    if !merged.conflicts.is_empty() {
        return Ok(false);
    }
    tx.put(&tx.pack(draft.new)?)?;
    // What is there now is a place to come back to.
    tx.run("UPDATE checkpoints SET by_hand = 1, note = ?1 WHERE id = ?2", (format!("before the proposal of {}", from.agent), before.checkpoint))?;
    let mut w = Workspace { tree, ..before.clone() };
    work::store(tx, Some(&before), &mut w, &format!("with the proposal of {}", from.agent), true)?;
    Ok(true)
}

/// The author gets what a reviewer has repaired, and hears of it. `false` if that isn't possible.
fn hand_over(tx: &Tx, s: &Submission, from: &Workspace) -> Result<bool> {
    let fits = propose(tx, s, from)?;
    let text = match fits {
        true => format!("What {} has repaired in {} is in your files now: {}. With undo you get rid of it.", from.agent, s.id, some(work::edited(tx, from)?, 5)),
        false => format!("What {} has repaired in {} doesn't fit to your files as they are now: show {}.", from.agent, s.id, from.id),
    };
    let to = tx.workspace(s.workspace)?;
    if to.state == WorkState::Active {
        talk::tell(tx, &[&to.agent], &text, s.task)?;
    }
    Ok(fits)
}

/// The same, in words for the reviewer.
fn goes_back(tx: &Tx, s: &Submission, from: &Workspace) -> Result<String> {
    Ok(if hand_over(tx, s, from)? { format!("{} gets what you have repaired.", s.agent) } else { format!("What you have repaired is kept in {}.", from.id) })
}

/// A submission is decided, so whoever is still at it can do something else. What they have
/// repaired goes to its author, or if it has landed, it is work of their own now.
pub fn over(tx: &Tx, s: &Submission, how: &str) -> Result<()> {
    let landed = tx.submission(s.id)?.state == Landing::Landed;
    if !landed {
        // What is a part of it is nowhere else yet.
        for w in tx.all::<Workspace>("WHERE review = ?1 AND joined ORDER BY id", (s.id,))? {
            hand_over(tx, s, &w)?;
        }
    }
    for w in tx.all::<Workspace>("WHERE review = ?1 AND state = 'active'", (s.id,))? {
        let rest = if !w.has_edits() {
            String::new()
        } else if landed {
            work::loosen(tx, &w)?;
            match work::waits_elsewhere(tx, &tx.workspace(w.id)?)? {
                Some(waits) => format!(" What you have repaired is your own work now, {waits}"),
                None => " What you have repaired is your own work now: land it.".into(),
            }
        } else {
            format!(" {}", goes_back(tx, s, &w)?)
        };
        if !(landed && w.has_edits()) {
            work::close(tx, &w, WorkState::Closed)?;
        }
        talk::update(tx, &[&w.agent], s.id, &format!("{} {how}, so it needs no review any more.{rest}", s.id), None)?;
    }
    Ok(())
}
