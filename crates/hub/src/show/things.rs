//! The project at a glance, agents, and everything that has an id.

use super::edits::{between, in_words};
use super::*;
use crate::{called, checking};
use knujia_core::paths::leading;
use knujia_core::time::span;

/// Agents, ids and ranges of changes. What looks like one but isn't there may be something else.
pub fn by_name(look: &Look, what: &str) -> Result<Option<Reply>> {
    if let Some(agent) = agent_named(look.view, what)? {
        return self::agent(look, &agent.name).map(Some);
    }
    by_id(look, what)
}

pub fn by_id(look: &Look, what: &str) -> Result<Option<Reply>> {
    if let Some((from, to)) = what.split_once("..")
        && let Some(Ref::Change(from)) = parse_ref(from)
        && let Some(Ref::Change(to)) = if to.is_empty() { Some(Ref::Change(look.view.head()?.id)) } else { parse_ref(to) }
    {
        return range(look, from.min(to), from.max(to)).map(Some);
    }
    let found = match parse_ref(what) {
        Some(Ref::Task(id)) => task(look, id),
        Some(Ref::Workspace(id)) => look.view.workspace(id).and_then(|w| workspace(look, &w)),
        Some(Ref::Submission(id)) => submission(look, id),
        Some(Ref::Change(id)) => change(look, id),
        Some(Ref::Message(id)) => message(look, id),
        Some(Ref::Checkpoint(id)) => checkpoint(look, id),
        None => return Ok(None),
    };
    // `t1` can be the name of a variable.
    found.map(Some).or_else(|e| if e.is("not_found") { Ok(None) } else { Err(e) })
}

pub fn agent_named(view: &View, name: &str) -> Result<Option<Agent>> {
    talk::named(view, name.trim_start_matches('@'))
}

/// Everybody who is here and works, those first who have just done something, and who is free.
fn working(look: &Look) -> Result<(Vec<(String, Workspace)>, Vec<String>)> {
    let view = look.view;
    let agents: Vec<Agent> = view.all("WHERE NOT person ORDER BY seen DESC LIMIT 200", ())?;
    let (mut working, mut free) = (vec![], vec![]);
    for a in agents.iter().filter(|a| view.project.is_here(&a.name)) {
        match work::current(view, &a.name)? {
            Some(w) => working.push((a.name.clone(), w)),
            None => free.push(a.name.clone()),
        }
    }
    Ok((working, free))
}

fn in_line(view: &View) -> Result<Vec<Submission>> {
    view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())
}

fn say_landing(view: &View, s: &Submission) -> Result<String> {
    Ok(format!("{} {}: {}", s.id, called::author(view, &s.agent, &s.detail)?, one_line(&s.summary, 120)))
}

/// The whole project: who does what, what is about to land, what waits.
pub fn team(look: &Look) -> Result<Reply> {
    let view = look.view;
    // What isn't shown is only counted, so nothing has to be worked out for it.
    const TEAM: usize = 20;
    const OPEN: usize = 10;
    let (working, free) = working(look)?;
    let name = |name: &String| Ok(if *name == look.who.name { format!("{name} (you)") } else { called::with_kind(view, name)? });
    let shown = &working[..working.len().min(TEAM)];
    let summaries = near::glance_edits(view, &shown.iter().map(|(_, w)| w).collect::<Vec<_>>(), 3)?;
    let mut team: Vec<String> = shown
        .iter()
        .zip(summaries)
        .map(|((who, w), edits)| {
            Ok(format!("{}: {}{}", name(who)?, work::doing(view, w)?, if edits.is_empty() { String::new() } else { format!(". Edits {}", one_line(&edits, 300)) }))
        })
        .collect::<Result<_>>()?;
    team.extend(std::iter::repeat_n(String::new(), working.len() - shown.len()));
    if !free.is_empty() {
        team.push(format!("free: {}", some(free.iter().map(name).collect::<Result<Vec<_>>>()?, 10)));
    }
    let open = tasks::untaken(view)?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 5", ())?;
    Ok(reply! {
        "landing": look.fit(first(&in_line(view)?, 8, |s| say_landing(view, s))?, 8, ""),
        "open": look.fit(first(&open, OPEN, |t| tasks::line(view, t, ""))?, OPEN, ""),
        "trunk": look.fit(change_lines(view, &last, 5)?, 5, &look.how("C1..")),
        "not_on_trunk": if look.who.person { vec![] } else { crate::taken::left_for(view, &look.who.name, "")? },
        // The longest comes last, so that it takes no room from what waits for somebody.
        "team": look.fit(team, TEAM, ""),
    })
}

/// How much a glance says, in characters without the names of the fields.
const GLANCE: usize = 1400;

/// What an agent may have to do with: whoever is near it, the newest of the rest, and how to see everything.
pub fn glance(look: &Look) -> Result<Reply> {
    let view = look.view;
    if look.who.person {
        return team(look);
    }
    // Of a small team everybody is said, near or not.
    const NEAR: usize = 6;
    const FEW: usize = 3;
    let (mut working, mut free) = working(look)?;
    working.retain(|(name, _)| *name != look.who.name);
    free.retain(|name| *name != look.who.name);
    let mine = work::current(view, &look.who.name)?;
    let mut ties = near::ties(view, &look.who.name, mine.as_ref(), &working)?;
    // Whoever has just done something comes first among those who are as near.
    let mut order: Vec<usize> = (0..working.len()).collect();
    order.sort_by(|a, b| ties[*b].0.total_cmp(&ties[*a].0));
    let shown = order.iter().filter(|i| ties[**i].0 > 0.0).count().clamp(FEW, NEAR).min(order.len());
    let mut team = vec![];
    for i in &order[..shown] {
        let (name, w) = &working[*i];
        team.push([format!("{}: {}", called::with_kind(view, name)?, one_line(&work::doing(view, w)?, 60)), std::mem::take(&mut ties[*i].1)].concat());
    }
    // The rest only by name: of those that agents write to, more than half are not near them.
    let more: Vec<&String> = order[shown..].iter().map(|i| &working[*i].0).collect();
    let rest = [(more.len(), format!("{} more at work ({})", more.len(), some(&more, 20))), (free.len(), format!("{} free", free.len()))].into_iter().filter(|(n, _)| *n > 0).map(|(_, text)| text).collect::<Vec<_>>();
    // An empty answer would look like one that went wrong.
    let rest = if !rest.is_empty() { Some(format!("{}: show team", rest.join(", "))) } else if shown == 0 { Some("nobody else".into()) } else { None };
    // For whoever has just lost its context.
    let you = mine.as_ref().map(|w| work::doing(view, w)).transpose()?.map(|on| format!("on {}: show me", one_line(&on, 40)));
    look.room.set(GLANCE - [&rest, &you].into_iter().flatten().map(String::len).sum::<usize>().min(GLANCE));
    let mut landing = in_line(view)?;
    let near: Vec<&str> = order[..shown].iter().map(|i| working[*i].0.as_str()).collect();
    landing.sort_by_key(|s| if s.agent == look.who.name { 0 } else if near.contains(&s.agent.as_str()) { 1 } else { 2 });
    let open = tasks::untaken(view)?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 3", ())?;
    // In the order of what matters most, as there may be no room for the rest. What waits would be lost,
    // and everybody at work is in `show team` anyway.
    let left = look.fit(crate::taken::left_for(view, &look.who.name, "")?, 2, "show team");
    let mut team = look.fit(team, NEAR, "");
    team.extend(rest);
    let (trunk, _) = look.portion(change_lines(view, &last, 3)?.iter().map(|line| one_line(line, 90)), 3);
    let landing = look.fit(landing.iter().map(|s| Ok(one_line(&say_landing(view, s)?, 90))).collect::<Result<Vec<_>>>()?, 3, "show team");
    let open = look.fit(open.iter().enumerate().map(|(i, t)| if i < FEW { Ok(one_line(&tasks::line(view, t, "")?, 110)) } else { Ok(String::new()) }).collect::<Result<Vec<_>>>()?, FEW, "show team");
    Ok(reply! { "you": you, "landing": landing, "open": open, "trunk": trunk, "not_on_trunk": left, "team": team })
}

