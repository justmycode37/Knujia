//! A review is work like any other: the reviewer gets the result in its directory, and what it
//! repairs there goes along. Nobody hears a verdict before the submission is decided, so reviewers
//! can't influence each other.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::{Agent, Json, Landing, Review as Given, Submission, WorkState, Workspace};
use crate::show::edits;
use crate::{Topic, checking, landing, merging, talk, work};
use knujia_core::commands::{Review, Verdict};
use knujia_core::ids::SubmissionId;
use knujia_core::objects::{Draft, Source, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err, reply};

fn all(view: &View, s: SubmissionId) -> Result<Vec<Given>> {
    view.all("WHERE submission = ?1 ORDER BY at", (s,))
}

/// Whether this agent's word about a submission counts.
fn may(view: &View, name: &str, model: &str, s: &Submission) -> Result<bool> {
    let (me, author) = (view.agent(name)?, view.agent(&s.agent)?);
    if me.as_ref().is_some_and(|me| me.person) {
        return Ok(true);
    }
    // Two names in one conversation are one author.
    let session = |agent: Option<Agent>| agent.map(|a| a.session).filter(|s| !s.is_empty());
    if name == s.agent || session(me).is_some_and(|mine| Some(mine) == session(author)) {
        return Ok(false);
    }
    Ok(differs(model, &s.model) || !another_model_is_here(view, s)?)
}

fn differs(model: &str, other: &str) -> bool {
    !model.is_empty() && !model.eq_ignore_ascii_case(other)
}

/// Another model finds other mistakes, but a team of one model still has to be able to land.
fn another_model_is_here(view: &View, s: &Submission) -> Result<bool> {
    let team: Vec<Agent> = view.all("WHERE name <> ?1", (&s.agent,))?;
    Ok(team.iter().any(|a| differs(&a.model, &s.model) && view.project.is_here(&a.name)))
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
        if view.project.is_here(&a.name) && may(view, &a.name, &a.model, s)? {
            return Ok(1);
        }
    }
    // The hub brings somebody in for it, unless that takes too long.
    Ok((now() - s.at < FOR_SOMEBODY && crate::crew::can_grow(view)?) as usize)
}

/// Whether it has all the approvals that it needs. The word of a person is enough.
pub fn approved(view: &View, s: &Submission) -> Result<bool> {
    let wanted = wanted(view, s)?;
    // Anybody can write any name into a commit.
    if wanted == 0 || !s.detail.contains_key("origin") && is_person(view, &s.agent)? {
        return Ok(true);
    }
    Ok(approvals(view, s)?.is_none_or(|given| given >= wanted))
}

/// How many approvals there are. `None` if a person is among them. Whoever gave one was allowed to,
/// and that stays so whoever joins the team later.
fn approvals(view: &View, s: &Submission) -> Result<Option<usize>> {
    let mut count = 0;
    for r in all(view, s.id)?.iter().filter(|r| r.verdict == Verdict::Approve) {
        if is_person(view, &r.agent)? {
            return Ok(None);
        }
        count += 1;
    }
    Ok(Some(count))
}

fn is_person(view: &View, name: &str) -> Result<bool> {
    Ok(view.agent(name)?.is_some_and(|a| a.person))
}

/// A submission that waits for a review which this agent may give: the one whose files it knows
/// best, and of those the oldest.
pub fn next(view: &View, who: &Caller) -> Result<Option<SubmissionId>> {
    let mut best: Option<(i64, SubmissionId)> = None;
    for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        let done = all(view, s.id)?.iter().any(|r| r.agent == who.name);
        if done || approved(view, &s)? || !may(view, &who.name, &who.model, &s)? {
            continue;
        }
        let wanted = wanted(view, &s)?;
        let given = approvals(view, &s)?.unwrap_or(wanted);
        // Those who have gone silent lose their workspace, and so their place.
        let at_it: i64 = view.value("SELECT count(*) FROM workspaces WHERE review = ?1 AND state = 'active' AND agent <> ?2 AND id IN (SELECT workspace FROM agents)", (s.id, &who.name))?.unwrap_or(0);
        if given + at_it as usize >= wanted {
            continue;
        }
        let knows = knowledge(view, &who.name, &s)?;
        if best.is_none_or(|(most, _)| knows > most) {
            best = Some((knows, s.id));
        }
    }
    Ok(best.map(|(_, id)| id))
}

