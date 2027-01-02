//! A review is work like any other: the reviewer gets the result in its directory, and what it
//! repairs there goes along. Nobody hears a verdict before the submission is decided, so reviewers
//! can't influence each other.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::{Agent, Json, Landing, MADE_ON, Review as Given, Submission, TaskState, WorkState, Workspace};
use crate::show::edits;
use crate::{Topic, called, chat, checking, landing, merging, models, taken, talk, work};
use knujia_core::commands::{Review, Verdict};
use knujia_core::ids::{ChangeId, SubmissionId, WorkspaceId};
use knujia_core::objects::{Delta, Draft, FileRef, Source, diff_trees, find};
use knujia_core::policy::Policy;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, err, reply};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::Arc;

fn all(view: &View, s: SubmissionId) -> Result<Vec<Given>> {
    view.all("WHERE submission = ?1 ORDER BY at", (s,))
}

/// Why an agent's word about a submission doesn't count.
enum Unfit {
    Author,
    /// This one has written a part of it. Two names in one conversation are one author.
    Wrote(String),
    /// This one has said yes already, under that name.
    Said(String),
    /// Somebody is here who [`is_other`], and this one isn't. What both run on is empty if nobody knows.
    Alike { mine: String, author: String, theirs: String },
    /// It is a guest's work, and this one is that guest or one of their agents.
    Guests { guest: String, host: String },
}

/// Who may judge a submission: whoever [`is_other`] than its author, or if nobody here is, anybody. But never
/// somebody who has written any of it. Only this decides it, and what counts is the answer at the verdict:
/// when a review is opened, it is only given earlier.
struct Judges {
    /// Nobody for what came from Git: anybody can write any name into a commit.
    author: Option<Agent>,
    /// Who else has written something in it.
    writers: Vec<Agent>,
    /// Who has said yes. The author's own is only for what others have added, so it isn't one.
    given: Vec<Agent>,
    /// Those who are here and may.
    here: Vec<Agent>,
    /// Only for a guest's work: see [`host`].
    host: Option<String>,
    /// Whether somebody of them [`is_other`] and hasn't said yes yet.
    are_others: bool,
    /// Whether nobody is here but the author.
    is_alone: bool,
    author_is_here: bool,
    /// Whoever was the last to change something in it as a reviewer, and nobody else has seen it yet.
    unseen: Option<String>,
}

/// Another person wants something else, and another model finds other mistakes. That isn't enough for the work
/// of a guest: somebody of the project has to have seen it.
fn is_other(who: &Agent, author: &Agent, is_guests: bool) -> bool {
    let (mine, theirs) = (person_of(who), person_of(author));
    mine != theirs && (is_guests || !mine.is_empty() && !theirs.is_empty()) || !is_guests && models::differ(who, author)
}

/// Two names in one conversation are one agent.
fn is_one(a: &Agent, b: &Agent) -> bool {
    a.name == b.name || !a.session.is_empty() && a.session == b.session
}

fn person_of(a: &Agent) -> &str {
    if a.person { &a.name } else { &a.owner }
}

fn host_in(people: &[String], who: &str) -> Option<String> {
    let (owner, guests) = people.split_first()?;
    guests.iter().any(|guest| guest == who).then(|| owner.clone())
}

/// Whose project it is, if this is the work of somebody whom they have let in, or of an agent of theirs.
pub(crate) fn host(view: &View, s: &Submission) -> Result<Option<String>> {
    let Some(author) = called::maker(view, &s.agent, &s.detail)? else { return Ok(None) };
    Ok(host_in(&view.project.people()?, person_of(&author)))
}

/// Cached team, project membership, agents, and open approvals for checking many submissions within
/// one [`View`]. Built once per queue pass or listing so `agents` and `hub.db` are queried at most once.
pub(crate) struct ReviewContext {
    policy: Arc<Policy>,
    people: Option<Vec<String>>,
    team: Option<Vec<Agent>>,
    agents: HashMap<String, Option<Agent>>,
    open_approvals: Option<HashMap<SubmissionId, Vec<String>>>,
    batch: bool,
}

impl ReviewContext {
    pub(crate) fn new(view: &View) -> ReviewContext {
        ReviewContext { policy: view.project.policy(), people: None, team: None, agents: HashMap::new(), open_approvals: None, batch: true }
    }

    fn single(view: &View) -> ReviewContext {
        ReviewContext { batch: false, ..ReviewContext::new(view) }
    }

    fn people(&mut self, view: &View) -> Result<&[String]> {
        if self.people.is_none() {
            self.people = Some(view.project.people()?);
        }
        Ok(self.people.as_deref().unwrap_or(&[]))
    }

    fn agent(&mut self, view: &View, name: &str) -> Result<Option<&Agent>> {
        if !self.agents.contains_key(name) {
            let found = view.agent(name)?;
            self.agents.insert(name.into(), found);
        }
        Ok(self.agents.get(name).and_then(Option::as_ref))
    }

    fn ensure_team(&mut self, view: &View) -> Result<()> {
        if self.team.is_none() {
            let all: Vec<Agent> = view.all("WHERE NOT person", ())?;
            let mut team = Vec::with_capacity(all.len());
            for a in all {
                if view.project.is_here(&a.name) {
                    self.agents.entry(a.name.clone()).or_insert_with(|| Some(a.clone()));
                    team.push(a);
                } else {
                    self.agents.entry(a.name.clone()).or_insert(Some(a));
                }
            }
            self.team = Some(team);
        }
        Ok(())
    }

    fn ensure_open_approvals(&mut self, view: &View) -> Result<()> {
        if self.open_approvals.is_none() {
            let rows: Vec<(SubmissionId, String)> = view.rows(
                "SELECT r.submission, r.agent FROM submissions s JOIN reviews r ON r.submission = s.id WHERE s.state = 'open' AND r.verdict = ?1 ORDER BY r.submission, r.agent",
                (Verdict::Approve,),
            )?;
            let mut map: HashMap<SubmissionId, Vec<String>> = HashMap::new();
            for (id, agent) in rows {
                map.entry(id).or_default().push(agent);
            }
            self.open_approvals = Some(map);
        }
        Ok(())
    }

    fn approver_names(&mut self, view: &View, s: &Submission, skip: &str) -> Result<Vec<String>> {
        if self.batch && s.state == Landing::Open {
            self.ensure_open_approvals(view)?;
            return Ok(self
                .open_approvals
                .as_ref()
                .and_then(|map| map.get(&s.id))
                .map(|names| names.iter().filter(|name| name.as_str() != skip).cloned().collect())
                .unwrap_or_default());
        }
        view.column("SELECT agent FROM reviews WHERE submission = ?1 AND verdict = ?2 AND agent <> ?3 ORDER BY agent", (s.id, Verdict::Approve, skip))
    }

    fn ensure_agents(&mut self, view: &View, names: &[String]) -> Result<()> {
        for name in names {
            if !self.agents.contains_key(name.as_str()) {
                let found = view.agent(name)?;
                self.agents.insert(name.clone(), found);
            }
        }
        Ok(())
    }

    fn given_by(&mut self, view: &View, s: &Submission) -> Result<Vec<Agent>> {
        let names = self.approver_names(view, s, &s.agent)?;
        if names.is_empty() {
            return Ok(vec![]);
        }
        self.ensure_agents(view, &names)?;
        Ok(names.iter().filter_map(|name| self.agents.get(name).and_then(Option::as_ref).cloned()).collect())
    }

    /// How many non-author approvals `s` has. `None` if a person is among them.
    fn approval_count(&mut self, view: &View, s: &Submission) -> Result<Option<usize>> {
        let names = self.approver_names(view, s, &s.agent)?;
        if names.is_empty() {
            return Ok(Some(0));
        }
        self.ensure_agents(view, &names)?;
        let given: Vec<&Agent> = names.iter().filter_map(|name| self.agents.get(name).and_then(Option::as_ref)).collect();
        Ok((!given.iter().any(|a| a.person)).then(|| count_refs(&given)))
    }