/// `C12 by ann, 3h ago: Search finds messages`
pub fn change_line(view: &View, c: &Change) -> Result<String> {
    let by = if c.agent.is_empty() { String::new() } else { format!(" {}", called::author(view, &c.agent, &c.detail)?) };
    // When a project became public is nobody's business.
    let when = if c.at == 0 { String::new() } else { format!(", {} ago", ago(c.at)) };
    Ok(format!("{}{by}{when}: {}", c.id, one_line(&c.summary, 100)))
}

pub fn change_lines(view: &View, changes: &[Change], most: usize) -> Result<Vec<String>> {
    first(changes, most, |c| change_line(view, c))
}

/// The same for whoever looks, who may be from outside.
pub(super) fn known_lines(look: &Look, changes: &[Change], most: usize) -> Result<Vec<String>> {
    first(changes, most, |c| change_line(look.view, &look.known(c.clone())?))
}

/// The rest is only counted, so nothing has to be worked out for it.
fn first<T>(all: &[T], most: usize, line: impl Fn(&T) -> Result<String>) -> Result<Vec<String>> {
    all.iter().enumerate().map(|(i, one)| if i < most { line(one) } else { Ok(String::new()) }).collect()
}

pub fn agent(look: &Look, name: &str) -> Result<Reply> {
    let view = look.view;
    let silent = view.project.silence(name).as_millis() as i64;
    let mut reply = Reply::default();
    if name != look.who.name {
        reply.put("agent", format!("{}{}", called::with_kind(view, name)?, if view.project.is_here(name) { String::new() } else { format!(", silent for {}", span(silent)) }));
    }
    match work::current(view, name)? {
        Some(w) => reply = reply.and(workspace(look, &w)?),
        None => reply.put("on", "nothing"),
    }
    let last: Vec<Change> = view.all("WHERE agent = ?1 ORDER BY id DESC LIMIT 3", (name,))?;
    reply.put("landed", look.fit(if look.closely { vec![] } else { change_lines(view, &last, 3)? }, 3, ""));
    Ok(reply)
}

/// What somebody is on, and their edits.
fn workspace(look: &Look, w: &Workspace) -> Result<Reply> {
    let state = if w.state == WorkState::Active { String::new() } else { format!(", {}", w.state) };
    let mut reply = reply! { "on": format!("{}: {}{state}", w.id, work::doing(look.view, w)?) };
    if !look.closely {
        reply.put("note", short(&w.note, 1200));
        let last = landing::last(look.view, w.id)?;
        if last.as_ref().is_some_and(|s| s.state == Landing::Open) {
            reply.put("held_up", checking::held_up(look.view, &w.agent)?);
        }
        reply.put("landing", last.and_then(|s| match s.state {
            Landing::Open => Some(format!("{} is in line", s.id)),
            Landing::Collided | Landing::Failed | Landing::Changes => Some(format!("{} came back ({}), start says why", s.id, s.state)),
            _ => None,
        }));
        reply.put("to_settle", w.conflicts.iter().map(|c| leading(&c.path)).collect::<Vec<_>>());
    }
    edits(look, [w.base_tree, w.tree], &w.id.to_string(), &format!("before:{}", w.id), &mut reply)?;
    Ok(reply)
}

/// The difference between two snapshots: in words, or line by line if somebody looks closely, as far
/// as there is room. `of` is what has these edits, and `before` what it had been.
fn edits(look: &Look, [from, to]: [Hash; 2], of: &str, before: &str, reply: &mut Reply) -> Result<()> {
    let mut edits = between(look.view, from, to, |path| look.is_within(path))?;
    edits.sort_by_key(|e| is_test(&e.path, "") || e.path.ends_with(".lock"));
    let mut shown = 0;
    let mut diff = Reply::default();
    if look.closely {
        if edits.is_empty() {
            reply.put("edits", if look.within.is_empty() { "none".into() } else { format!("none in {}", look.within) });
        }
        // The others are at least named.
        let mut left = if edits.len() > 1 { look.room.get() * 3 / 4 } else { look.room.get() }.max(1500);
        let wanted = look.lines.clone().unwrap_or(1..=usize::MAX);
        for e in &edits {
            let (text, next) = e.lines(look.view, &wanted, left, if look.visit.is_some() { "" } else { before })?;
            left = left.saturating_sub(text.len());
            look.room.set(look.room.get().saturating_sub(text.len()));
            diff.put(&e.path, quoted(if text.is_empty() { "no changed lines" } else { &text }));
            shown += 1;
            if let Some(next) = next {
                let end = if *wanted.end() == usize::MAX { String::new() } else { wanted.end().to_string() };
                reply.put("more", look.how_in(of, &format!("{}:{next}-{end}", e.path)));
            }
            if next.is_some() || left < 500 {
                break;
            }
        }
    }
    reply.put("diff", diff);
    let edits = &edits[shown..];
    // Working it all out for a thousand files would only be thrown away.
    let list = in_words(look.view, &edits[..edits.len().min(40)])?.into_iter().chain(edits.iter().skip(40).map(|e| leading(&e.path)));
    reply.put("edits", look.fit(list, 40, &look.how_in(of, edits.last().map_or("", |e| &e.path))));
    Ok(())
}

/// The change that came from a commit. Its hash stands in old texts, and can be cut short as in Git.
pub fn from_commit(view: &View, hash: &str) -> Result<Option<Change>> {
    if !(7..=64).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    // In these words, so that the index finds it.
    view.first("WHERE json_extract(detail, '$.origin.commit') BETWEEN ?1 AND ?1 || 'g' ORDER BY id LIMIT 1", (hash.to_ascii_lowercase(),))
}