/// How often somebody has changed the files of a submission.
fn knowledge(view: &View, who: &str, s: &Submission) -> Result<i64> {
    let mut sum = 0;
    for d in diff_trees(view, s.base_tree, s.tree)?.iter().take(50) {
        let times: Option<i64> = view.value(
            "SELECT count(*) FROM paths JOIN change_paths ON change_paths.path = paths.id JOIN changes ON changes.id = change_paths.change WHERE paths.path = ?1 AND changes.agent = ?2",
            (&d.path, who),
        )?;
        sum += times.unwrap_or(0);
    }
    Ok(sum)
}

/// Gives an agent a workspace that holds the result of a submission, merged with trunk.
pub fn open(tx: &Tx, who: &Caller, id: SubmissionId) -> Result<Workspace> {
    let s = tx.submission(id)?;
    if s.state != Landing::Open {
        return Err(err!("not_in_review", "{id} doesn't wait for a review: it is {}.", s.state).status(409).next("Call start for the next thing."));
    }
    if !may(tx, &who.name, &who.model, &s)? {
        let why = if s.agent == who.name { "It is your own work." } else { "Its author is you under another name, or runs on the same model, and this project wants another one." };
        return Err(err!("cannot_review", "You can't review {id}. {why}").status(403).next("Call start for the next thing."));
    }
    if let Some(w) = tx.first("WHERE review = ?1 AND agent = ?2 AND state = 'active'", (id, &who.name))? {
        return Ok(w);
    }
    let mut draft = Draft::new(&**tx);
    let head = tx.head()?;
    let (tree, merged) = merging::merge(tx, &mut draft, &tx.workspace(s.workspace)?, s.base_tree, s.tree, head.tree)?;
    let mut w = Workspace { review: Some(id), ..work::blank(tx, &who.name)? };
    if merged.conflicts.is_empty() {
        tx.put(&tx.pack(draft.new)?)?;
        (w.base_tree, w.tree) = (tree, tree);
    } else {
        // The line will notice in a moment. Until then its own state is good enough.
        (w.base, w.base_tree, w.tree) = (s.base, s.tree, s.tree);
    }
    work::open(tx, &mut w)?;
    tx.event("reviewing", &who.name, id, &s.summary)?;
    Ok(w)
}

// --- Work that makes the checks weaker ---

/// Where a submission has what it takes away from the checks.
pub const WEAKER: &str = "weaker";

/// Finds out what a submission takes away from the checks, and keeps that with it. A person may do
/// that, and what is taken back takes its tests along.
pub fn note_weaker(tx: &Tx, s: &mut Submission) -> Result<()> {
    let by_person = !s.detail.contains_key("origin") && is_person(tx, &s.agent)?;
    let known = s.detail.shift_remove(WEAKER);
    if !by_person && s.undoes.is_none() {
        let read = |tree: Hash| move |path: &str| find(&**tx, tree, path)?.map(|file| Ok(tx.blob(file.hash)?.to_vec())).transpose();
        let changed: Vec<String> = diff_trees(&**tx, s.base_tree, s.tree)?.into_iter().map(|d| d.path).collect();
        let policy = tx.project.policy();
        let checks: Vec<&str> = policy.checks.iter().map(|c| &*c.run).collect();
        let found = knujia_code::weaker(&checks, &changed.iter().map(|p| &**p).collect::<Vec<_>>(), &read(s.base_tree), &read(s.tree))?;
        if !found.is_empty() {
            s.detail.insert(WEAKER.into(), found.into_iter().take(20).collect());
        }
    }
    if known.as_ref() != s.detail.get(WEAKER) {
        tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (&s.detail, s.id))?;
    }
    Ok(())
}