    fn writers_of(&mut self, view: &View, s: &Submission) -> Result<Vec<Agent>> {
        let Some(names) = writer_names(s) else { return Ok(vec![]) };
        if names.is_empty() {
            return Ok(vec![]);
        }
        let mut seen = HashSet::with_capacity(names.len());
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            if seen.insert(name) && let Some(agent) = self.agent(view, name)? {
                out.push(agent.clone());
            }
        }
        Ok(out)
    }

    fn unseen(&mut self, view: &View, s: &Submission) -> Result<Option<String>> {
        let Some(by) = s.detail.get(ADDED).and_then(|all| all.as_array()?.last()?.get("by")?.as_str()) else { return Ok(None) };
        let theirs = self.agent(view, by)?.map(|a| a.session.clone()).unwrap_or_default();
        let others = self.approver_names(view, s, by)?;
        if theirs.is_empty() {
            return Ok(others.is_empty().then(|| by.into()));
        }
        self.ensure_agents(view, &others)?;
        for name in &others {
            if self.agents.get(name).and_then(Option::as_ref).map_or("", |a| &*a.session) != theirs {
                return Ok(None);
            }
        }
        Ok(Some(by.into()))
    }

    pub(crate) fn host(&mut self, view: &View, s: &Submission) -> Result<Option<String>> {
        if s.detail.contains_key("origin") || self.people(view)?.len() <= 1 {
            return Ok(None);
        }
        let Some(who) = self.agent(view, &s.agent)?.map(|a| person_of(a).to_string()) else { return Ok(None) };
        Ok(host_in(self.people(view)?, &who))
    }

    fn by_person(&mut self, view: &View, s: &Submission) -> Result<bool> {
        if s.detail.contains_key("origin") {
            return Ok(false);
        }
        let Some(who) = self.agent(view, &s.agent)?.filter(|a| a.person).map(|a| person_of(a).to_string()) else {
            return Ok(false);
        };
        Ok(host_in(self.people(view)?, &who).is_none())
    }

    fn needs_none(&mut self, view: &View, s: &Submission) -> Result<bool> {
        Ok(self.policy.approvals == 0 && !s.detail.contains_key(WEAKER) || self.by_person(view, s)?)
    }

    pub(crate) fn is_new(&mut self, view: &View, s: &Submission, fewer: &[String]) -> Result<bool> {
        Ok(!fewer.is_empty() && !knows_fewer(s) && !self.by_person(view, s)?)
    }

    fn judges(&mut self, view: &View, s: &Submission) -> Result<Judges> {
        self.ensure_team(view)?;
        let is_pushed = s.detail.contains_key("origin");
        // It stays what it was handed in with, whatever they name later.
        let named = |a: Agent| if s.model.is_empty() { a } else { Agent { model: s.model.clone(), ..a } };
        let author = if is_pushed { None } else { self.agent(view, &s.agent)?.cloned().map(named) };
        let writers = self.writers_of(view, s)?;
        let given = self.given_by(view, s)?;
        let host = self.host(view, s)?;
        let unseen = self.unseen(view, s)?;
        let team = self.team.as_deref().unwrap_or(&[]);
        let mut judges = Judges {
            writers,
            given,
            here: vec![],
            host,
            are_others: false,
            is_alone: team.iter().all(|a| author.as_ref().map_or(a.name == s.agent, |author| is_one(a, author))),
            author_is_here: !is_pushed && team.iter().any(|a| a.name == s.agent),
            unseen,
            author,
        };
        let may: Vec<&Agent> = team.iter().filter(|a| a.name != s.agent && judges.wrote(a).is_none()).collect();
        let others: Vec<&Agent> = may.iter().filter(|a| judges.author.as_ref().is_some_and(|author| is_other(a, author, judges.host.is_some()))).copied().collect();
        let are_others = others.iter().any(|a| !judges.has_said_yes(a));
        let here = if are_others || judges.host.is_some() { others } else { may }.into_iter().cloned().collect();
        (judges.are_others, judges.here) = (are_others, here);
        Ok(judges)
    }

    fn unfit(&mut self, view: &View, judges: &Judges, who: &Caller) -> Result<Option<Unfit>> {
        Ok(self.agent(view, &who.name)?.and_then(|mine| judges.unfit_agent(mine)))
    }

    pub(crate) fn approved(&mut self, view: &View, s: &Submission) -> Result<bool> {
        let approvals = self.policy.approvals as usize;
        let weaker = s.detail.contains_key(WEAKER);
        if approvals == 0 && !weaker {
            return Ok(true);
        }
        if self.by_person(view, s)? {
            return Ok(true);
        }
        if approvals > 0 {
            let Some(given) = self.approval_count(view, s)? else { return Ok(true) };
            return Ok(given >= approvals && self.unseen(view, s)?.is_none());
        }
        // approvals == 0 && weaker: check wanted = (host.is_some() || !is_alone) without cloning `team`.
        let is_pushed = s.detail.contains_key("origin");
        let has_host = self.host(view, s)?.is_some();
        self.ensure_team(view)?;
        if !is_pushed && !self.agents.contains_key(&s.agent) {
            let found = view.agent(&s.agent)?;
            self.agents.insert(s.agent.clone(), found);
        }
        let author = (!is_pushed).then(|| self.agents.get(&s.agent).and_then(Option::as_ref)).flatten();
        let team = self.team.as_deref().unwrap_or(&[]);
        let is_alone = team.iter().all(|a| author.map_or(a.name == s.agent, |author| is_one(a, author)));
        let author_is_here = !is_pushed && team.iter().any(|a| a.name == s.agent);
        let Some(given) = self.approval_count(view, s)? else { return Ok(true) };
        if !has_host && is_alone {
            return Ok(true);
        }
        if given == 0 {
            return Ok(false);
        }
        let Some(by) = self.unseen(view, s)? else { return Ok(true) };
        if author_is_here {
            return Ok(false);
        }
        let judges = self.judges(view, s)?;
        Ok(judges.here.iter().all(|a| a.name == by))
    }
}

impl Judges {
    fn of(view: &View, s: &Submission) -> Result<Judges> {
        ReviewContext::single(view).judges(view, s)
    }

    /// Whom this one is or talks as, of those who have written it.
    fn wrote(&self, who: &Agent) -> Option<&Agent> {
        self.author.iter().chain(&self.writers).find(|a| is_one(a, who))
    }

    fn has_said_yes(&self, who: &Agent) -> bool {
        self.given.iter().any(|a| is_one(a, who))
    }

    /// How many approve. `None` if a person is among them. Whoever gave one was allowed to, and that stays so
    /// whoever joins the team later.
    fn approvals(&self) -> Option<usize> {
        (!self.given.iter().any(|a| a.person)).then(|| count(&self.given))
    }

    fn unfit(&self, view: &View, who: &Caller) -> Result<Option<Unfit>> {
        Ok(view.agent(&who.name)?.and_then(|mine| self.unfit_agent(&mine)))
    }

    fn unfit_agent(&self, mine: &Agent) -> Option<Unfit> {
        let host = self.host.as_ref().filter(|_| self.author.as_ref().is_some_and(|author| !is_other(mine, author, true)));
        if mine.person && host.is_none() {
            return None;
        }
        match (self.wrote(mine), &self.author) {
            // What a reviewer has added isn't their own.
            (_, Some(author)) if author.name == mine.name => self.unseen.is_none().then_some(Unfit::Author),
            (Some(wrote), _) => Some(Unfit::Wrote(wrote.name.clone())),
            _ if let Some(said) = self.given.iter().find(|a| a.name != mine.name && is_one(a, mine)) => Some(Unfit::Said(said.name.clone())),
            _ if let Some(host) = host => Some(Unfit::Guests { guest: person_of(mine).into(), host: host.clone() }),
            (None, Some(author)) if self.are_others && !is_other(mine, author, false) => {
                let runs_on = if mine.model.is_empty() { mine.program.clone() } else { mine.model.clone() };
                Some(Unfit::Alike { mine: runs_on, author: author.name.clone(), theirs: author.model.clone() })
            }
            _ => None,
        }
    }
}

