//! A review is work like any other: the reviewer gets the result in its directory, and what it
//! repairs there goes along. Nobody hears a verdict before the submission is decided, so reviewers
//! can't influence each other.

use crate::hub::{Caller, Ctx};
use crate::models::{self, Ran};
use crate::project::{Tx, View};
use crate::rows::{Agent, Json, Landing, MADE_ON, Review as Given, Submission, TaskState, WorkState, Workspace};
use crate::show::edits;
use crate::{Topic, checking, crew, landing, merging, talk, tasks, work};
use knujia_core::commands::{Review, Verdict};
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::objects::{Draft, Source, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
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

fn unfit(view: &View, who: &Caller, s: &Submission) -> Result<Option<Unfit>> {
    let (me, author) = (view.agent(&who.name)?, view.agent(&s.agent)?);
    if me.as_ref().is_some_and(|me| me.person) {
        return Ok(None);
    }
    if who.name == s.agent {
        return Ok(Some(Unfit::Author));
    }
    let session = |agent: Option<Agent>| agent.map(|a| a.session).filter(|s| !s.is_empty());
    if session(me).is_some_and(|mine| Some(mine) == session(author)) {
        return Ok(Some(Unfit::SameTalk));
    }
    let (mine, authors) = (ran(view, &who.name, &who.model, s)?, ran(view, &s.agent, "", s)?);
    let others = others(view, s)?;
    let is_fit = if can_judge(&others, &authors) { can_judge([&mine], &authors) } else {
        // Whoever names many models must not get rid of everybody that way: each still needs another one.
        let mut each = authors.each().filter(|one| can_judge(&others, one)).peekable();
        each.peek().is_none() || each.any(|one| can_judge([&mine], &one))
    };
    Ok((!is_fit).then_some(Unfit::Model { mine, authors }))
}

/// Another model finds other mistakes.
fn can_judge<'a>(who: impl IntoIterator<Item = &'a Ran>, authors: &Ran) -> bool {
    who.into_iter().any(|ran| ran.differs(authors) == Some(true))
}

/// What an agent has run on since the work began.
fn ran(view: &View, name: &str, model: &str, s: &Submission) -> Result<Ran> {
    models::since(view, &Caller { model: model.into(), ..Caller::named(name) }, view.workspace(s.workspace)?.at)
}

/// The same of everybody who is here besides the author. A team of one model still has to be able to
/// land, so only what these are can be asked for.
fn others(view: &View, s: &Submission) -> Result<Vec<Ran>> {
    let mut others = vec![];
    for a in view.all::<Agent>("WHERE NOT person AND name <> ?1", (&s.agent,))? {
        if view.project.is_here(&a.name) || crew::can_wake(view, &a.name)? {
            others.push(ran(view, &a.name, "", s)?);
        }
    }
    Ok(others)
}

/// The models of the author that none of these reviewers could judge from another one, though somebody
/// here can. Whoever was let in when nobody could has judged them all.
fn unjudged(view: &View, s: &Submission, reviewers: &[String]) -> Result<Vec<Ran>> {
    let authors = ran(view, &s.agent, "", s)?;
    if authors.on.len() < 2 {
        return Ok(vec![]);
    }
    let others = others(view, s)?;
    let reviewers = reviewers.iter().map(|name| ran(view, name, "", s)).collect::<Result<Vec<_>>>()?;
    let has_judged = |one: &Ran| reviewers.iter().any(|r| can_judge([r], one) || !authors.each().any(|one| can_judge([r], &one)));
    Ok(authors.each().filter(|one| can_judge(&others, one) && !has_judged(one)).collect())
}

impl Unfit {
    fn error(self, id: SubmissionId, who: &Caller, author: &str) -> Error {
        let cannot = |why: String| err!("cannot_review", "You can't review {id}. {why}").status(403);
        let wants = "this project wants another model than the author's, and one is here";
        let error = match self {
            Unfit::Author => cannot("It is your own work.".into()),
            Unfit::SameTalk => cannot(format!("{author} has made it in the conversation that you are in, so it is your own work.")),
            Unfit::Model { mine, .. } if mine.on.is_empty() => {
                return cannot(format!("Nobody knows which model you run on, and {wants}."))
                    .next(format!("Say it once, in a shell: knujia --as {} --model <its full name> start {id}", who.name))
                    .next("Or call start for the next thing.");
            }
            Unfit::Model { authors, .. } if authors.on.is_empty() => cannot(format!("Nobody knows which model {author} runs on, so it may be yours, and {wants}.")),
            Unfit::Model { mine, authors } => cannot(format!("Since the work on it began, you have run on {}, {author} on {}, and {wants}.", some(mine.on, 3), some(authors.on, 3))),
        };
        error.next("Call start for the next thing.")
    }
}