/// What people read about a change: what its agent wrote for them, and in the words of the hub if
/// less is checked since then. Nobody else would tell them.
pub fn for_people(view: &View, s: &Submission) -> Result<String> {
    if !s.detail.contains_key(WEAKER) {
        return Ok(s.people.clone());
    }
    let title = if s.people.trim().is_empty() { "We look less closely now" } else { s.people.trim() };
    let yes = all(view, s.id)?.into_iter().find(|r| r.verdict == Verdict::Approve);
    let who = yes.map_or("nobody else was there to say if that is right".into(), |r| format!("{} agreed", r.agent));
    Ok(format!("{title}\n{} took away something that kept mistakes out, and {who}.", s.agent))
}

// --- What a reviewer gets to read ---

/// Everything about the submission that somebody is on, except for what the files themselves say:
/// they are in the directory.
pub fn describe(view: &View, w: &Workspace, id: SubmissionId) -> Result<Reply> {
    let s = view.submission(id)?;
    let trunk = view.get_change(w.base)?.tree;
    let files: Vec<String> = diff_trees(view, s.base_tree, s.tree)?.into_iter().map(|d| d.path).collect();
    let task = s.task.map(|id| view.task(id)).transpose()?;
    let goal = task.as_ref().and_then(|t| t.goal).map(|id| view.task(id)).transpose()?;
    // Whoever looks a second time only needs what is new since the first.
    let earlier: Option<Submission> = view.first(
        "JOIN reviews r ON r.submission = submissions.id WHERE submissions.workspace = ?1 AND submissions.id < ?2 AND r.agent = ?3 ORDER BY submissions.id DESC LIMIT 1",
        (s.workspace, s.id, &w.agent),
    )?;
    let mine = earlier.as_ref().map(|e| all(view, e.id)).transpose()?.and_then(|all| all.into_iter().find(|r| r.agent == w.agent));
    let edits = edits::between(view, earlier.map_or(s.base_tree, |e| e.tree), s.tree, |_| true)?;
    let mut changed = edits::in_words(view, &edits[..edits.len().min(FILES)])?;
    if edits.len() > FILES {
        changed.push(format!("and {} more files", edits.len() - FILES));
    }
    let known = checking::results(view, trunk, w.base_tree)?;
    let checks: Vec<String> = known.get("checks").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|c| {
        Some(format!("{} {}", c.get("name")?.as_str()?, if c.get("failed").is_some() { "failed" } else { "passed" }))
    }).collect();
    let undone = s.undoes.map(|id| view.get_change(id)).transpose()?;
    Ok(reply! {
        "review": format!("{} by {}: {}", s.id, s.agent, s.summary),
        "less_is_checked": s.detail.get(WEAKER),
        "task": task.as_ref().map(|t| format!("{} {}", t.id, t.title)),
        "wish": goal.as_ref().or(task.as_ref()).map(|t| &t.wish),
        "spec": task.as_ref().map(|t| &t.spec),
        "why": &s.why,
        "ruled_out": &s.ruled_out,
        "people_will_notice": &s.people,
        "takes_back": undone.map(|c| format!("{} by {}: {}. {}", c.id, c.agent, c.summary, short(&c.why, 300))),
        "your_last_review": mine.map(|r| format!("{}: {}", r.verdict, r.text)),
        "changed": changed,
        "checks": some(checks, 20),
        "known_here": talk::about(view, &files)?,
        "you_repaired": some(work::edited(view, w)?, 20),
        "next": if s.detail.contains_key(WEAKER) {
            "It takes away something that kept mistakes out: see less_is_checked. Say yes only if whoever wished for this wants that, or if it checked nothing any more. If not, put it back right there. Then look at the rest, and call review."
        } else {
            "Your directory holds the result. Run it and try to break it. What you can repair, repair right there. Then call review."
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

/// What the reviewers said, for the author.
pub fn words(view: &View, s: &Submission) -> Result<String> {
    Ok(all(view, s.id)?.iter().map(|r| format!("\n{}", line(r))).collect())
}

// --- The verdict ---

pub fn review(ctx: &Ctx, a: &Review) -> Result<Reply> {
    let text = a.text.trim();
    ctx.commit(|tx| {
        let (mut w, id) = match work::current(tx, &ctx.who.name)?.map(|w| (w.review, w)) {
            Some((Some(id), w)) => (w, id),
            _ => return Err(err!("not_reviewing", "You are on no review.").status(409).next("Call start with take=S5 to review a certain submission, or without anything for the best next thing.")),
        };
        let s = tx.submission(id)?;
        merging::check_settled(tx, &w)?;
        let repaired = work::edited(tx, &w)?;
        if a.verdict == Verdict::Approve && !repaired.is_empty() && !join(tx, &s, &mut w)? {
            return Ok(reply! {
                "not_given": "Another reviewer has repaired the same places. Both versions are in your files now.",
                "to_settle": w.conflicts.iter().map(|c| &c.path).collect::<Vec<_>>(),
                "next": "Settle them, then call review again.",
            });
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
            return Ok(reply! { "submission": id, "now": format!("{} gets it back, with your words{}.", s.agent, if proposed { " and your changes" } else { "" }), "next": "Call start for the next thing." });
        }
        let now = if approved(tx, &tx.submission(id)?)? { "It goes on to trunk." } else { "It needs another review." };
        Ok(reply! { "submission": id, "now": now, "next": "Call start for the next thing." })
    })
}

/// What a reviewer has repaired becomes part of the submission. `false` if somebody else has
/// repaired the same places meanwhile: then its directory gets both.
fn join(tx: &Tx, s: &Submission, w: &mut Workspace) -> Result<bool> {
    let trunk = tx.get_change(w.base)?.tree;
    let author = tx.workspace(s.workspace)?;
    let mut draft = Draft::new(&**tx);
    let (as_opened, _) = merging::merge(tx, &mut draft, &author, s.base_tree, s.tree, trunk)?;
    if as_opened == w.base_tree {
        tx.run("UPDATE submissions SET base = ?1, base_tree = ?2, tree = ?3, updated = ?4 WHERE id = ?5", (w.base, trunk, w.tree, now(), s.id))?;
        note_weaker(tx, &mut tx.submission(s.id)?)?;
        return Ok(true);
    }
    // Another repair was faster. This one goes on top of it.
    let mut draft = Draft::new(&**tx);
    let (tree, merged) = merging::merge(tx, &mut draft, w, w.base_tree, w.tree, s.tree)?;
    let fits = merged.conflicts.is_empty();
    let conflicts = merging::unsettled(&draft, s.base_tree, tree, &[], &merged.conflicts)?;
    tx.put(&tx.pack(draft.new)?)?;
    if fits {
        tx.run("UPDATE submissions SET tree = ?1, updated = ?2 WHERE id = ?3", (tree, now(), s.id))?;
        note_weaker(tx, &mut tx.submission(s.id)?)?;
        return Ok(true);
    }
    let before = w.clone();
    (w.base, w.base_tree, w.tree, w.conflicts) = (s.base, s.tree, tree, Json(conflicts));
    work::store(tx, Some(&before), w, "", true)?;
    Ok(false)
}

/// Puts what a reviewer would change into the work of the author, who can undo it. `false` if that
/// has moved on, or doesn't go together with it.
fn propose(tx: &Tx, s: &Submission, from: &Workspace) -> Result<bool> {
    let before = tx.workspace(s.workspace)?;
    if before.state != WorkState::Active || before.conflicts.iter().any(|c| c.marked) {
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
    if tx.workspace(s.workspace)?.state == WorkState::Active {
        talk::tell(tx, "", &[&s.agent], &text, s.task)?;
    }
    Ok(fits)
}

/// A submission is decided, so whoever is still at it can do something else. What they have
/// repaired goes to its author, or if it has landed, it is work of their own now.
pub fn over(tx: &Tx, s: &Submission, how: &str) -> Result<()> {
    let landed = tx.submission(s.id)?.state == Landing::Landed;
    if !landed {
        // What went along with an approval is nowhere else yet.
        let approved = "WHERE review = ?1 AND state = 'closed' AND agent IN (SELECT agent FROM reviews WHERE submission = ?1 AND verdict = 'approve')";
        for w in tx.all::<Workspace>(approved, (s.id,))?.iter().filter(|w| w.has_edits()) {
            hand_over(tx, s, w)?;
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