/// Who else has written something in it, by name. What is proposed to its author after that isn't in it.
pub const WRITERS: &str = "writers";

/// Finds that out when it is handed in, from this snapshot to that one, or when a reviewer's repair joins it.
pub fn note_writers(tx: &Tx, s: &mut Submission, w: &Workspace, edits: [Hash; 2]) -> Result<()> {
    let mut all = writers(tx, w, &if w.id == s.workspace { s.taken.0.clone() } else { vec![] }, edits)?;
    all.remove(&s.agent);
    if all.is_empty() {
        return Ok(());
    }
    all.extend(names(s));
    s.detail.insert(WRITERS.into(), all.into_iter().collect());
    tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (&s.detail, s.id)).map(drop)
}

fn names(s: &Submission) -> Vec<String> {
    writer_names(s).unwrap_or_default().into_iter().map(String::from).collect()
}

fn writer_names(s: &Submission) -> Option<Vec<&str>> {
    s.detail.get(WRITERS)?.as_array()?.iter().map(Value::as_str).collect()
}

/// Whoever else has written something in these edits. Wherever edits of others get into some work, [`taken::along`]
/// notes it, a task that somebody goes on with knows what it began with, and what people or those who are gone had
/// left is in `taken`. In all of these there may be edits of others again.
fn writers(view: &View, w: &Workspace, taken: &[i64], [from, to]: [Hash; 2]) -> Result<BTreeSet<String>> {
    let mut parts: HashMap<WorkspaceId, Vec<Delta>> = HashMap::new();
    for t in taken::those(view, taken)?.into_iter().filter(|t| t.landed.is_none()) {
        parts.entry(t.work).or_default().extend(diff_trees(view, t.base_tree, t.tree)?);
    }
    let mut left: Vec<WorkspaceId> = parts.keys().copied().chain([w.id]).collect();
    let mut looked_at = HashSet::new();
    while let Some(id) = left.pop() {
        if !looked_at.insert(id) {
            continue;
        }
        for (other, edit) in taken::along_in(view, id)? {
            parts.entry(other).or_default().push(edit);
            left.push(other);
        }
        if let Some(begun) = view.value::<Option<WorkspaceId>>("SELECT began_with FROM workspaces WHERE id = ?1", (id,))?.flatten() {
            let w = view.workspace(begun)?;
            parts.entry(begun).or_default().extend(diff_trees(view, w.base_tree, w.tree)?);
            left.push(begun);
        }
    }
    if parts.is_empty() {
        return Ok(BTreeSet::new());
    }
    // What was put back, or came along for a step before this one, isn't in this one.
    let mut here = HashSet::new();
    for d in diff_trees(view, from, to)? {
        here.extend(written(view, &d)?.into_iter().chain([mark(&d.path)]));
    }
    let mut names = BTreeSet::new();
    for (work, edits) in parts {
        for d in edits {
            if !written(view, &d)?.is_disjoint(&here) {
                names.insert(view.workspace(work)?.agent);
                break;
            }
        }
    }
    names.remove(&w.agent);
    Ok(names)
}

/// The lines that an edit adds or takes away, wherever they are by now: others move them, and rename the file. Of
/// what can't be read, or is no text that anybody writes, it is the path.
fn written(view: &View, d: &Delta) -> Result<HashSet<u64>> {
    let text = |file: Option<FileRef>| match file {
        None => Some(Arc::from([])),
        Some(f) => view.size(f.hash).is_ok_and(|size| size <= knujia_code::MAX_TEXT as u64).then(|| view.blob(f.hash).ok()).flatten(),
    };
    let (Some(before), Some(after)) = (text(d.before), text(d.after)) else { return Ok([mark(&d.path)].into()) };
    let lines = |text: &[u8]| text.split(|b| *b == b'\n').map(|line| line.trim_ascii().to_vec()).filter(|line| line.iter().any(|b| b.is_ascii_alphanumeric() || !b.is_ascii())).collect::<HashSet<_>>();
    let (before, after) = (lines(&before), lines(&after));
    let found: HashSet<u64> = after.difference(&before).map(|line| mark(&(true, line))).chain(before.difference(&after).map(|line| mark(&(false, line)))).collect();
    Ok(if found.is_empty() { [mark(&d.path)].into() } else { found })
}

fn mark(of: &impl std::hash::Hash) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(of)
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

impl Unfit {
    fn error(self, id: SubmissionId, who: &Caller) -> Error {
        let cannot = |why: String| err!("cannot_review", "You can't review {id}. {why}").status(403);
        let wants = "this project wants an agent of another person, or another model than the author's, and one is here";
        let error = match self {
            Unfit::Author => return cannot("It is your own work.".into()).next("Call start for the next thing.").next(format!("To take it out of the line: undo {id}.")),
            Unfit::Guests { guest, host } => cannot(format!("It is {guest}'s work, and so are you: in {host}'s project that needs a yes from somebody of another person. {host} has been asked.")),
            Unfit::Said(name) => cannot(format!("{name} has said yes to it in the conversation that you are in, and that is one yes.")),
            Unfit::Wrote(name) if name == who.name => cannot("You have written a part of it.".into()),
            Unfit::Wrote(name) => cannot(format!("{name} has worked on it in the conversation that you are in, so it is your own work.")),
            Unfit::Alike { mine, .. } if mine.is_empty() => {
                return cannot(format!("Nobody knows which model you run on, and {wants}."))
                    .next(format!("Say it once, in a shell: knujia --as {} --model <its full name> start {id}", who.name))
                    .next("Or call start for the next thing.");
            }
            Unfit::Alike { author, theirs, .. } if theirs.is_empty() => cannot(format!("Nobody knows which model {author} runs on, so it may be yours, and {wants}.")),
            Unfit::Alike { mine, author, theirs } => cannot(format!("You run on {mine}, {author} on {theirs}, and {wants}.")),
        };
        error.next("Call start for the next thing.").next(format!("If it must not land: review --verdict changes --what {id} --text <why>."))
    }
}

/// How many approvals it needs. Whoever makes the checks weaker needs one in any project, if anybody
/// is here but the author. If all of those have written something in it, it waits for somebody else, and a
/// guest's work always does.
fn wanted_with(policy: &Policy, s: &Submission, judges: &Judges) -> usize {
    let wanted = policy.approvals as usize;
    if wanted > 0 || !s.detail.contains_key(WEAKER) {
        return wanted;
    }
    (judges.host.is_some() || !judges.is_alone) as usize
}

/// Whether it has all the approvals that it needs. The word of a person is enough.
pub fn approved(view: &View, s: &Submission) -> Result<bool> {
    ReviewContext::single(view).approved(view, s)
}

/// What is still missing, for whoever asks why it waits.
pub fn gate(view: &View, s: &Submission) -> Result<Option<String>> {
    let mut ctx = ReviewContext::single(view);
    if ctx.needs_none(view, s)? {
        return Ok(None);
    }
    let judges = ctx.judges(view, s)?;
    if approved_by_policy(&ctx.policy, s, &judges) {
        return Ok(None);
    }
    let is_for_author = is_for_author_with(&ctx.policy, s, &judges);
    if let Some(host) = judges.host.as_ref().filter(|_| !is_for_author) {
        return Ok(Some(format!("a review by somebody of another person: {host} has been asked")));
    }
    let is_anybody_left = is_for_author || judges.here.iter().any(|a| !judges.has_said_yes(a));
    Ok(Some(if is_anybody_left { "a review" } else { "a review, and nobody here can give it: it counts from a person, or from an agent who hasn't written any of it" }.into()))
}