pub fn change(look: &Look, id: ChangeId) -> Result<Reply> {
    if id < look.since() {
        return Err(unknown(&id.to_string()));
    }
    let c = look.known(look.view.get_change(id)?)?;
    let before: Option<Hash> = if look.is_first(id) { None } else { look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))? };
    let kind = if c.kind == ChangeKind::Land { String::new() } else { format!(" ({})", c.kind) };
    let mut reply = reply! { "change": format!("{}{kind}", change_line(look.view, &c)?) };
    if !look.closely && look.is_inside() {
        let reviews = c.submission.map(|s| reviews::words(look.view, s)).transpose()?.unwrap_or_default();
        reply.put("reviews", look.fit(reviews.iter().map(|r| short(r, 4000)), 10, ""));
        reply.put("said", said(look, &Ref::Change(id))?);
    }
    told(look, reply, c.task, [&c.why, &c.ruled_out], &c.detail, [before.unwrap_or(*EMPTY_TREE), c.tree], &id.to_string(), &ChangeId(id.0 - 1).to_string())
}

fn submission(look: &Look, id: SubmissionId) -> Result<Reply> {
    let s = look.view.submission(id)?;
    let reply = reply! {
        "submission": format!("{id} {}, {} ago: {}", called::author(look.view, &s.agent, &s.detail)?, ago(s.at), one_line(&s.summary, 100)),
        "state": s.change.map_or_else(|| s.state.to_string(), |c| format!("{} as {c}", s.state)),
        "waits_for": if s.state == Landing::Open { landing::gates(look.view, &s)? } else { vec![] },
        "reviews": if look.closely { vec![] } else { look.fit(reviews::visible(look.view, look.who, &s)?.iter().map(|r| short(r, 4000)), 10, "") },
        "said": if look.closely { vec![] } else { said(look, &Ref::Submission(id))? },
    };
    told(look, reply, s.task, [&s.why, &s.ruled_out], &s.detail, [s.base_tree, s.tree], &id.to_string(), &format!("before:{id}"))
}

/// What somebody landed or wants to land: for what, why, how it went, and the edits.
fn told(look: &Look, mut reply: Reply, task: Option<TaskId>, [why, ruled_out]: [&str; 2], detail: &serde_json::Map<String, serde_json::Value>, trees: [Hash; 2], id: &str, before: &str) -> Result<Reply> {
    if !look.closely {
        if look.is_inside() {
            reply.put("for", task.map(|t| look.view.task(t)).transpose()?.map(|t| format!("{} {}", t.id, one_line(&t.title, 120))));
        }
        reply.put("why", short(why, 800));
        reply.put("ruled_out", short(ruled_out, 400));
        // Passing checks and proof are noise on a landed change; failures keep their output.
        let mut detail = if look.is_inside() { detail.clone() } else { Default::default() };
        ["run", "reviews", MADE_ON, reviews::WRITERS].iter().for_each(|key| _ = detail.shift_remove(*key));
        if !detail.contains_key("output") {
            ["checks", "proof", "numbers"].iter().for_each(|key| _ = detail.shift_remove(*key));
        }
        let most = if detail.contains_key("output") { 2400 } else { 500 };
        reply.put("how_it_went", short(&render(&serde_json::Value::Object(detail)), most));
    }
    look.room.set(look.room.get().saturating_sub(render(&reply.clone().into()).len()));
    edits(look, trees, id, before, &mut reply)?;
    Ok(reply)
}

const SUBPATH_IDS_SQL: &str = "SELECT id FROM paths WHERE path > ?1 AND path < ?2 LIMIT ?3";
const SUBPATH_OVERFLOW_SQL: &str = "SELECT 1 FROM paths WHERE path > ?1 AND path < ?2 LIMIT 1 OFFSET ?3";
const SINGLE_FILE_SQL: &str = "JOIN change_paths c ON c.change = changes.id
     JOIN paths p ON p.id = c.path
     WHERE p.path = ?1 AND c.change > ?2 AND c.change <= ?3
     ORDER BY c.change DESC LIMIT ?4";
const TOP_CHANGE_SQL: &str = "SELECT id FROM changes WHERE id > ?1 AND id <= ?2 ORDER BY id DESC LIMIT 1";
const DIR_EXISTS_SQL: &str = "WHERE EXISTS (
         SELECT 1 FROM change_paths c CROSS JOIN paths p ON p.id = c.path
         WHERE c.change = changes.id AND (p.path = ?1 OR (p.path > ?2 AND p.path < ?3))
     ) AND id > ?4 AND id <= ?5 ORDER BY id DESC LIMIT ?6";
const LATEST_BY_SUBPATHS_SQL: &str = "SELECT p.id, (
         SELECT c.change FROM change_paths c
         WHERE c.path = p.id AND c.change > ?3 AND c.change <= ?4
         ORDER BY c.change DESC LIMIT 1
     ) FROM paths p WHERE p.path > ?1 AND p.path < ?2";
const LATEST_BY_EXACT_SQL: &str = "SELECT c.change, p.id FROM paths p
     JOIN change_paths c ON c.path = p.id
     WHERE p.path = ?1 AND c.change > ?2 AND c.change <= ?3
     ORDER BY c.change DESC LIMIT 1";
const PER_PATH_CHANGES_SQL: &str =
    "SELECT change FROM change_paths WHERE path = ?1 AND change > ?2 AND change <= ?3 ORDER BY change DESC LIMIT ?4";

/// Directories at or below this size go straight to bounded per-path reverse-PK seeks.
const TINY_DIR: usize = 32;
/// Bounds for the recent-change window scanned backward before checking folder size.
const MIN_WINDOW: i64 = 500;
const MAX_WINDOW: i64 = 2_000;
/// Path-count bounds for Phase 2's per-path reverse-PK fallback (scales down when `remaining` is large).
const PER_PATH_MIN: usize = 500;
const PER_PATH_MAX: usize = 2_000;
const PER_PATH_BUDGET: usize = 8_000;

/// The last changes to a file or a directory, after one and up to another.
pub fn changes_in(view: &View, path: &str, after: ChangeId, upto: ChangeId, most: usize) -> Result<Vec<Change>> {
    if most == 0 || after >= upto {
        return Ok(vec![]);
    }
    let limit = i64::try_from(most).unwrap_or(i64::MAX);
    let (lo, hi) = (format!("{path}/"), format!("{path}0"));
    // One covering index scan on `paths(path)` separates single files, tiny folders, and larger directories.
    let subpaths: Vec<i64> = view.column(SUBPATH_IDS_SQL, (&lo, &hi, (TINY_DIR + 1) as i64))?;
    if subpaths.is_empty() {
        return view.all(SINGLE_FILE_SQL, (path, after, upto, limit));
    }
    if subpaths.len() <= TINY_DIR {
        return changes_by_subpaths(view, path, &lo, &hi, after, upto, most);
    }

    // Anchor to the real tip in `(after, upto]` so callers passing `ChangeId(i64::MAX)` still hit the recent window.
    let Some(top): Option<ChangeId> = view.value(TOP_CHANGE_SQL, (after, upto))? else {
        return Ok(vec![]);
    };
    let window = limit.saturating_mul(2).clamp(MIN_WINDOW, MAX_WINDOW);
    let window_start = after.max(ChangeId(top.0.saturating_sub(window)));
    // Phase 1: active directories fill `most` within a handful of recent changes regardless of folder size.
    let mut found: Vec<Change> = view.all(DIR_EXISTS_SQL, (path, &lo, &hi, window_start, top, limit))?;
    if found.len() >= most || window_start <= after {
        return Ok(found);
    }

    // Phase 2: dormant directories either do a single-query per-path latest probe + priority-ordered
    // reverse-PK merge (avoiding long history scans), or continue scanning backward when too large.
    let remaining = most - found.len();
    let per_path_limit = (PER_PATH_BUDGET / remaining.max(1)).clamp(PER_PATH_MIN, PER_PATH_MAX);
    let too_many = view.value::<i64>(SUBPATH_OVERFLOW_SQL, (&lo, &hi, per_path_limit as i64))?.is_some();
    if !too_many {
        found.extend(changes_by_subpaths(view, path, &lo, &hi, after, window_start, remaining)?);
    } else {
        let rest_limit = i64::try_from(remaining).unwrap_or(i64::MAX);
        found.extend(view.all::<Change>(DIR_EXISTS_SQL, (path, &lo, &hi, after, window_start, rest_limit))?);
    }
    Ok(found)
}