/// How long work that makes the checks weaker waits for somebody else to come.
const FOR_SOMEBODY: i64 = 10 * 60_000;

/// How many approvals it needs. Whoever makes the checks weaker needs one in any project, if there
/// is anybody who could give it.
fn wanted(view: &View, s: &Submission) -> Result<usize> {
    let wanted = view.project.policy().approvals as usize;
    if wanted > 0 || !s.detail.contains_key(WEAKER) {
        return Ok(wanted);
    }
    for a in view.all::<Agent>("WHERE NOT person AND name <> ?1", (&s.agent,))? {
        if view.project.is_here(&a.name) && unfit(view, &Caller::named(&a.name), s)?.is_none() {
            return Ok(1);
        }
    }
    // The hub brings somebody in for it, unless that takes too long.
    Ok((now() - s.at < FOR_SOMEBODY && crew::can_grow(view)?) as usize)
}

/// Whether it has all the approvals that it needs. The word of a person is enough.
pub fn approved(view: &View, s: &Submission) -> Result<bool> {
    let wanted = wanted(view, s)?;
    if wanted == 0 || by_person(view, s)? {
        return Ok(true);
    }
    let Some(given) = approvals(view, s)? else { return Ok(true) };
    Ok(given.len() >= wanted && unjudged(view, s, &given)?.is_empty())
}