fn approved_by_policy(policy: &Policy, s: &Submission, judges: &Judges) -> bool {
    let wanted = wanted_with(policy, s, judges);
    let Some(given) = judges.approvals() else { return true };
    // Where only weaker checks need a yes, nobody waits for somebody who isn't there.
    let is_seen = |by: &String| policy.approvals == 0 && !judges.author_is_here && judges.here.iter().all(|a| a.name == *by);
    wanted == 0 || given >= wanted && judges.unseen.as_ref().is_none_or(is_seen)
}

/// Whether only the author's yes to what a reviewer has changed is missing. As long as it needs another
/// review anyway, that one is for all of it.
fn is_for_author(view: &View, s: &Submission, judges: &Judges) -> Result<bool> {
    Ok(is_for_author_with(&view.project.policy(), s, judges))
}

fn is_for_author_with(policy: &Policy, s: &Submission, judges: &Judges) -> bool {
    let wanted = wanted_with(policy, s, judges);
    judges.unseen.is_some() && judges.author_is_here && judges.approvals().is_none_or(|given| given >= wanted)
}

/// How many they are, by conversation.
fn count(all: &[Agent]) -> usize {
    all.iter().enumerate().filter(|(i, a)| !all[..*i].iter().any(|b| is_one(a, b))).count()
}

fn count_refs(all: &[&Agent]) -> usize {
    all.iter().enumerate().filter(|(i, a)| !all[..*i].iter().any(|b| is_one(a, b))).count()
}

/// A person has made it, and no guest.
fn by_person(view: &View, s: &Submission) -> Result<bool> {
    ReviewContext::single(view).by_person(view, s)
}

/// Nobody of the guest's own can say yes, so the host hears of it, by the first of their agents who does something.
pub fn ask_host(tx: &Tx, s: &Submission) -> Result<()> {
    let mut ctx = ReviewContext::single(tx);
    let Some(host) = ctx.host(tx, s)? else { return Ok(()) };
    if ctx.approved(tx, s)? {
        return Ok(());
    }
    let text = format!("{} \"{}\" by {} is a guest's work and waits for a yes of yours: start {} gives it to an agent.", s.id, short(&s.summary, 80), s.agent, s.id);
    talk::update(tx, &[talk::any_of(&host)], s.id, &text, s.task)
}

/// What guests have handed in and somebody of the project has to look at.
pub fn of_guests(view: &View) -> Result<Vec<Submission>> {
    let open = view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())?;
    if open.is_empty() {
        return Ok(vec![]);
    }
    let mut ctx = ReviewContext::new(view);
    if ctx.people(view)?.len() <= 1 {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for s in open {
        if ctx.host(view, &s)?.is_some() && !ctx.approved(view, &s)? {
            out.push(s);
        }
    }
    Ok(out)
}

fn is_person(view: &View, name: &str) -> Result<bool> {
    Ok(view.agent(name)?.is_some_and(|a| a.person))
}

/// The oldest submission that waits for a review which this agent may give.
pub fn next(view: &View, who: &Caller) -> Result<Option<SubmissionId>> {
    let open = view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())?;
    if open.is_empty() {
        return Ok(None);
    }
    let mut ctx = ReviewContext::new(view);
    for s in open {
        if ctx.needs_none(view, &s)? || view.value::<i64>("SELECT 1 FROM reviews WHERE submission = ?1 AND agent = ?2", (s.id, &who.name))?.is_some() {
            continue;
        }
        let judges = ctx.judges(view, &s)?;
        if ctx.unfit(view, &judges, who)?.is_some() || approved_by_policy(&ctx.policy, &s, &judges) {
            continue;
        }
        let mut reviewers = judges.given.clone();
        let mut unseen = judges.unseen.is_some();
        // Whoever has gone silent, or does something else, isn't at it any more.
        for name in view.column::<String>("SELECT agent FROM workspaces WHERE review = ?1 AND id IN (SELECT workspace FROM agents)", (s.id,))? {
            unseen &= judges.unseen.as_ref() == Some(&name);
            if name != s.agent && let Some(agent) = ctx.agent(view, &name)? {
                reviewers.push(agent.clone());
            }
        }
        if who.name == s.agent {
            if unseen && is_for_author_with(&ctx.policy, &s, &judges) {
                return Ok(Some(s.id));
            }
            continue;
        }
        if unseen && !judges.author_is_here || count(&reviewers) < wanted_with(&ctx.policy, &s, &judges) {
            return Ok(Some(s.id));
        }
    }
    Ok(None)
}