/// Collects up to `most` newest distinct changes in `(after, upto]` across `path` and its subpaths.
/// Fetches every path's single newest change in one SQLite query, seeds `top` in memory to raise
/// `floor` immediately, and only probes older touches of the few paths whose `latest > floor`.
fn changes_by_subpaths(view: &View, path: &str, lo: &str, hi: &str, after: ChangeId, upto: ChangeId, most: usize) -> Result<Vec<Change>> {
    let rows: Vec<(i64, Option<ChangeId>)> = view.rows(LATEST_BY_SUBPATHS_SQL, (lo, hi, after, upto))?;
    let mut candidates: Vec<(ChangeId, i64)> = rows.into_iter().filter_map(|(pid, latest)| latest.map(|id| (id, pid))).collect();
    if let Some(exact) = view.row::<(ChangeId, i64)>(LATEST_BY_EXACT_SQL, (path, after, upto))? {
        candidates.push(exact);
    }
    if candidates.is_empty() {
        return Ok(vec![]);
    }
    candidates.sort_unstable_by_key(|a| Reverse(a.0));
    let max_latest = candidates[0].0;

    let mut top: BTreeSet<ChangeId> = BTreeSet::new();
    for &(latest, _) in &candidates {
        if top.len() == most {
            break;
        }
        top.insert(latest);
    }
    let mut floor = if top.len() == most { top.first().copied().unwrap_or(after) } else { after };

    let rest = most - 1;
    let rest_limit = i64::try_from(rest).unwrap_or(i64::MAX);
    if rest > 0 && !(top.len() == most && (max_latest.0 as i128 - floor.0 as i128) < most as i128) {
        for &(latest, pid) in &candidates {
            // Sorted by `latest DESC`: once `latest <= floor`, no remaining path has any change > `floor`.
            if top.len() == most && latest <= floor {
                break;
            }
            if top.insert(latest) && top.len() > most {
                top.pop_first();
            }
            if top.len() == most
                && let Some(&lowest) = top.first()
            {
                floor = lowest;
            }
            if latest > ChangeId(floor.0.saturating_add(1)) {
                let upper = ChangeId(latest.0 - 1);
                for id in view.column::<ChangeId>(PER_PATH_CHANGES_SQL, (pid, floor, upper, rest_limit))? {
                    if top.insert(id) && top.len() > most {
                        top.pop_first();
                    }
                }
                if top.len() == most
                    && let Some(&lowest) = top.first()
                {
                    floor = lowest;
                }
            }
            if top.len() == most && (max_latest.0 as i128 - floor.0 as i128) < most as i128 {
                break;
            }
        }
    }
    top.into_iter().rev().map(|id| view.get_change(id)).collect()
}

/// What happened in between.
fn range(look: &Look, from: ChangeId, to: ChangeId) -> Result<Reply> {
    if from < look.since() {
        return Err(unknown(&from.to_string()));
    }
    let (a, b) = (look.view.get_change(from)?.tree, look.view.get_change(to)?.tree);
    let all = if look.within.is_empty() { look.view.all("WHERE id > ?1 AND id <= ?2 ORDER BY id DESC LIMIT 500", (from, to))? } else { changes_in(look.view, &look.within, from, to, 500)? };
    // What is different in the end needs room, too.
    let mut reply = reply! { "changes": look.fit(known_lines(look, &all, 20)?, 20, &look.how(&format!("{from}..{}", ChangeId(to.0 - 20).max(from)))) };
    edits(look, [a, b], &format!("{from}..{to}"), &from.to_string(), &mut reply)?;
    Ok(reply)
}

fn task(look: &Look, id: TaskId) -> Result<Reply> {
    let view = look.view;
    let t = view.task(id)?;
    let mut reply = tasks::describe(view, &t, &look.who.name)?;
    reply.put("task", format!("{}, {} ago", tasks::line(view, &t, "")?, ago(t.at)));
    reply.put("spec", short(&t.spec, 3000));
    let needs: Vec<Task> = view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 ORDER BY tasks.id LIMIT 50", (id,))?;
    reply.put("needs", look.fit(needs.iter().map(|t| tasks::line(view, t, "")).collect::<Result<Vec<_>>>()?, 12, ""));
    let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 20", (id,))?;
    reply.put("landed", look.fit(change_lines(view, &landed, 8)?, 8, ""));
    Ok(reply)
}

/// What was said about something, as far as there is room, the newest first to come.
fn said(look: &Look, thing: &Ref) -> Result<Vec<String>> {
    lines(look, &chat::about_thing(look.view, thing)?, 10, &look.how(&thing.to_string()))
}

/// The whole chat, or what was said before a message.
pub fn chat(look: &Look, before: Option<MessageId>) -> Result<Reply> {
    const PAGE: usize = 20;
    // One more than are shown says that there are more.
    let mut messages = chat::messages(look.view, before, PAGE + 1)?;
    messages.reverse();
    let (mut shown, left) = look.portion(old_lines(look, &messages)?, PAGE);
    if let Some(oldest) = shown.len().checked_sub(1).map(|last| messages[last].id) {
        // Whatever there was no room for is still news.
        *look.heard.borrow_mut() = messages[..shown.len()].iter().map(|m| m.id).collect();
        if left > 0 {
            shown.push(format!("older: {}", look.how(&format!("chat:{oldest}"))));
        }
    }
    shown.reverse();
    Ok(reply! { "chat": shown })
}

/// A message with what it answers and what was answered.
fn message(look: &Look, id: MessageId) -> Result<Reply> {
    let m = look.view.message(id)?;
    look.heard.borrow_mut().push(id);
    let line = |m: &Message, most| talk::line(look.view, m, &look.who.name, most);
    let replies: Vec<Message> = look.view.all("WHERE reply_to = ?1 ORDER BY id LIMIT 50", (id,))?;
    Ok(reply! {
        "answers": m.reply_to.map(|id| look.view.message(id)).transpose()?.map(|m| line(&m, 600)).transpose()?,
        "message": line(&m, talk::MOST_LETTERS)?,
        "points_at": points::with(look.view, &m, &look.who.name, 4 * ROOM)?.trim_start(),
        "files": points::files(look.view, id)?,
        "replies": look.fit(replies.iter().map(|m| line(m, 600)).collect::<Result<Vec<_>>>()?, 20, ""),
    })
}