/// Who has approved it. `None` if a person is among them. Whoever gave one was allowed to, and that
/// stays so whoever joins the team later.
fn approvals(view: &View, s: &Submission) -> Result<Option<Vec<String>>> {
    let mut given = vec![];
    for r in all(view, s.id)?.iter().filter(|r| r.verdict == Verdict::Approve) {
        if is_person(view, &r.agent)? {
            return Ok(None);
        }
        given.push(r.agent.clone());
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
    for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        let done = all(view, s.id)?.iter().any(|r| r.agent == who.name);
        if done || approved(view, &s)? || unfit(view, who, &s)?.is_some() {
            continue;
        }
        let mut reviewers = approvals(view, &s)?.unwrap_or_default();
        // Whoever has gone silent, or does something else, isn't at it any more.
        reviewers.extend(view.column::<String>("SELECT agent FROM workspaces WHERE review = ?1 AND id IN (SELECT workspace FROM agents)", (s.id,))?);
        let mine = ran(view, &who.name, &who.model, &s)?;
        if reviewers.len() < wanted(view, &s)? || unjudged(view, &s, &reviewers)?.iter().any(|one| can_judge([&mine], one)) {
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
        return Err(err!("not_in_review", "{id} doesn't wait for a review: it is {}.", s.state).status(409).next("Call start for the next thing."));
    }
    if let Some(unfit) = unfit(tx, who, &s)? {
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
    let (tree, merged) = merging::merge(view, draft, &author, s.base_tree, s.tree, before)?;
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
    find(source, tree, path)?.map(|file| Ok(source.blob(file.hash)?.to_vec())).transpose()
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

/// What people read about a change: what its agent wrote for them, and in the words of the hub if
/// less is checked since then. Nobody else would tell them.
pub fn for_people(view: &View, s: &Submission) -> Result<String> {
    if !s.detail.contains_key(WEAKER) {
        return Ok(s.people.clone());
    }
    let title = if s.people.trim().is_empty() { "What we check has changed" } else { s.people.trim() };
    let yes = all(view, s.id)?.into_iter().find(|r| r.verdict == Verdict::Approve);
    let who = yes.map_or("nobody else was there to say if that is right".into(), |r| format!("{} agreed", r.agent));
    Ok(format!("{title}\nThis changes what keeps mistakes out, and {who}."))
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
        // A "task" would be the reader's own.
        "for": task.as_ref().map(|t| format!("{} {}", t.id, t.title)),
        "wish": task.as_ref().map(|t| tasks::wished(view, t)).transpose()?,
        "spec": task.as_ref().map(|t| &t.spec),
        "why": &s.why,
        "ruled_out": &s.ruled_out,
        "people_will_notice": &s.people,
        "takes_back": undone.map(|c| format!("{} by {}: {}. {}", c.id, c.agent, c.summary, short(&c.why, 200))),
        "your_last_review": mine.map(|r| format!("{}: {}", r.verdict, r.text)),
        "changed": changed,
        "checks": some(checks, 20),
        "known_here": talk::about(view, &files)?,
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

/// What the reviewers said, for the author. Approvals are already landed so a brief note suffices.
pub fn words(view: &View, s: &Submission) -> Result<String> {
    let brief = |r: &Given| {
        let repaired = if r.repaired.is_empty() { String::new() } else { format!(" (repaired {})", some(&*r.repaired, 5)) };
        let (word, text) = if r.verdict == Verdict::Approve { ("approves", short(&r.text, 120)) } else { ("wants changes", r.text.clone()) };
        format!("\n{} {word}{repaired}: {text}", r.agent)
    };
    Ok(all(view, s.id)?.iter().map(brief).collect())
}

// --- The verdict ---

pub fn review(ctx: &Ctx, a: &Review) -> Result<Reply> {
    let text = a.text.trim();
    ctx.commit(|tx| {
        let (w, id) = match work::current(tx, &ctx.who.name)?.map(|w| (w.review, w)) {
            Some((Some(id), w)) => (w, id),
            _ if let Some(s) = decided_without(tx, &ctx.who.name)? => {
                return Err(err!("not_reviewing", "{} is {} by now, so it needs no review any more.", s.id, s.state).status(409).next("Call start for the next thing."));
            }
            _ => return Err(err!("not_reviewing", "You are on no review.").status(409).next("start <submission> is the review of a certain one, and start alone the best next thing.")),
        };
        let s = tx.submission(id)?;
        merging::check_settled(tx, &w)?;
        let seen = seen(tx, &w)?;
        let repaired = work::edited(tx, &w)?;
        if a.verdict == Verdict::Approve {
            let as_opened = seen.snapshots.filter(|[from, to, _]| [*from, *to] == [s.base_tree, s.tree]);
            let weaker_now = s.detail.get(WEAKER).cloned().unwrap_or_default();
            // A yes is for what somebody has seen.
            let Some([_, _, before]) = as_opened.filter(|_| weaker_now.is_null() || weaker_now == seen.weaker) else {
                return look_again(tx, ctx.who, &s, &w, weaker_now);
            };
            if !repaired.is_empty() {
                check_repair(tx, ctx.who, &s, &w)?;
                join(tx, &s, &w, before)?;
            }
        }
        tx.run(
            "INSERT OR REPLACE INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (id, &ctx.who.name, &ctx.who.model, a.verdict, text, Json(&repaired), now()),
        )?;
        // What they think stays hidden until it is decided.
        tx.event("reviewed", &ctx.who.name, id, "")?;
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
        let now = if approved(tx, &tx.submission(id)?)? { "It goes on to trunk." } else { "It needs another review." };
        Ok(reply! { "now": now })
    })
}

/// It isn't what this reviewer has opened any more: somebody else has repaired something, or the checks
/// have found something out. So it is opened once more as it is now, with their own repair in it.
fn look_again(tx: &Tx, who: &Caller, s: &Submission, w: &Workspace, weaker_now: Value) -> Result<Reply> {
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
        "checked_differently": &weaker_now,
        "your_repair": (!fits).then(|| format!("It doesn't fit to that any more, so {} gets it as a proposal.", s.agent)),
        "next": if weaker_now.is_null() { "Look at what is new, and call review again." } else { "It changes what keeps mistakes out. Say yes only if nothing is lost, or if whoever wished for this wants that. Call review again." },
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
        Some(less) => Err(err!("weaker", "What you changed takes away something that keeps mistakes out: {less}.").status(409).next("Put it back and call review again. If it should go, call review --verdict changes: its author gets your files, and somebody else looks at them.")),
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
            " What you have repaired is your own work now: land it.".into()
        } else if hand_over(tx, s, &w)? {
            format!(" {} gets what you have repaired.", s.agent)
        } else {
            format!(" What you have repaired is kept in {}.", w.id)
        };
        if !(landed && w.has_edits()) {
            work::close(tx, &w, WorkState::Closed)?;
        }
        talk::update(tx, &[&w.agent], s.id, &format!("{} {how}, so it needs no review any more.{rest}", s.id), None)?;
    }
    Ok(())
}