/// What a reviewer looks at. Others go on meanwhile: the step before it lands, somebody else repairs
/// something, the checks find something out.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    /// The submission goes from this snapshot to that one, and its result stands on the third: trunk
    /// with the steps before it.
    snapshots: Option<[Hash; 3]>,
    /// What it takes away from the checks.
    weaker: Value,
    /// Nobody who [`is_other`] was here when it was opened, so this reviewer may judge it whoever comes now.
    anybody: bool,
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
    // Whether it counts is said at the verdict, and by then somebody else may have come or gone.
    if let Some(w) = tx.first("WHERE review = ?1 AND agent = ?2 AND state = 'active'", (id, &who.name))? {
        return Ok(w);
    }
    let judges = Judges::of(tx, &s)?;
    if let Some(unfit) = judges.unfit(tx, who)? {
        return Err(unfit.error(id, who));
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
    sees(tx, &w, Seen { snapshots: Some([s.base_tree, s.tree, before]), weaker: s.detail.get(WEAKER).cloned().unwrap_or_default(), anybody: !judges.are_others })?;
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
        ask_host(tx, s)?;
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
    let known = checking::results(view, view, trunk, w.base_tree)?;
    let checks: Vec<String> = known.get("checks").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|c| {
        Some(format!("{} {}", c.get("name")?.as_str()?, if c.get("failed").is_some() { "failed" } else { "passed" }))
    }).collect();
    let undone = s.undoes.map(|id| view.get_change(id)).transpose()?;
    let read = format!("Diff: show {} --path .", s.id);
    Ok(reply! {
        "review": format!("{} {}: {}", s.id, called::author(view, &s.agent, &s.detail)?, s.summary),
        "stands_on": landing::stands_on(view, &s)?.map(|before| format!("{before}, lands first (also in your dir, reviewed separately).")),
        "checked_differently": s.detail.get(WEAKER),
        "changed_in_review": s.detail.get(ADDED),
        // A "task" would be the reader's own.
        "for": task.as_ref().map(|t| format!("{} {}", t.id, t.title)),
        "spec": task.as_ref().map(|t| &t.spec),
        "why": &s.why,
        "ruled_out": &s.ruled_out,
        "takes_back": undone.map(|c| called::author(view, &c.agent, &c.detail).map(|by| format!("{} {by}: {}. {}", c.id, c.summary, short(&c.why, 200)))).transpose()?,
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
        merging::check_settled(tx, &w, text)?;
        let seen = seen(tx, &w)?;
        let repaired = work::edited(tx, &w)?;
        if a.verdict == Verdict::Approve {
            let anybody = seen.anybody;
            let before = seen.of(&s).map(|[_, _, before]| before);
            // Since it was opened, either of the two may have named another model. But nobody has read it for
            // nothing because somebody else has come.
            let mut judges = Judges::of(tx, &s)?;
            judges.are_others &= !(anybody && before.is_some());
            if let Some(unfit) = judges.unfit(tx, ctx.who)? {
                let error = unfit.error(id, ctx.who);
                let repair = if repaired.is_empty() { String::new() } else { goes_back(tx, &s, &w)? };
                work::close(tx, &w, WorkState::Closed)?;
                return Ok(reply! { "not_given": &error.message, "your_repair": repair, "next": &error.next });
            }
            let Some(before) = before else { return look_again(tx, ctx.who, &s, &w) };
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
    let has_seen = tx.first::<Workspace>("INDEXED BY workspaces_review WHERE review = ?1 AND agent = ?2 ORDER BY id DESC LIMIT 1", (id, &who.name))?.map(|w| seen(tx, &w)).transpose()?;
    let has_seen = has_seen.and_then(|seen| seen.of(&s)).is_some();
    let is_fit = Judges::of(tx, &s)?.unfit(tx, who)?.is_none();
    if is_fit && has_seen {
        give(tx, who, id, Verdict::Approve, text, &[])?;
    }
    talk::update(tx, &[&s.agent], id, &format!("{id} \"{}\" is in line again, where it was. {}: {text}", short(&s.summary, 80), who.name), s.task)?;
    tx.ring(Topic::Landing);
    let missing = match approved(tx, &s)? {
        false if !is_fit => " Your own yes can't count for it.".into(),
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

const ASKED_HEARD_SQL: &str = "SELECT ifnull(r.read, r.given) IS NOT NULL FROM receipts r CROSS JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND m.sender = '' AND m.target = ?2 ORDER BY r.message DESC LIMIT 1";

/// Work of this agent in which a reviewer has changed something, as it was told.
fn asked(view: &View, who: &str) -> Result<Option<Submission>> {
    for s in view.all::<Submission>("WHERE agent = ?1 AND state = 'open' AND json_extract(detail, '$.changed_in_review') IS NOT NULL ORDER BY id", (who,))? {
        // A yes is only for what somebody knows of. Whatever is newer comes with this answer.
        let has_heard = view.value::<bool>(ASKED_HEARD_SQL, (who, s.id.to_string()))?;
        if has_heard == Some(true) && called::maker(view, &s.agent, &s.detail)?.is_some() && unseen(view, &s)?.is_some() {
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

const DECIDED_WITHOUT_REST: &str = "INDEXED BY workspaces_all_agent WHERE agent = ?1 AND review IS NOT NULL ORDER BY id DESC LIMIT 1";

/// What an agent was reviewing last, if that was decided before it has said anything.
fn decided_without(view: &View, who: &str) -> Result<Option<Submission>> {
    let last: Option<Workspace> = view.first(DECIDED_WITHOUT_REST, (who,))?;
    let Some(s) = last.and_then(|w| w.review).map(|id| view.submission(id)).transpose()? else { return Ok(None) };
    let has_said = all(view, s.id)?.iter().any(|r| r.agent == who);
    Ok((s.state != Landing::Open && !has_said).then_some(s))
}

const FORGET_FAILED_RUNS_SQL: &str = "UPDATE check_runs INDEXED BY check_runs_failed_work SET forgotten = 1 WHERE NOT forgotten AND (worse OR NOT passed) AND work <> '[]' AND EXISTS (SELECT 1 FROM json_each(work) WHERE value = ?1)";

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
    // What failed before may be what is repaired now.
    tx.run(FORGET_FAILED_RUNS_SQL, (s.id,))?;
    let mut s = tx.submission(s.id)?;
    note_writers(tx, &mut s, w, [w.base_tree, w.tree])?;
    note_weaker(tx, &mut s)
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
    taken::along(tx, w.id, from.id, from.base_tree, &diff_trees(&**tx, from.base_tree, from.tree)?.into_iter().map(|d| (d.path, d.after)).collect())?;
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
    if let Some(host) = host(tx, s)? {
        talk::settled(tx, &talk::any_of(&host), s.id)?;
    }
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

#[cfg(test)]
pub(crate) fn asked_for_test(view: &View, who: &str) -> Result<Option<Submission>> {
    asked(view, who)
}

#[cfg(test)]
pub(crate) fn decided_without_for_test(view: &View, who: &str) -> Result<Option<Submission>> {
    decided_without(view, who)
}

#[cfg(test)]
pub(crate) fn join_for_test(tx: &Tx, s: &Submission, w: &Workspace, before: Hash) -> Result<()> {
    join(tx, s, w, before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Hub;
    use crate::project::Project;
    use knujia_core::objects::EMPTY_TREE;
    use knujia_core::policy::Policy;
    use serde_json::{Map, json};

    fn listed_project() -> (tempfile::TempDir, Hub, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::open(dir.path()).unwrap();
        hub.people.home("pat").unwrap();
        let project = hub.begin("pat", "p").unwrap();
        let place = hub.people.projects_of("pat").unwrap().pop().unwrap();
        hub.people
            .write(|db| {
                db.execute("INSERT INTO people (name, at) VALUES ('eva', 1)", ())?;
                db.execute("INSERT INTO members (project, person, at) VALUES (?1, 'eva', 2)", (place.id,))?;
                Ok(())
            })
            .unwrap();
        (dir, hub, project)
    }

    fn caller(name: &str, owner: &str, model: &str, session: &str, person: bool) -> Caller {
        Caller { name: name.into(), owner: owner.into(), model: model.into(), computer: "c1".into(), session: session.into(), person }
    }

    fn open_submission(tx: &Tx, agent: &str, model: &str, detail: Map<String, Value>) -> Submission {
        let mut w = work::blank(tx, agent).unwrap();
        work::open(tx, &mut w).unwrap();
        let id = SubmissionId(
            tx.insert(
                "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                 VALUES (?1, ?2, ?3, ?4, 1, ?4, ?4, 's', 'w', '', '[]', '[]', 0, 'open', ?5, 1, 1)",
                (w.id, agent, model, *EMPTY_TREE, Json(detail)),
            )
            .unwrap(),
        );
        tx.submission(id).unwrap()
    }

    fn approve(tx: &Tx, s: SubmissionId, agent: &str, model: &str) {
        tx.run(
            "INSERT OR REPLACE INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, ?2, ?3, ?4, 'ok', '[]', 1)",
            (s, agent, model, Verdict::Approve),
        )
        .unwrap();
    }

    #[test]
    fn approval_host_guest_and_next_rules_cover_all_authorship_and_policy_cases() {
        let (_dir, _hub, project) = listed_project();
        let pat = project.meet(&caller("pat", "pat", "", "s_pat", true), true).unwrap();
        let eva = project.meet(&caller("eva", "eva", "", "s_eva", true), true).unwrap();
        let a1 = project.meet(&caller("a1", "pat", "claude-opus-5-6", "s_a1", false), true).unwrap();
        let a2 = project.meet(&caller("a2", "pat", "gpt-6.3-astra", "s_a2", false), true).unwrap();
        let a2_twin = project.meet(&caller("a2_twin", "pat", "gpt-6.3-astra", "s_a2", false), true).unwrap();
        let a3 = project.meet(&caller("a3", "pat", "gemini-4-neon", "s_a3", false), true).unwrap();
        let g1 = project.meet(&caller("g1", "eva", "claude-opus-5-6", "s_g1", false), true).unwrap();
        let g2 = project.meet(&caller("g2", "eva", "gpt-6.3-astra", "s_g2", false), true).unwrap();
        let _ = (&pat, &eva, &a1, &a2_twin, &a3, &g1);

        let subs = project
            .write(|tx| {
                // 0: plain bot by pat
                let s0 = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                // 1: owner person submission
                let s1 = open_submission(tx, "pat", "", Map::new());
                // 2: guest person submission
                let s2 = open_submission(tx, "eva", "", Map::new());
                // 3: guest bot submission
                let s3 = open_submission(tx, "g1", "claude-opus-5-6", Map::new());
                // 4: git origin submission (even if agent name is pat)
                let mut d4 = Map::new();
                d4.insert("origin".into(), json!({ "commit": "abc" }));
                let s4 = open_submission(tx, "pat", "", d4);
                // 5: weaker checks submission by a1
                let mut d5 = Map::new();
                d5.insert(WEAKER.into(), json!(["deleted test"]));
                let s5 = open_submission(tx, "a1", "claude-opus-5-6", d5);
                // 6: submission with writers = ["a2"]
                let mut d6 = Map::new();
                d6.insert(WRITERS.into(), json!(["a2"]));
                let s6 = open_submission(tx, "a1", "claude-opus-5-6", d6);
                // 7: submission with malformed writers JSON (treated as empty)
                let mut d7 = Map::new();
                d7.insert(WRITERS.into(), json!(["a2", 42]));
                let s7 = open_submission(tx, "a1", "claude-opus-5-6", d7);
                // 8: submission with reviewer repair (unseen by a2)
                let mut d8 = Map::new();
                d8.insert(ADDED.into(), json!([{ "by": "a2", "edits": ["a.rs"] }]));
                let s8 = open_submission(tx, "a1", "claude-opus-5-6", d8);
                approve(tx, s8.id, "a2", "gpt-6.3-astra");
                // 9: submission approved by two names in the same session (counts as 1)
                let s9 = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                approve(tx, s9.id, "a2", "gpt-6.3-astra");
                approve(tx, s9.id, "a2_twin", "gpt-6.3-astra");
                // 10: submission approved by a person (overrides approvals count)
                let s10 = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                approve(tx, s10.id, "pat", "");
                // 11: weaker submission with repair by a2, author offline later
                let mut d11 = Map::new();
                d11.insert(WEAKER.into(), json!(["deleted test"]));
                d11.insert(ADDED.into(), json!([{ "by": "a2", "edits": ["b.rs"] }]));
                let s11 = open_submission(tx, "a1", "claude-opus-5-6", d11);
                approve(tx, s11.id, "a2", "gpt-6.3-astra");
                Ok(vec![s0, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11])
            })
            .unwrap();

        // approvals = 0: only WEAKER submissions need review; guests with plain work still pass if approvals = 0.
        project.set_policy(Policy { approvals: 0, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                let got: Vec<bool> = subs.iter().map(|s| approved(view, s)).collect::<Result<_>>()?;
                assert_eq!(got, vec![true, true, true, true, true, false, true, true, true, true, true, false]);
                let hosts: Vec<Option<String>> = subs.iter().map(|s| host(view, s)).collect::<Result<_>>()?;
                assert_eq!(hosts[0], None);
                assert_eq!(hosts[1], None);
                assert_eq!(hosts[2].as_deref(), Some("pat"));
                assert_eq!(hosts[3].as_deref(), Some("pat"));
                assert_eq!(hosts[4], None);
                assert!(of_guests(view)?.is_empty());
                let mut ctx = ReviewContext::new(view);
                assert!(!ctx.is_new(view, &subs[1], &["The check test ran 1 tests".into()])?);
                assert!(ctx.is_new(view, &subs[2], &["The check test ran 1 tests".into()])?);
                assert!(ctx.is_new(view, &subs[0], &["The check test ran 1 tests".into()])?);
                assert!(!ctx.is_new(view, &subs[0], &[])?);
                Ok(())
            })
            .unwrap();

        // approvals = 1: s1 (owner person), s9 (1 session approval), s10 (person approval) pass;
        // s8 & s11 wait on unseen repair; s2 & s3 appear in of_guests.
        project.set_policy(Policy { approvals: 1, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                let got: Vec<bool> = subs.iter().map(|s| approved(view, s)).collect::<Result<_>>()?;
                assert_eq!(got, vec![false, true, false, false, false, false, false, false, false, true, true, false]);
                let guest_ids: Vec<SubmissionId> = of_guests(view)?.into_iter().map(|s| s.id).collect();
                assert_eq!(guest_ids, vec![subs[2].id, subs[3].id]);
                // g2 (guest's bot) cannot review guest work s2/s3, so next skips to owner's work s0.
                assert_eq!(next(view, &g2)?, Some(subs[0].id));
                // a2 is in s6's writers, so unfit for s6, but valid for s0 and malformed s7.
                assert!(Judges::of(view, &subs[6])?.unfit(view, &a2)?.is_some());
                assert!(Judges::of(view, &subs[7])?.unfit(view, &a2)?.is_none());
                // a1 (pat's bot) is first offered oldest guest submission s2, and is also fit to confirm repair on s8.
                assert_eq!(next(view, &a1)?, Some(subs[2].id));
                let j8 = Judges::of(view, &subs[8])?;
                assert!(j8.unfit(view, &a1)?.is_none());
                assert!(is_for_author(view, &subs[8], &j8)?);
                Ok(())
            })
            .unwrap();

        // approvals = 2: s9 (same-session twin) now fails; s10 (person) still passes.
        project.set_policy(Policy { approvals: 2, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                let got: Vec<bool> = subs.iter().map(|s| approved(view, s)).collect::<Result<_>>()?;
                assert_eq!(got, vec![false, true, false, false, false, false, false, false, false, false, true, false]);
                Ok(())
            })
            .unwrap();

        // Ghost reviewer (not in agents table) seeing s8 clears unseen, and second distinct session approves s9.
        project
            .write(|tx| {
                approve(tx, subs[8].id, "ghost", "");
                approve(tx, subs[9].id, "a3", "gemini-4-neon");
                Ok(())
            })
            .unwrap();
        project.set_policy(Policy { approvals: 1, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                assert!(approved(view, &subs[8])?, "ghost reviewer clears unseen");
                Ok(())
            })
            .unwrap();
        project.set_policy(Policy { approvals: 2, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                assert!(approved(view, &subs[9])?, "two distinct sessions satisfy approvals=2");
                Ok(())
            })
            .unwrap();

        // With approvals = 0 and everyone else offline except a2 (who repaired s11), s11's unseen repair no longer blocks.
        project.let_pass(crate::team::PATIENCE);
        project.meet(&a2, true).unwrap();
        project.set_policy(Policy { approvals: 0, ..Policy::default() }).unwrap();
        project
            .read(|view| {
                assert!(approved(view, &subs[11])?, "weaker unseen repair passes when only repairer is online and author is gone");
                Ok(())
            })
            .unwrap();
    }

    /// Reference implementation mirroring the original unbatched `approved` logic directly from SQL.
    fn reference_approved(view: &View, s: &Submission) -> Result<bool> {
        let policy = view.project.policy();
        let author_raw = called::maker(view, &s.agent, &s.detail)?;
        let people = view.project.people()?;
        let ref_host = author_raw.as_ref().and_then(|a| {
            let mut it = people.iter();
            let owner = it.next()?;
            it.any(|g| g == person_of(a)).then(|| owner.clone())
        });
        let by_person = author_raw.as_ref().is_some_and(|a| a.person) && ref_host.is_none();
        if policy.approvals == 0 && !s.detail.contains_key(WEAKER) || by_person {
            return Ok(true);
        }
        let team: Vec<Agent> = view.all::<Agent>("WHERE NOT person", ())?.into_iter().filter(|a| view.project.is_here(&a.name)).collect();
        let is_pushed = s.detail.contains_key("origin");
        let named = |a: Agent| if s.model.is_empty() { a } else { Agent { model: s.model.clone(), ..a } };
        let author = view.agent(&s.agent)?.filter(|_| !is_pushed).map(named);
        let writers: Vec<Agent> = view.all("WHERE name IN (SELECT value FROM json_each(?1))", (Json(names(s)),))?;
        let given: Vec<Agent> = view.all("WHERE name IN (SELECT agent FROM reviews WHERE submission = ?1 AND verdict = ?2) AND name <> ?3", (s.id, Verdict::Approve, &s.agent))?;
        let mut judges = Judges {
            writers,
            given,
            here: vec![],
            host: ref_host,
            are_others: false,
            is_alone: team.iter().all(|a| author.as_ref().map_or(a.name == s.agent, |author| is_one(a, author))),
            author_is_here: !is_pushed && team.iter().any(|a| a.name == s.agent),
            unseen: unseen(view, s)?,
            author,
        };
        let may: Vec<&Agent> = team.iter().filter(|a| a.name != s.agent && judges.wrote(a).is_none()).collect();
        let others: Vec<&Agent> = may.iter().filter(|a| judges.author.as_ref().is_some_and(|author| is_other(a, author, judges.host.is_some()))).copied().collect();
        let are_others = others.iter().any(|a| !judges.has_said_yes(a));
        judges.here = if are_others || judges.host.is_some() { others } else { may }.into_iter().cloned().collect();
        judges.are_others = are_others;
        Ok(approved_by_policy(&policy, s, &judges))
    }

    #[test]
    fn review_context_matches_reference_implementation_across_all_edge_cases() {
        let (_dir, _hub, project) = listed_project();
        for (name, owner, model, session, person) in [
            ("pat", "pat", "", "sp", true),
            ("eva", "eva", "", "se", true),
            ("a1", "pat", "claude-opus-5-6", "s1", false),
            ("a2", "pat", "gpt-6.3-astra", "s2", false),
            ("a2b", "pat", "gpt-6.3-astra", "s2", false),
            ("a3", "pat", "gemini-4-neon", "s3", false),
            ("g1", "eva", "claude-opus-5-6", "sg1", false),
        ] {
            project.meet(&caller(name, owner, model, session, person), true).unwrap();
        }
        let subs = project
            .write(|tx| {
                let mut list = vec![
                    open_submission(tx, "a1", "claude-opus-5-6", Map::new()),
                    open_submission(tx, "pat", "", Map::new()),
                    open_submission(tx, "eva", "", Map::new()),
                    open_submission(tx, "g1", "claude-opus-5-6", Map::new()),
                ];
                let mut git_d = Map::new();
                git_d.insert("origin".into(), json!({ "commit": "123" }));
                list.push(open_submission(tx, "pat", "", git_d));
                let mut weak_d = Map::new();
                weak_d.insert(WEAKER.into(), json!(["less"]));
                list.push(open_submission(tx, "a1", "claude-opus-5-6", weak_d.clone()));
                let mut weak_added = weak_d.clone();
                weak_added.insert(ADDED.into(), json!([{ "by": "a2", "edits": ["x.rs"] }]));
                let s_wa = open_submission(tx, "a1", "claude-opus-5-6", weak_added);
                approve(tx, s_wa.id, "a2", "gpt-6.3-astra");
                list.push(s_wa);
                let mut writer_d = weak_d;
                writer_d.insert(WRITERS.into(), json!(["a2", "a3"]));
                let s_wr = open_submission(tx, "a1", "claude-opus-5-6", writer_d);
                approve(tx, s_wr.id, "a2", "gpt-6.3-astra");
                list.push(s_wr);
                let s_twin = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                approve(tx, s_twin.id, "a2", "gpt-6.3-astra");
                approve(tx, s_twin.id, "a2b", "gpt-6.3-astra");
                list.push(s_twin);
                let s_person = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                approve(tx, s_person.id, "pat", "");
                list.push(s_person);
                let s_guest_weak = open_submission(tx, "g1", "claude-opus-5-6", {
                    let mut m = Map::new();
                    m.insert(WEAKER.into(), json!(["less"]));
                    m
                });
                list.push(s_guest_weak);
                // Closed/landed submission with approval to exercise non-open fallback path.
                let s_closed = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                approve(tx, s_closed.id, "a2", "gpt-6.3-astra");
                tx.run("UPDATE submissions SET state = 'landed' WHERE id = ?1", (s_closed.id,))?;
                list.push(tx.submission(s_closed.id)?);
                Ok(list)
            })
            .unwrap();

        for online_subset in [0u8, 1, 2] {
            if online_subset == 1 {
                // Only a2 online (a1 gone).
                project.let_pass(crate::team::PATIENCE);
                project.meet(&caller("a2", "pat", "gpt-6.3-astra", "s2", false), true).unwrap();
            } else if online_subset == 2 {
                // Only a1 online (author alone!).
                project.let_pass(crate::team::PATIENCE);
                project.meet(&caller("a1", "pat", "claude-opus-5-6", "s1", false), true).unwrap();
            }
            for approvals in [0u32, 1, 2] {
                project.set_policy(Policy { approvals, ..Policy::default() }).unwrap();
                project
                    .read(|view| {
                        let mut ctx = ReviewContext::new(view);
                        let fewer = vec!["The check test ran 1 tests".into()];
                        for s in &subs {
                            let expected = reference_approved(view, s)?;
                            assert_eq!(ctx.approved(view, s)?, expected, "batch approved mismatch for {} (approvals={approvals}, online={online_subset})", s.id);
                            assert_eq!(approved(view, s)?, expected, "single approved mismatch for {} (approvals={approvals}, online={online_subset})", s.id);
                            assert_eq!(ctx.host(view, s)?, host(view, s)?, "host mismatch for {}", s.id);
                            assert_eq!(ctx.is_new(view, s, &fewer)?, ReviewContext::single(view).is_new(view, s, &fewer)?, "is_new mismatch for {}", s.id);
                        }
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }

    /// Verbatim copy of original `reviews::asked` for differential equivalence tests.
    fn asked_original(view: &View, who: &str) -> Result<Option<Submission>> {
        for s in view.all::<Submission>("WHERE agent = ?1 AND state = 'open' AND json_extract(detail, '$.changed_in_review') IS NOT NULL ORDER BY id", (who,))? {
            let has_heard = view.value::<bool>(
                "SELECT ifnull(r.read, r.given) IS NOT NULL FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND m.sender = '' AND m.target = ?2 ORDER BY m.id DESC LIMIT 1",
                (who, s.id.to_string()),
            )?;
            if has_heard == Some(true) && called::maker(view, &s.agent, &s.detail)?.is_some() && unseen(view, &s)?.is_some() {
                return Ok(Some(s));
            }
        }
        Ok(None)
    }

    /// Verbatim copy of original `reviews::decided_without` for differential equivalence tests.
    fn decided_without_original(view: &View, who: &str) -> Result<Option<Submission>> {
        let last: Option<Workspace> = view.first("WHERE agent = ?1 AND review IS NOT NULL ORDER BY id DESC LIMIT 1", (who,))?;
        let Some(s) = last.and_then(|w| w.review).map(|id| view.submission(id)).transpose()? else { return Ok(None) };
        let has_said = all(view, s.id)?.iter().any(|r| r.agent == who);
        Ok((s.state != Landing::Open && !has_said).then_some(s))
    }

    #[test]
    fn asked_decided_without_and_join_match_original_queries() {
        let (_dir, _hub, project) = listed_project();
        project.meet(&caller("pat", "pat", "", "sp", true), true).unwrap();
        project.meet(&caller("a1", "pat", "claude-opus-5-6", "s1", false), true).unwrap();
        project.meet(&caller("a2", "pat", "gpt-6.3-astra", "s2", false), true).unwrap();
        project.meet(&caller("a3", "pat", "gemini-4-neon", "s3", false), true).unwrap();

        let (s_unheard, s_heard, s_re_notified, s_seen_by_other, s_landed, s_changes) = project
            .write(|tx| {
                let mut added = Map::new();
                added.insert(ADDED.into(), json!([{ "by": "a2", "edits": ["a.rs"] }]));

                // s_unheard: open with changed_in_review, only unread & ungiven hub notification -> None
                let s_unheard = open_submission(tx, "a1", "claude-opus-5-6", added.clone());
                let m1 = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'hi', 'said', 1)", (s_unheard.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('a1', ?1, 3)", (m1,))?;

                // s_re_notified: older read notification, THEN newer unread notification -> newest wins (Some(false) -> skipped!)
                let s_re_notified = open_submission(tx, "a1", "claude-opus-5-6", added.clone());
                let m2a = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'old', 'said', 1)", (s_re_notified.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank, given, read) VALUES ('a1', ?1, 3, 'c1', 1)", (m2a,))?;
                let m2b = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'new', 'said', 2)", (s_re_notified.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank) VALUES ('a1', ?1, 3)", (m2b,))?;
                // Non-hub message with same target after m2b must be ignored by `m.sender = ''`.
                let m2c = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('a2', ?1, 'chat', 'said', 3)", (s_re_notified.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank, given, read) VALUES ('a1', ?1, 2, 'c2', 2)", (m2c,))?;

                // s_seen_by_other: heard, but a3 already approved -> unseen is None -> skipped
                let s_seen_by_other = open_submission(tx, "a1", "claude-opus-5-6", added.clone());
                approve(tx, s_seen_by_other.id, "a2", "gpt-6.3-astra");
                approve(tx, s_seen_by_other.id, "a3", "gemini-4-neon");
                let m3 = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'heard', 'said', 4)", (s_seen_by_other.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES ('a1', ?1, 3, 4)", (m3,))?;

                // s_heard: heard via `given` (read IS NULL, given IS NOT NULL) and still unseen -> MATCH!
                let s_heard = open_submission(tx, "a1", "claude-opus-5-6", added.clone());
                approve(tx, s_heard.id, "a2", "gpt-6.3-astra");
                let m4 = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, 'given', 'said', 5)", (s_heard.id.to_string(),))?;
                tx.run("INSERT INTO receipts (agent, message, rank, given) VALUES ('a1', ?1, 3, 'call-x')", (m4,))?;

                // Submissions for decided_without tests.
                let s_landed = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                tx.run("UPDATE submissions SET state = 'landed' WHERE id = ?1", (s_landed.id,))?;
                let s_changes = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                tx.run("UPDATE submissions SET state = 'changes' WHERE id = ?1", (s_changes.id,))?;
                approve(tx, s_landed.id, "a3", "gemini-4-neon");

                // Review and non-review workspaces for a2 and a3.
                tx.insert(
                    "INSERT INTO workspaces (agent, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('a2', ?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                    (s_landed.id, *EMPTY_TREE),
                )?;
                tx.insert(
                    "INSERT INTO workspaces (agent, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('a2', NULL, 'closed', 1, ?1, ?1, '', '[]', 2, 2)",
                    (*EMPTY_TREE,),
                )?;
                tx.insert(
                    "INSERT INTO workspaces (agent, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('a3', ?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                    (s_landed.id, *EMPTY_TREE),
                )?;
                Ok((s_unheard, s_heard, s_re_notified, s_seen_by_other, s_landed, s_changes))
            })
            .unwrap();
        let _ = (s_unheard, s_re_notified, s_seen_by_other, s_changes);

        project
            .read(|view| {
                for who in ["a1", "a2", "a3", "pat"] {
                    assert_eq!(asked(view, who)?, asked_original(view, who)?, "asked mismatch for {who}");
                    assert_eq!(decided_without(view, who)?, decided_without_original(view, who)?, "decided_without mismatch for {who}");
                }
                assert_eq!(asked(view, "a1")?.map(|s| s.id), Some(s_heard.id));
                assert_eq!(decided_without(view, "a2")?.map(|s| s.id), Some(s_landed.id));
                assert_eq!(decided_without(view, "a3")?, None);
                Ok(())
            })
            .unwrap();

        // Differential test for `join` forgetting failed/worse check_runs across all combinations of
        // (forgotten, passed, worse, work).
        let cases: &[(bool, bool, bool, &str)] = &[
            (false, false, false, "[]"),
            (false, false, false, "[1]"),
            (false, false, false, "[2]"),
            (false, false, false, "[1,2]"),
            (false, false, true, "[1]"),
            (false, true, false, "[1]"),
            (false, true, true, "[1]"),
            (false, true, true, "[]"),
            (true, false, false, "[1]"),
            (true, true, true, "[1]"),
            (true, true, false, "[1]"),
        ];

        let run_case = |use_join: bool| -> Vec<bool> {
            let d = tempfile::tempdir().unwrap();
            let p = Project::open("join_eq", &d.path().join("j.db")).unwrap();
            p.meet(&caller("a1", "pat", "claude-opus-5-6", "s1", false), true).unwrap();
            p.meet(&caller("a2", "pat", "gpt-6.3-astra", "s2", false), true).unwrap();
            p.write(|tx| {
                let s = open_submission(tx, "a1", "claude-opus-5-6", Map::new());
                assert_eq!(s.id, SubmissionId(1));
                let mut rev = Workspace { review: Some(s.id), ..work::blank(tx, "a2")? };
                work::open(tx, &mut rev)?;
                for (i, &(forgotten, passed, worse, work_json)) in cases.iter().enumerate() {
                    tx.run(
                        "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work, worse) VALUES (?1, ?2, 't', ?3, '', 1, ?4, 1, ?5, ?6)",
                        (*EMPTY_TREE, format!("c{i}"), passed, forgotten, work_json, worse),
                    )?;
                }
                if use_join {
                    join(tx, &s, &rev, *EMPTY_TREE)?;
                } else {
                    tx.run("UPDATE check_runs SET forgotten = 1 WHERE (worse OR NOT passed) AND EXISTS (SELECT 1 FROM json_each(work) WHERE value = ?1)", (s.id,))?;
                }
                tx.column::<bool>("SELECT forgotten FROM check_runs ORDER BY id", ())
            })
            .unwrap()
        };

        assert_eq!(run_case(true), run_case(false));
    }

    #[test]
    fn reviews_queries_use_expected_indexes_without_full_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("rev_eqp", &dir.path().join("rev_eqp.db")).unwrap();

        let check = |stage: &str| {
            let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
                project
                    .read(|view| {
                        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                        Ok(rows.into_iter().map(|(_, _, _, d)| d).collect::<Vec<_>>().join("\n"))
                    })
                    .unwrap()
            };

            let asked_plan = eqp(ASKED_HEARD_SQL, &[&"a1", &"S1"]);
            assert!(asked_plan.contains("SEARCH r USING PRIMARY KEY (agent=?)"), "{stage}: {asked_plan}");
            assert!(asked_plan.contains("SEARCH m USING INTEGER PRIMARY KEY"), "{stage}: {asked_plan}");
            assert!(!asked_plan.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {asked_plan}");

            let decided_sql = crate::project::select::<Workspace>(DECIDED_WITHOUT_REST);
            let decided_plan = eqp(&decided_sql, &[&"a1"]);
            assert!(decided_plan.contains("SEARCH workspaces USING INDEX workspaces_all_agent (agent=?)"), "{stage}: {decided_plan}");
            assert!(!decided_plan.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {decided_plan}");

            let join_plan = eqp(FORGET_FAILED_RUNS_SQL, &[&SubmissionId(1)]);
            assert!(join_plan.contains("USING INDEX check_runs_failed_work") || join_plan.contains("USING COVERING INDEX check_runs_failed_work"), "{stage}: {join_plan}");
            assert!(!join_plan.lines().any(|l| l == "SCAN check_runs"), "{stage}: {join_plan}");
        };

        check("empty");
        project
            .write(|tx| {
                for i in 0..200 {
                    tx.run(
                        "INSERT INTO workspaces (agent, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('a1', NULL, 'closed', 1, ?1, ?1, '', '[]', ?2, ?2)",
                        (*EMPTY_TREE, i),
                    )?;
                    tx.run(
                        "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work, worse) VALUES (?1, 't', 'r', 1, '', 1, 0, ?2, '[]', 0)",
                        (*EMPTY_TREE, i),
                    )?;
                    let m = tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES ('', 'S1', 'hi', 'said', ?1)", (i,))?;
                    tx.run("INSERT INTO receipts (agent, message, rank, read) VALUES ('a1', ?1, 3, ?2)", (m, i))?;
                }
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check("populated+ANALYZE");
    }
}