/// The newest of these messages that there is room for, in the order in which they were said.
fn lines(look: &Look, messages: &[Message], most: usize, more: &str) -> Result<Vec<String>> {
    let mut lines = look.fit(old_lines(look, messages.iter().rev().take(most + 1))?, most, more);
    lines.reverse();
    Ok(lines)
}

fn old_lines<'m>(look: &Look, messages: impl IntoIterator<Item = &'m Message>) -> Result<Vec<String>> {
    messages.into_iter().map(|m| talk::line(look.view, m, &look.who.name, talk::MOST_OF_OLD)).collect()
}

/// An earlier state of some work, and what is different now.
fn checkpoint(look: &Look, id: CheckpointId) -> Result<Reply> {
    let k = look.view.checkpoint(id)?;
    let w = look.view.workspace(k.workspace)?;
    let mut reply = reply! { "save": format!("{id} of {} ({}), {} ago. Edits since then:", w.agent, w.id, ago(k.at)), "note": short(&k.note, 800) };
    edits(look, [k.tree, w.tree], &id.to_string(), &id.to_string(), &mut reply)?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Project, Tx};
    use knujia_core::time::now;

    fn explain(view: &View, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params).unwrap();
        rows.into_iter().map(|(_, _, _, detail)| detail).collect()
    }

    /// Verbatim specification query used as the oracle for differential equivalence tests.
    fn reference_changes_in(view: &View, path: &str, after: ChangeId, upto: ChangeId, most: usize) -> Vec<Change> {
        if most == 0 || after >= upto {
            return vec![];
        }
        view.all(
            "WHERE id > ?2 AND id <= ?3
               AND EXISTS (
                   SELECT 1 FROM change_paths c JOIN paths p ON p.id = c.path
                   WHERE c.change = changes.id
                     AND (p.path = ?1 OR (p.path > ?1 || '/' AND p.path < ?1 || '0'))
               )
             ORDER BY id DESC LIMIT ?4",
            (path, after, upto, i64::try_from(most).unwrap_or(i64::MAX)),
        )
        .unwrap()
    }

    fn seed_changes(tx: &Tx, count: i64) {
        let empty = *EMPTY_TREE;
        let at = now();
        tx.run(
            "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at)
             SELECT i, ?2, ?2, 'land', 'ann', 'claude', printf('Change %d', i), 'why', '', '', '{}', ?3 + i FROM n",
            (count + 1, empty, at),
        )
        .unwrap();
    }

    fn touch(tx: &Tx, change: i64, path: &str) {
        let pid = tx.path_id(path).unwrap();
        tx.run("INSERT OR IGNORE INTO change_paths (path, change, moved_from) VALUES (?1, ?2, NULL)", (pid, change)).unwrap();
    }

    fn assert_equiv(view: &View, path: &str, after: ChangeId, upto: ChangeId, most: usize, ctx: &str) {
        let expected = reference_changes_in(view, path, after, upto, most);
        let actual = changes_in(view, path, after, upto, most).unwrap();
        // Verify strict descending order and zero duplicates explicitly.
        for pair in actual.windows(2) {
            assert!(pair[0].id > pair[1].id, "not strictly descending ({ctx}): {:?} <= {:?}", pair[0].id, pair[1].id);
        }
        assert_eq!(actual, expected, "mismatch for path={path:?} after={after} upto={upto} most={most} ({ctx})");
    }

    #[test]
    fn changes_in_matches_reference_across_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .write(|tx| {
                seed_changes(tx, 40);
                // Path prefix collisions around '/' (0x2F) and '0' (0x30).
                touch(tx, 2, "foo");
                touch(tx, 3, "foo-bar");
                touch(tx, 4, "foo.rs");
                touch(tx, 5, "foo_bar");
                touch(tx, 6, "foo0");
                touch(tx, 7, "foo0/inside.rs");
                touch(tx, 8, "foo/");
                touch(tx, 9, "foo/bar");
                touch(tx, 10, "foo/bar/baz.rs");
                // Same change touches multiple files in the same directory (must deduplicate).
                touch(tx, 11, "foo/a.rs");
                touch(tx, 11, "foo/b.rs");
                touch(tx, 11, "foo/bar/c.rs");
                // File-turned-directory-turned-file history.
                touch(tx, 12, "pkg");
                touch(tx, 15, "pkg");
                touch(tx, 18, "pkg/lib.rs");
                touch(tx, 20, "pkg/sub/mod.rs");
                touch(tx, 20, "pkg/lib.rs");
                touch(tx, 25, "pkg");
                touch(tx, 30, "pkg/new.rs");
                // Single heavily-edited file.
                for c in (2..=40).step_by(2) {
                    touch(tx, c, "hot.rs");
                }
                // Special characters and UTF-8.
                touch(tx, 13, "a%b/one.rs");
                touch(tx, 14, "a_b/two.rs");
                touch(tx, 16, "a'b/three.rs");
                touch(tx, 17, "café/résumé.rs");
                touch(tx, 19, "/leading_slash.rs");
                touch(tx, 21, "");
                // Bulk commit tying every file's `latest`, with staggered older touches underneath.
                for i in 1..=6 {
                    touch(tx, 39, &format!("bulk/f{i}.rs"));
                    touch(tx, 30 + i, &format!("bulk/f{i}.rs"));
                }
                // Single hot file inside a directory whose other files are much older.
                touch(tx, 38, "skew/hot.rs");
                touch(tx, 37, "skew/hot.rs");
                touch(tx, 36, "skew/hot.rs");
                touch(tx, 5, "skew/cold.rs");
                // Path present in `paths` table with zero rows in `change_paths`.
                let _ = tx.path_id("ghost.rs").unwrap();
                let _ = tx.path_id("ghost_dir/never_touched.rs").unwrap();
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let paths = [
                    "foo",
                    "foo-bar",
                    "foo.rs",
                    "foo_bar",
                    "foo0",
                    "foo/",
                    "foo/bar",
                    "pkg",
                    "pkg/lib.rs",
                    "hot.rs",
                    "a%b",
                    "a_b",
                    "a'b",
                    "café",
                    "",
                    "ghost.rs",
                    "ghost_dir",
                    "bulk",
                    "skew",
                    "nonexistent",
                    "nonexistent/file.rs",
                ];
                let bounds = [
                    (ChangeId(0), ChangeId(41)),
                    (ChangeId(0), ChangeId(i64::MAX)),
                    (ChangeId(-10), ChangeId(i64::MAX)),
                    (ChangeId(0), ChangeId(0)),
                    (ChangeId(10), ChangeId(10)),
                    (ChangeId(25), ChangeId(10)),
                    (ChangeId(10), ChangeId(20)),
                    (ChangeId(11), ChangeId(11)),
                    (ChangeId(11), ChangeId(12)),
                    (ChangeId(40), ChangeId(41)),
                    (ChangeId(41), ChangeId(100)),
                ];
                for path in paths {
                    for &(after, upto) in &bounds {
                        for most in [0, 1, 2, 3, 10, 500] {
                            assert_equiv(view, path, after, upto, most, "edge_cases");
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn changes_in_matches_reference_across_window_and_path_thresholds() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .write(|tx| {
                // 1,600 changes (C2..=C1601) so window = 500 splits history cleanly.
                seed_changes(tx, 1_600);
                // Active medium dir (80 files): touched frequently including within recent 500 window.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 80)
                     INSERT INTO paths (path) SELECT printf('active/f%03d.rs', i) FROM n",
                    (),
                )?;
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 1601)
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT p.id, c.i FROM c
                     JOIN paths p ON p.path = printf('active/f%03d.rs', ((c.i * 7) % 80) + 1)
                     WHERE c.i % 3 = 0",
                    (),
                )?;
                // Partially filled dir (60 files): 1 hit in recent window (C1500), older hits at C100..C400.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60)
                     INSERT INTO paths (path) SELECT printf('partial/f%03d.rs', i) FROM n",
                    (),
                )?;
                touch(tx, 1_500, "partial/f001.rs");
                touch(tx, 400, "partial/f030.rs");
                touch(tx, 350, "partial/f060.rs");
                touch(tx, 100, "partial"); // file-turned-directory!
                // Dormant small dir (10 files): untouched since C200.
                for i in 1..=10 {
                    touch(tx, i * 20, &format!("dormant_small/f{i:02}.rs"));
                }
                // Dormant 650-file dir: untouched since C300.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 650)
                     INSERT INTO paths (path) SELECT printf('dormant_med/f%04d.rs', i) FROM n",
                    (),
                )?;
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 300)
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT p.id, c.i FROM c
                     JOIN paths p ON p.path = printf('dormant_med/f%04d.rs', ((c.i * 13) % 650) + 1)",
                    (),
                )?;
                // Huge 2,200-file dormant dir: untouched since C250 (exercises > per-path threshold fallback).
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2200)
                     INSERT INTO paths (path) SELECT printf('dormant_huge/f%04d.rs', i) FROM n",
                    (),
                )?;
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 250)
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT p.id, c.i FROM c
                     JOIN paths p ON p.path = printf('dormant_huge/f%04d.rs', ((c.i * 17) % 2200) + 1)",
                    (),
                )?;
                touch(tx, 1_550, "dormant_huge/f0001.rs"); // 1 hit in window, rest before C250.
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                for path in ["active", "partial", "dormant_small", "dormant_med", "dormant_huge", "active/f001.rs"] {
                    for &(after, upto) in &[
                        (ChangeId(0), ChangeId(1_601)),
                        (ChangeId(0), ChangeId(i64::MAX)),
                        (ChangeId(100), ChangeId(1_550)),
                        (ChangeId(250), ChangeId(1_500)),
                        (ChangeId(1_200), ChangeId(1_601)),
                    ] {
                        for most in [1, 3, 10, 500] {
                            assert_equiv(view, path, after, upto, most, "thresholds");
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn changes_in_matches_reference_on_random_history() {
        let seed: u64 = 0x5EED_C4A9_E510_0001;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let mut all_paths: Vec<String> = vec!["solo.rs".into(), "morph".into(), "d_tiny".into(), "d_med".into()];
        for i in 0..8 {
            all_paths.push(format!("d_tiny/f{i}.rs"));
        }
        for i in 0..12 {
            all_paths.push(format!("morph/m{i}.rs"));
        }
        for i in 0..60 {
            all_paths.push(format!("d_med/sub{}/f{i}.rs", i % 4));
        }
        for i in 0..20 {
            all_paths.push(format!("d_dormant/f{i}.rs"));
        }

        let n_changes = 1_200_i64;
        project
            .write(|tx| {
                seed_changes(tx, n_changes);
                let path_ids: Vec<i64> = all_paths.iter().map(|p| tx.path_id(p).unwrap()).collect();
                for c in 2..=(n_changes + 1) {
                    let touches = (next_u64() % 4) + 1;
                    for _ in 0..touches {
                        let idx = (next_u64() as usize) % path_ids.len();
                        // Keep d_dormant untouched for the last 700 changes.
                        if all_paths[idx].starts_with("d_dormant/") && c > 500 {
                            continue;
                        }
                        tx.run("INSERT OR IGNORE INTO change_paths (path, change) VALUES (?1, ?2)", (path_ids[idx], c))?;
                    }
                }
                Ok(())
            })
            .unwrap();

        let query_paths = [
            "solo.rs",
            "morph",
            "morph/m0.rs",
            "d_tiny",
            "d_med",
            "d_med/sub0",
            "d_med/sub1",
            "d_dormant",
            "d_dormant/f0.rs",
            "missing",
        ];

        project
            .read(|view| {
                for step in 0..180 {
                    let path = query_paths[(next_u64() as usize) % query_paths.len()];
                    let a = (next_u64() as i64) % (n_changes + 20);
                    let b = match next_u64() % 8 {
                        0 => i64::MAX,
                        1 => a,
                        _ => (next_u64() as i64) % (n_changes + 20),
                    };
                    let most = match next_u64() % 6 {
                        0 => 0,
                        1 => 1,
                        2 => 3,
                        3 => 15,
                        4 => 50,
                        _ => 500,
                    };
                    assert_equiv(view, path, ChangeId(a), ChangeId(b), most, &format!("seed={seed:#x} step={step}"));
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn changes_in_query_plans_avoid_list_subquery_and_temp_btree() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let verify = |project: &Project, phase: &str| {
            project
                .read(|view| {
                    // Subpath probe uses covering unique index on paths(path).
                    let probe = explain(view, SUBPATH_IDS_SQL, ("src/", "src0", (TINY_DIR + 1) as i64));
                    assert!(
                        probe.iter().any(|l| l.contains("SEARCH paths USING COVERING INDEX sqlite_autoindex_paths_1")),
                        "{phase}: expected covering index range seek on paths: {probe:?}"
                    );
                    assert!(probe.iter().all(|l| !l.contains("SCAN ") && !l.contains("TEMP B-TREE")), "{phase}: unexpected scan/sort: {probe:?}");

                    // Overflow probe uses covering unique index on paths(path).
                    let overflow = explain(view, SUBPATH_OVERFLOW_SQL, ("src/", "src0", PER_PATH_MAX as i64));
                    assert!(
                        overflow.iter().any(|l| l.contains("SEARCH paths USING COVERING INDEX sqlite_autoindex_paths_1")),
                        "{phase}: expected covering index range seek on paths overflow probe: {overflow:?}"
                    );
                    assert!(overflow.iter().all(|l| !l.contains("SCAN ") && !l.contains("TEMP B-TREE")), "{phase}: unexpected scan/sort: {overflow:?}");

                    // Single-query latest-by-subpaths probe uses covering paths index + PK reverse seek per path.
                    let latest_sub = explain(view, LATEST_BY_SUBPATHS_SQL, ("src/", "src0", ChangeId(0), ChangeId(49_500)));
                    assert!(
                        latest_sub.iter().any(|l| l.contains("SEARCH p USING COVERING INDEX sqlite_autoindex_paths_1")),
                        "{phase}: expected covering paths index in latest_by_subpaths: {latest_sub:?}"
                    );
                    assert!(
                        latest_sub.iter().any(|l| l.contains("SEARCH c USING PRIMARY KEY (path=? AND change>? AND change<?)")),
                        "{phase}: expected change_paths PK reverse seek in latest_by_subpaths: {latest_sub:?}"
                    );
                    assert!(
                        latest_sub.iter().all(|l| !l.contains("LIST SUBQUERY") && !l.contains("TEMP B-TREE") && !l.contains("SCAN ")),
                        "{phase}: unexpected list subquery/sort/scan in latest_by_subpaths: {latest_sub:?}"
                    );

                    // Exact path latest probe uses covering unique index on paths(path) + change_paths PK.
                    let latest_exact = explain(view, LATEST_BY_EXACT_SQL, ("src", ChangeId(0), ChangeId(49_500)));
                    assert!(
                        latest_exact.iter().any(|l| l.contains("SEARCH p USING COVERING INDEX sqlite_autoindex_paths_1 (path=?)")),
                        "{phase}: expected covering index lookup on paths: {latest_exact:?}"
                    );
                    assert!(
                        latest_exact.iter().any(|l| l.contains("SEARCH c USING PRIMARY KEY (path=? AND change>? AND change<?)")),
                        "{phase}: expected change_paths PK reverse seek in latest_exact: {latest_exact:?}"
                    );
                    assert!(
                        latest_exact.iter().all(|l| !l.contains("LIST SUBQUERY") && !l.contains("TEMP B-TREE") && !l.contains("SCAN ")),
                        "{phase}: unexpected list subquery/sort/scan in latest_exact: {latest_exact:?}"
                    );

                    // Top anchor uses changes INTEGER PRIMARY KEY reverse seek.
                    let top = explain(view, TOP_CHANGE_SQL, (ChangeId(0), ChangeId(i64::MAX)));
                    assert!(
                        top.iter().any(|l| l.contains("SEARCH changes USING INTEGER PRIMARY KEY")),
                        "{phase}: expected PK seek on changes: {top:?}"
                    );
                    assert!(top.iter().all(|l| !l.contains("SCAN ") && !l.contains("TEMP B-TREE")), "{phase}: unexpected scan/sort: {top:?}");

                    // Single-file fast path drives from paths(path) UNIQUE -> change_paths PK (path, change) DESC -> changes PK.
                    let single_sql = format!("SELECT {} FROM changes {SINGLE_FILE_SQL}", Change::COLUMNS);
                    let single = explain(view, &single_sql, ("src/main.rs", ChangeId(0), ChangeId(50_000), 3_i64));
                    assert!(
                        single.iter().any(|l| l.contains("SEARCH p USING COVERING INDEX sqlite_autoindex_paths_1 (path=?)")),
                        "{phase}: expected paths unique lookup: {single:?}"
                    );
                    assert!(
                        single.iter().any(|l| l.contains("SEARCH c USING PRIMARY KEY (path=? AND change>? AND change<?)")),
                        "{phase}: expected change_paths PK reverse seek: {single:?}"
                    );
                    assert!(
                        single.iter().all(|l| !l.contains("LIST SUBQUERY") && !l.contains("TEMP B-TREE") && !l.contains("SCAN ")),
                        "{phase}: unexpected list subquery, temp B-tree, or scan in single-file plan: {single:?}"
                    );

                    // Recent-window directory EXISTS drives from changes PK DESC -> change_paths_change covering index -> paths PK.
                    let window_sql = format!("SELECT {} FROM changes {DIR_EXISTS_SQL}", Change::COLUMNS);
                    let window = explain(view, &window_sql, ("src", "src/", "src0", ChangeId(49_500), ChangeId(50_000), 3_i64));
                    assert!(
                        window.iter().any(|l| l.contains("SEARCH c USING COVERING INDEX change_paths_change (change=?)")),
                        "{phase}: expected change_paths_change covering index: {window:?}"
                    );
                    assert!(
                        window.iter().all(|l| !l.contains("LIST SUBQUERY") && !l.contains("TEMP B-TREE") && !l.contains("SCAN ")),
                        "{phase}: unexpected list subquery, temp B-tree, or scan in window plan: {window:?}"
                    );

                    // Per-path reverse-PK query for tiny and dormant folders.
                    let per_path = explain(view, PER_PATH_CHANGES_SQL, (1_i64, ChangeId(0), ChangeId(49_500), 3_i64));
                    assert!(
                        per_path.iter().any(|l| l.contains("SEARCH change_paths USING PRIMARY KEY (path=? AND change>? AND change<?)")),
                        "{phase}: expected change_paths PK reverse seek: {per_path:?}"
                    );
                    assert!(
                        per_path.iter().all(|l| !l.contains("TEMP B-TREE") && !l.contains("SCAN ")),
                        "{phase}: unexpected sort/scan in per-path plan: {per_path:?}"
                    );
                    Ok(())
                })
                .unwrap();
        };

        verify(&project, "empty_db");

        // Also verify query plans remain optimal after populating data and running ANALYZE.
        project
            .write(|tx| {
                seed_changes(tx, 2_000);
                let main_id = tx.path_id("src/main.rs")?;
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200)
                     INSERT INTO paths (path) SELECT printf('src/f%03d.rs', i) FROM n",
                    (),
                )?;
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 2 FROM c WHERE i < 2000)
                     INSERT OR IGNORE INTO change_paths (path, change) SELECT ?1, i FROM c",
                    (main_id,),
                )?;
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 2001)
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT p.id, c.i FROM c JOIN paths p ON p.path = printf('src/f%03d.rs', (c.i % 200) + 1)",
                    (),
                )?;
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();

        verify(&project, "post_analyze");
    }

    /// Reproducible `--release` benchmark on a realistic 50,000-change project (~250k change_paths rows).
    /// Run with: `cargo test -p knujia-hub --release --lib show::things::tests::bench_changes_in -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_changes_in() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();
        let seed_start = Instant::now();
        let empty = *EMPTY_TREE;
        let now_ms = now();
        let why = "Keep history queries fast without scanning unrelated files across tens of thousands of landed changes.";
        let detail = r#"{"checks":[{"name":"test","passed":true,"ms":940}],"checked_on":"mini"}"#;

        project
            .write(|tx| {
                // 50,000 landed changes (ids 2..=50_001) on top of initial C1.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 50001)
                     INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at)
                     SELECT i, ?1, ?1, 'land', 'ann', 'claude',
                            printf('Land change %d in workspace', i), ?2, '', '', ?3, ?4 - (50002 - i) * 1000
                     FROM n",
                    (empty, why, detail, now_ms),
                )?;

                // 2,000 files under src/: src/main.rs (id 1) + 1,999 files src/mXX/fYYYY.rs (ids 2..=2000).
                tx.run("INSERT INTO paths (id, path) VALUES (1, 'src/main.rs')", ())?;
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                     INSERT INTO paths (id, path)
                     SELECT i, printf('src/m%02d/f%04d.rs', i % 20, i) FROM n",
                    (),
                )?;
                // 10 files under legacy/ (ids 2001..=2010), untouched for 40,000 changes.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10)
                     INSERT INTO paths (id, path) SELECT 2000 + i, printf('legacy/f%02d.rs', i) FROM n",
                    (),
                )?;
                // 600 files under archive/ (ids 2011..=2610), untouched for 20,000 changes.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
                     INSERT INTO paths (id, path) SELECT 2010 + i, printf('archive/f%04d.rs', i) FROM n",
                    (),
                )?;
                // 200 misc files outside src/ (ids 2611..=2810) for non-src changes.
                tx.run(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200)
                     INSERT INTO paths (id, path) SELECT 2610 + i, printf('docs/p%04d.md', i) FROM n",
                    (),
                )?;
                // 1 file-turned-directory path: pkg (id 2811) + pkg/a.rs..pkg/e.rs (ids 2812..=2816).
                tx.run(
                    "INSERT INTO paths (id, path) VALUES
                       (2811, 'pkg'), (2812, 'pkg/a.rs'), (2813, 'pkg/b.rs'),
                       (2814, 'pkg/c.rs'), (2815, 'pkg/d.rs'), (2816, 'pkg/e.rs')",
                    (),
                )?;

                // 5,000 touches on src/main.rs (every 10th change: 11, 21, ..., 50_001).
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 11 UNION ALL SELECT i + 10 FROM c WHERE i < 50001)
                     INSERT OR IGNORE INTO change_paths (path, change) SELECT 1, i FROM c",
                    (),
                )?;
                // 160,000 touches across src/ (4 files per change on 80% of changes: i % 5 != 0).
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 50001),
                     k(o) AS (VALUES (0), (1), (2), (3))
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT 2 + ((c.i * 37 + k.o * 499) % 1999), c.i
                     FROM c CROSS JOIN k
                     WHERE c.i % 5 <> 0",
                    (),
                )?;
                // 5,000 touches in legacy/ across changes 2..=10_000 (dormant for last 40,000 changes).
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 2 FROM c WHERE i < 10000)
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT 2001 + ((c.i / 2) % 10), c.i FROM c",
                    (),
                )?;
                // 60,000 touches in archive/ across changes 2..=30_001 (dormant for last 20,000 changes).
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < 30001),
                     k(o) AS (VALUES (0), (1))
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT 2011 + ((c.i * 29 + k.o * 271) % 600), c.i FROM c CROSS JOIN k",
                    (),
                )?;
                // 20,000 touches in docs/ on the 20% non-src changes (i % 5 == 0).
                tx.run(
                    "WITH RECURSIVE c(i) AS (SELECT 5 UNION ALL SELECT i + 5 FROM c WHERE i < 50000),
                     k(o) AS (VALUES (0), (1))
                     INSERT OR IGNORE INTO change_paths (path, change)
                     SELECT 2611 + ((c.i * 13 + k.o * 97) % 200), c.i FROM c CROSS JOIN k",
                    (),
                )?;
                // File-turned-directory pkg: file touches early, directory touches later.
                tx.run(
                    "INSERT OR IGNORE INTO change_paths (path, change) VALUES
                       (2811, 100), (2811, 500), (2811, 12000),
                       (2812, 20000), (2813, 25000), (2814, 32000), (2815, 40000), (2816, 48000)",
                    (),
                )?;
                Ok(())
            })
            .unwrap();

        let (changes_n, paths_n, cp_n) = project
            .read(|view| {
                Ok((
                    view.value::<i64>("SELECT count(*) FROM changes", ())?.unwrap_or(0),
                    view.value::<i64>("SELECT count(*) FROM paths", ())?.unwrap_or(0),
                    view.value::<i64>("SELECT count(*) FROM change_paths", ())?.unwrap_or(0),
                ))
            })
            .unwrap();
        eprintln!("seeded db in {:?}: changes={changes_n}, paths={paths_n}, change_paths={cp_n}", seed_start.elapsed());
        assert_eq!(changes_n, 50_001);
        assert!(cp_n >= 245_000, "expected ~250k change_paths rows, got {cp_n}");

        let median = |mut times: Vec<Duration>| -> Duration {
            times.sort();
            times[times.len() / 2]
        };

        let head = ChangeId(50_001);
        let scenarios: [(&str, &str, usize, Vec<ChangeId>); 5] = [
            ("active_dir_limit_3", "src", 3, vec![ChangeId(50_001), ChangeId(49_999), ChangeId(49_998)]),
            ("active_dir_limit_500", "src", 500, vec![]),
            ("single_hot_file_limit_3", "src/main.rs", 3, vec![ChangeId(50_001), ChangeId(49_991), ChangeId(49_981)]),
            ("dormant_small_dir_limit_3", "legacy", 3, vec![ChangeId(10_000), ChangeId(9_998), ChangeId(9_996)]),
            ("dormant_large_dir_limit_3", "archive", 3, vec![ChangeId(30_001), ChangeId(30_000), ChangeId(29_999)]),
        ];

        project
            .read(|view| {
                // Print exact query plans on the 50k-change DB.
                eprintln!(
                    "EQP subpath_ids:  {:?}",
                    explain(view, SUBPATH_IDS_SQL, ("src/", "src0", (TINY_DIR + 1) as i64))
                );
                eprintln!(
                    "EQP single_file:  {:?}",
                    explain(view, &format!("SELECT {} FROM changes {SINGLE_FILE_SQL}", Change::COLUMNS), ("src/main.rs", ChangeId(0), head, 3_i64))
                );
                eprintln!(
                    "EQP dir_exists:   {:?}",
                    explain(view, &format!("SELECT {} FROM changes {DIR_EXISTS_SQL}", Change::COLUMNS), ("src", "src/", "src0", ChangeId(49_501), head, 3_i64))
                );
                eprintln!(
                    "EQP latest_sub:   {:?}",
                    explain(view, LATEST_BY_SUBPATHS_SQL, ("archive/", "archive0", ChangeId(0), ChangeId(49_501)))
                );
                eprintln!(
                    "EQP per_path:     {:?}",
                    explain(view, PER_PATH_CHANGES_SQL, (2001_i64, ChangeId(0), ChangeId(49_501), 3_i64))
                );

                // Verify file-turned-directory semantics on the realistic DB too.
                let pkg: Vec<ChangeId> = changes_in(view, "pkg", ChangeId(0), head, 10)?.into_iter().map(|c| c.id).collect();
                assert_eq!(
                    pkg,
                    [48_000, 40_000, 32_000, 25_000, 20_000, 12_000, 500, 100].map(ChangeId),
                    "pkg file-turned-directory mismatch"
                );

                // Warmup page cache.
                for (_, path, most, _) in &scenarios {
                    let _ = changes_in(view, path, ChangeId(0), head, *most)?;
                }

                for (name, path, most, expected_ids) in &scenarios {
                    let mut times = Vec::with_capacity(5);
                    let mut last_ids = vec![];
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let got = changes_in(view, path, ChangeId(0), head, *most)?;
                        times.push(t0.elapsed());
                        last_ids = got.into_iter().map(|c| c.id).collect();
                    }
                    assert_eq!(last_ids.len(), *most, "{name}: expected {most} rows");
                    if !expected_ids.is_empty() {
                        assert_eq!(&last_ids, expected_ids, "{name}: unexpected IDs");
                    }
                    eprintln!("BENCH_MEDIAN {name:<28} {:>10?} (runs: {:?})", median(times.clone()), times);
                }
                Ok(())
            })
            .unwrap();
    }
}
