//! What is live. A page that somebody looks at gets every part of it that changed, as HTML, over one
//! stream (zstd-compressed with flush per event when accepted). The browser closes it when nobody looks.

use crate::change;
use crate::chat;
use crate::overview;
use crate::pack;
use crate::page::{bell, home, part, version};
use crate::pages::{Place, RecentDetail, local_day, page_live, recent_render, team_signature, today_empty_news, today_news, today_pace, today_time_key, today_trouble, today_work};
use crate::task;
use crate::team;
use crate::{StatusCode, ask, header};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use knujia_core::ids::{ChangeId, Ref};
use knujia_core::time::{self, Millis, now, zone};
use knujia_core::{Hash, Result};
use knujia_hub::bell::Bell;
use knujia_hub::people::Place as Found;
use knujia_hub::project::View;
use knujia_hub::view::change::Size;
use knujia_hub::view::task::Purpose;
use knujia_hub::view::{Flow, Mine, ToDo, Why, Worker};
use knujia_hub::{Caller, Hub, Memory, Project, QUIET, Topic};
use maud::Html;
use serde::Deserialize;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::Write as _;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::{Instant, sleep};

/// However much happens, a page changes at most this often.
const CALM: Duration = Duration::from_millis(1000);
/// Some things change only because time goes by: somebody falls asleep.
const ANYWAY: Duration = Duration::from_secs(30);
const HOUR: Millis = 3_600_000;

#[derive(Deserialize)]
pub struct Asked {
    #[serde(default)]
    place: String,
    since: Millis,
    /// Part versions the browser already has ("talk:abc123,names:def456"), so unchanged parts aren't re-sent on connect.
    #[serde(default)]
    v: String,
}

fn topics_for(place: &Place) -> &'static [Topic] {
    match place {
        Place::Today | Place::Team => &[Topic::Events, Topic::Tasks, Topic::Landing],
        Place::Chat(_) | Place::Fold(..) => &[Topic::Chat, Topic::Landing],
        Place::About(_) | Place::Code(_) | Place::Pointed(..) => &[Topic::Landing],
        Place::Thing(..) => &[Topic::Landing, Topic::Tasks, Topic::Chat],
    }
}

/// Result of drawing one tick of a live stream.
struct Drawn {
    parts: Vec<(&'static str, Html)>,
    /// Bell counts captured before reading each project, paired 1:1 with `memories`.
    bells: Vec<u64>,
    /// Updated memories if the watched project list changed.
    memories: Option<Vec<Arc<Memory>>>,
}

/// Per-connection incremental state for one project's `/live` stream (strictly owned by that stream's task).
enum LiveState {
    Today(Option<TodayCache>),
    Thing(Option<ThingCache>),
    Team(Option<TeamCache>),
    Plain(Option<(u64, i64)>),
    Full,
}

impl LiveState {
    fn for_place(place: &Place) -> LiveState {
        match place {
            Place::Today => LiveState::Today(None),
            Place::Thing(..) => LiveState::Thing(None),
            Place::Team => LiveState::Team(None),
            Place::About(_) | Place::Code(_) | Place::Pointed(..) => LiveState::Plain(None),
            Place::Chat(_) | Place::Fold(..) => LiveState::Full,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TodayStamp {
    head: i64,
    undoes: i64,
    uncounted: i64,
    open_tasks: (i64, i64, i64, i64),
    open_subs: (i64, i64, i64),
    open_reviews: i64,
}

struct TodayCache {
    landing: u64,
    tasks: u64,
    bell: u64,
    stamp: TodayStamp,
    time_key: (i64, Millis, i64, bool, bool),
    done_empty: bool,
    /// Loaded lazily if connect fast-path skipped `project.today()` with non-empty waiting tasks.
    waiting: Option<Vec<ToDo>>,
    has_agents: bool,
    team_sig: Hash,
}

struct ThingCache {
    /// Resolved target, or `None` if the ref was 404 and fell back to `code`.
    purpose: Option<Purpose>,
    /// Immutable diff/rename summary cached for `Purpose::Change(id)`.
    size: Option<Size>,
    lines_counted: bool,
    landing: u64,
    tasks: u64,
    chat: u64,
    bell: u64,
    day: i64,
}

struct TeamCache {
    landing: u64,
    tasks: u64,
    events: u64,
    bell: u64,
    landed: (i64, i64, i64),
    hour_bucket: (i64, Millis),
    day: i64,
    flow: Option<Flow>,
    people: Vec<String>,
    has_agents: bool,
    has_active_workers: bool,
}

pub async fn live(
    State(hub): State<Arc<Hub>>,
    Extension(who): Extension<Caller>,
    Extension(found): Extension<Found>,
    headers: HeaderMap,
    Query(asked): Query<Asked>,
) -> Response {
    let place = Place::read(&asked.place);
    let (this, at) = (hub.clone(), found.clone());
    // Nobody has the project in their hands while they only look, so it can be closed.
    let Ok(memory) = ask(move || Ok(this.reach(&at)?.memory.clone())).await else { return StatusCode::NOT_FOUND.into_response() };
    let topics = topics_for(&place);
    let (all, name) = (hub.clone(), who.name.clone());
    let watched = memory.clone();
    let since = asked.since;
    let initial = LiveState::for_place(&place);
    let draw = move |hub: &Hub, state: &mut LiveState, first_tick: bool, rang: bool, known: &HashMap<String, String>| {
        let for_others = hub.origin().is_some();
        match state {
            LiveState::Today(cache) => draw_today(hub, &watched, &found, &who, &place, since, for_others, first_tick, rang, known, cache),
            LiveState::Thing(cache) => draw_thing(hub, &watched, &found, &who, &place, since, for_others, first_tick, rang, known, cache),
            LiveState::Team(cache) => draw_team(hub, &watched, &found, &who, rang, known, cache),
            LiveState::Plain(seen) => draw_plain(hub, &watched, &found, &who, &place, since, for_others, first_tick, known, seen),
            LiveState::Full => {
                let bell_now = watched.bell.now();
                let project = hub.reach(&found)?;
                let parts = page_live(&project, &found, &who, &place, since, for_others)?.parts;
                Ok(Drawn { parts, bells: vec![bell_now], memories: None })
            }
        }
    };
    stream(&headers, &asked.v, topics, vec![memory], all, name, initial, draw)
}

/// O(1) index-only watermark of landed changes, undo submissions, and uncounted changes.
fn landed_stamp(view: &View) -> Result<(i64, i64, i64)> {
    let head = view.value::<Option<i64>>("SELECT max(id) FROM changes", ())?.flatten().unwrap_or(0);
    let undoes = view.value::<i64>("SELECT count(*) FROM submissions WHERE undoes IS NOT NULL AND change IS NOT NULL", ())?.unwrap_or(0);
    let uncounted = view.value::<i64>("SELECT count(*) FROM changes WHERE files IS NULL", ())?.unwrap_or(0);
    Ok((head, undoes, uncounted))
}

/// O(1) index-only watermark of open submissions and reviews on them.
fn open_submissions_stamp(view: &View) -> Result<((i64, i64, i64), i64)> {
    let subs = view.row::<(i64, i64, i64)>("SELECT count(*), coalesce(sum(id), 0), coalesce(max(updated), 0) FROM submissions WHERE state = 'open'", ())?.unwrap_or_default();
    let reviews = view.value::<i64>("SELECT count(*) FROM reviews WHERE submission IN (SELECT id FROM submissions WHERE state = 'open')", ())?.unwrap_or(0);
    Ok((subs, reviews))
}

/// Index-only watermark of everything `project.today()` and `project.pace()` read beyond `project.team()`.
fn today_stamp(project: &Project) -> Result<TodayStamp> {
    project.read(|view| {
        let (head, undoes, uncounted) = landed_stamp(view)?;
        let open_tasks = view.row::<(i64, i64, i64, i64)>("SELECT count(*), coalesce(sum(id), 0), coalesce(sum(priority), 0), coalesce(max(updated), 0) FROM tasks WHERE state = 'open'", ())?.unwrap_or_default();
        let (open_subs, open_reviews) = open_submissions_stamp(view)?;
        Ok(TodayStamp { head, undoes, uncounted, open_tasks, open_subs, open_reviews })
    })
}

fn draw_today(
    hub: &Hub,
    memory: &Arc<Memory>,
    found: &Found,
    who: &Caller,
    place: &Place,
    since: Millis,
    for_others: bool,
    first_tick: bool,
    rang: bool,
    known: &HashMap<String, String>,
    cache: &mut Option<TodayCache>,
) -> Result<Drawn> {
    let (bell_now, [landing, tasks]) = memory.bell.topics([&Topic::Landing, &Topic::Tasks]);
    let time_key = today_time_key(since);
    let base = home(found);

    // Connect fast-path: browser already holds matching versions from the page load just before.
    if first_tick
        && let Some(snap) = recent_render(memory, &who.name, found, place, since, for_others)
        && snap.bell == bell_now
        && snap.today_time == time_key
        && snap.versions.iter().all(|(name, v)| known.get(*name) == Some(v))
        && let RecentDetail::Today { done_empty, waiting_empty, has_agents, team_sig } = snap.detail
    {
        let project = hub.reach(found)?;
        let stamp = today_stamp(&project)?;
        let team = project.team()?;
        let sig = team_signature(&team);
        let trouble = today_trouble(&project, &base);
        if sig == team_sig {
            *cache = Some(TodayCache { landing, tasks, bell: bell_now, stamp, time_key, done_empty, waiting: waiting_empty.then(Vec::new), has_agents, team_sig: sig });
            return Ok(Drawn { parts: vec![("trouble", trouble)], bells: vec![bell_now], memories: None });
        }
        if waiting_empty {
            let has_agents = !team.at_work.is_empty() || !team.free.is_empty();
            let mut parts = vec![("trouble", trouble), ("work", today_work(&team, &[]))];
            if done_empty {
                parts.push(("news", today_empty_news(found, for_others, &team)));
            }
            *cache = Some(TodayCache { landing, tasks, bell: bell_now, stamp, time_key, done_empty, waiting: Some(Vec::new()), has_agents, team_sig: sig });
            return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
        }
    }

    let project = hub.reach(found)?;
    let Some(c) = cache.as_mut() else {
        let stamp = today_stamp(&project)?;
        let (t, team) = (project.today(since)?, project.team()?);
        let done_empty = t.done.is_empty();
        let pace = today_pace(&project, &base, done_empty)?;
        let parts = vec![("trouble", today_trouble(&project, &base)), ("pace", pace), ("work", today_work(&team, &t.waiting)), ("news", today_news(&base, found, for_others, &team, &t))];
        let has_agents = !team.at_work.is_empty() || !team.free.is_empty();
        let team_sig = team_signature(&team);
        *cache = Some(TodayCache { landing, tasks, bell: bell_now, stamp, time_key, done_empty, waiting: Some(t.waiting), has_agents, team_sig });
        return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
    };

    // Idle ANYWAY wakeup with no DB change and no hour/day rollover: only check trouble + agent sleep/presence.
    if !rang && bell_now == c.bell && time_key == c.time_key {
        let mut parts = vec![("trouble", today_trouble(&project, &base))];
        if c.has_agents {
            let team = project.team()?;
            let sig = team_signature(&team);
            c.has_agents = !team.at_work.is_empty() || !team.free.is_empty();
            if sig != c.team_sig {
                c.team_sig = sig;
                let waiting = match &c.waiting {
                    Some(w) => w,
                    None => c.waiting.insert(project.today(since)?.waiting),
                };
                parts.push(("work", today_work(&team, waiting)));
                if c.done_empty {
                    parts.push(("news", today_empty_news(found, for_others, &team)));
                }
            }
        }
        return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
    }

    let stamp = today_stamp(&project)?;
    let landed_changed = landing != c.landing
        || stamp.head != c.stamp.head
        || stamp.undoes != c.stamp.undoes
        || stamp.uncounted != c.stamp.uncounted
        || time_key != c.time_key
        || !known.contains_key("pace")
        || !known.contains_key("news");
    let waiting_changed = landed_changed || tasks != c.tasks || stamp.open_tasks != c.stamp.open_tasks || stamp.open_subs != c.stamp.open_subs || stamp.open_reviews != c.stamp.open_reviews;
    let team = project.team()?;
    let sig = team_signature(&team);
    let mut parts = vec![("trouble", today_trouble(&project, &base))];

    if landed_changed {
        let t = project.today(since)?;
        let done_empty = t.done.is_empty();
        parts.push(("pace", today_pace(&project, &base, done_empty)?));
        parts.push(("work", today_work(&team, &t.waiting)));
        parts.push(("news", today_news(&base, found, for_others, &team, &t)));
        c.done_empty = done_empty;
        c.waiting = Some(t.waiting);
    } else if waiting_changed {
        // Tasks or guest reviews changed, not landed changes: skip expensive `project.pace()`.
        let t = project.today(since)?;
        let done_empty = t.done.is_empty();
        parts.push(("work", today_work(&team, &t.waiting)));
        parts.push(("news", today_news(&base, found, for_others, &team, &t)));
        c.done_empty = done_empty;
        c.waiting = Some(t.waiting);
    } else if sig != c.team_sig || !known.contains_key("work") {
        // Topic::Events only: skip both `project.today()` and `project.pace()`.
        let waiting = match &c.waiting {
            Some(w) => w,
            None => c.waiting.insert(project.today(since)?.waiting),
        };
        parts.push(("work", today_work(&team, waiting)));
        if c.done_empty {
            parts.push(("news", today_empty_news(found, for_others, &team)));
        }
    }

    c.landing = landing;
    c.tasks = tasks;
    c.bell = bell_now;
    c.stamp = stamp;
    c.time_key = time_key;
    c.has_agents = !team.at_work.is_empty() || !team.free.is_empty();
    c.team_sig = sig;
    Ok(Drawn { parts, bells: vec![bell_now], memories: None })
}

fn draw_thing(
    hub: &Hub,
    memory: &Arc<Memory>,
    found: &Found,
    who: &Caller,
    place: &Place,
    since: Millis,
    for_others: bool,
    first_tick: bool,
    rang: bool,
    known: &HashMap<String, String>,
    cache: &mut Option<ThingCache>,
) -> Result<Drawn> {
    let Place::Thing(id, _) = place else {
        let bell_now = memory.bell.now();
        let parts = page_live(&*hub.reach(found)?, found, who, place, since, for_others)?.parts;
        return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
    };
    let (bell_now, [landing, tasks, chat]) = memory.bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Chat]);
    let today = local_day();
    let base = home(found);

    // Connect fast-path: browser already holds matching versions from GET, so skip `project.size()`.
    if first_tick
        && let Some(snap) = recent_render(memory, &who.name, found, place, since, for_others)
        && snap.bell == bell_now
        && snap.day == today
        && snap.versions.iter().all(|(name, v)| known.get(*name) == Some(v))
    {
        match snap.detail {
            RecentDetail::Change { id: cid, lines_counted } => {
                let project = hub.reach(found)?;
                let (said, _) = chat::about(&project, &base, &who.name, &Ref::Change(cid))?;
                *cache = Some(ThingCache { purpose: Some(Purpose::Change(cid)), size: None, lines_counted, landing, tasks, chat, bell: bell_now, day: today });
                return Ok(Drawn { parts: said, bells: vec![bell_now], memories: None });
            }
            RecentDetail::Plain => {
                *cache = Some(ThingCache { purpose: None, size: None, lines_counted: true, landing, tasks, chat, bell: bell_now, day: today });
                return Ok(Drawn { parts: vec![], bells: vec![bell_now], memories: None });
            }
            _ => {}
        }
    }

    let Some(c) = cache.as_mut() else {
        let project = hub.reach(found)?;
        let initial = (|| -> Result<(Vec<(&'static str, Html)>, Option<Purpose>, Option<Size>, bool)> {
            match project.is_for(id)? {
                Purpose::Change(cid) => {
                    let whole = project.whole(cid)?;
                    let size = project.size(cid)?;
                    let lines_counted = size.lines.is_some();
                    let article = change::article(&base, &whole, &size);
                    let (mut parts, _) = chat::about(&project, &base, &who.name, &Ref::Change(cid))?;
                    parts.insert(0, ("change", article));
                    Ok((parts, Some(Purpose::Change(cid)), Some(size), lines_counted))
                }
                Purpose::Handed(sid) => {
                    let page = change::handed(&project, &base, &who.name, sid)?;
                    let landed = project.read(|view| view.value::<Option<ChangeId>>("SELECT change FROM submissions WHERE id = ?1", (sid,)))?.flatten();
                    let (purpose, lines_counted) = match landed {
                        Some(cid) => {
                            let counted = project.read(|view| view.value::<Option<i64>>("SELECT added FROM changes WHERE id = ?1", (cid,)))?.flatten().is_some();
                            (Some(Purpose::Change(cid)), counted)
                        }
                        None => (Some(Purpose::Handed(sid)), true),
                    };
                    Ok((page.parts, purpose, None, lines_counted))
                }
                Purpose::Task(tid) => Ok((task::task(&project, &base, &who.name, tid)?.parts, Some(Purpose::Task(tid)), None, true)),
            }
        })();
        let (parts, purpose, size, lines_counted) = match initial {
            Ok(res) => res,
            Err(e) if e.status == 404 => (page_live(&project, found, who, place, since, for_others)?.parts, None, None, true),
            Err(e) => return Err(e),
        };
        *cache = Some(ThingCache { purpose, size, lines_counted, landing, tasks, chat, bell: bell_now, day: today });
        return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
    };

    let landing_changed = landing != c.landing;
    let tasks_changed = tasks != c.tasks;
    let chat_changed = chat != c.chat;
    let day_changed = today != c.day;
    let any_write = bell_now != c.bell;

    let parts = match c.purpose {
        Some(Purpose::Change(cid)) => {
            let mut lines_became_counted = false;
            let mut project = None;
            if !c.lines_counted && any_write {
                let p = project.insert(hub.reach(found)?);
                if let Some((Some(added), Some(removed))) = p.read(|v| v.row::<(Option<i64>, Option<i64>)>("SELECT added, removed FROM changes WHERE id = ?1", (cid,)))? {
                    if let Some(size) = &mut c.size {
                        size.lines = Some((added, removed));
                    }
                    c.lines_counted = true;
                    lines_became_counted = true;
                }
            }
            let redraw_change = landing_changed || tasks_changed || day_changed || lines_became_counted || !known.contains_key("change");
            // On ANYWAY (!rang), refresh chat::about so `names` reflects presence changes.
            let redraw_chat = chat_changed || landing_changed || day_changed || !rang;
            let mut parts = Vec::new();
            if redraw_change || redraw_chat {
                let p = match &project {
                    Some(p) => p,
                    None => project.insert(hub.reach(found)?),
                };
                if redraw_change {
                    let whole = p.whole(cid)?;
                    let size = match &c.size {
                        Some(size) => size,
                        None => c.size.insert(p.size(cid)?),
                    };
                    c.lines_counted = size.lines.is_some();
                    parts.push(("change", change::article(&base, &whole, size)));
                }
                if redraw_chat {
                    let (said, _) = chat::about(p, &base, &who.name, &Ref::Change(cid))?;
                    parts.extend(said);
                }
            }
            parts
        }
        Some(Purpose::Handed(sid)) => {
            let redraw_change = landing_changed || day_changed || !known.contains_key("change");
            let redraw_chat = chat_changed || landing_changed || day_changed || !rang;
            if redraw_change {
                let project = hub.reach(found)?;
                if let Some(cid) = project.read(|v| v.value::<Option<ChangeId>>("SELECT change FROM submissions WHERE id = ?1", (sid,)))?.flatten() {
                    let whole = project.whole(cid)?;
                    let size = project.size(cid)?;
                    let lines_counted = size.lines.is_some();
                    let article = change::article(&base, &whole, &size);
                    let (mut parts, _) = chat::about(&project, &base, &who.name, &Ref::Change(cid))?;
                    parts.insert(0, ("change", article));
                    c.purpose = Some(Purpose::Change(cid));
                    c.size = Some(size);
                    c.lines_counted = lines_counted;
                    parts
                } else {
                    change::handed(&project, &base, &who.name, sid)?.parts
                }
            } else if redraw_chat {
                let project = hub.reach(found)?;
                chat::about(&project, &base, &who.name, &Ref::Submission(sid))?.0
            } else {
                vec![]
            }
        }
        Some(Purpose::Task(tid)) => {
            let redraw_task = tasks_changed || landing_changed || day_changed || !known.contains_key("change");
            let redraw_chat = chat_changed || landing_changed || day_changed || !rang;
            if redraw_task {
                let project = hub.reach(found)?;
                task::task(&project, &base, &who.name, tid)?.parts
            } else if redraw_chat {
                let project = hub.reach(found)?;
                chat::about(&project, &base, &who.name, &Ref::Task(tid))?.0
            } else {
                vec![]
            }
        }
        None => {
            if landing_changed || day_changed || !known.contains_key("code") {
                let project = hub.reach(found)?;
                page_live(&project, found, who, place, since, for_others)?.parts
            } else {
                vec![]
            }
        }
    };

    c.landing = landing;
    c.tasks = tasks;
    c.chat = chat;
    c.bell = bell_now;
    c.day = today;
    Ok(Drawn { parts, bells: vec![bell_now], memories: None })
}

fn draw_team(
    hub: &Hub,
    memory: &Arc<Memory>,
    found: &Found,
    who: &Caller,
    rang: bool,
    known: &HashMap<String, String>,
    cache: &mut Option<TeamCache>,
) -> Result<Drawn> {
    let (bell_now, [landing, tasks, events]) = memory.bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Events]);
    let at = now();
    let z = zone(at);
    let hour_bucket = ((at + z).div_euclid(HOUR), z);
    let today = time::day(at, z);

    let Some(c) = cache.as_mut() else {
        let project = hub.reach(found)?;
        let landed = project.read(landed_stamp)?;
        let (members, flow, people) = (project.members()?, project.flow()?, project.people()?);
        let html = team::team(found, &who.name, &members, flow.as_ref());
        let has_agents = members.iter().any(|m| !m.agents.is_empty());
        let has_active_workers = members.iter().any(|m| m.agents.iter().any(|a| !a.does.is_empty()));
        *cache = Some(TeamCache { landing, tasks, events, bell: bell_now, landed, hour_bucket, day: today, flow, people, has_agents, has_active_workers });
        return Ok(Drawn { parts: vec![("team", html)], bells: vec![bell_now], memories: None });
    };

    // Idle ANYWAY wakeup with no present agents, same team membership, and same hour/day: nothing can change.
    if !rang && bell_now == c.bell && !c.has_agents && today == c.day && hour_bucket == c.hour_bucket && known.contains_key("team") {
        let people = hub.people.team(found.id)?;
        if people == c.people {
            return Ok(Drawn { parts: vec![], bells: vec![bell_now], memories: None });
        }
    }

    let project = hub.reach(found)?;
    let landed = project.read(landed_stamp)?;
    let people = project.people()?;

    // Tasks-only ring with no active workers and no landing/membership/time change cannot affect Team.
    if rang
        && tasks != c.tasks
        && landing == c.landing
        && events == c.events
        && landed == c.landed
        && people == c.people
        && today == c.day
        && hour_bucket == c.hour_bucket
        && !c.has_active_workers
        && known.contains_key("team")
    {
        c.tasks = tasks;
        c.bell = bell_now;
        return Ok(Drawn { parts: vec![], bells: vec![bell_now], memories: None });
    }

    if landing != c.landing || landed.0 != c.landed.0 || landed.1 != c.landed.1 || hour_bucket != c.hour_bucket {
        c.flow = project.flow()?;
    }
    let members = project.members()?;
    let html = team::team(found, &who.name, &members, c.flow.as_ref());
    c.landing = landing;
    c.tasks = tasks;
    c.events = events;
    c.bell = bell_now;
    c.landed = landed;
    c.hour_bucket = hour_bucket;
    c.day = today;
    c.people = people;
    c.has_agents = members.iter().any(|m| !m.agents.is_empty());
    c.has_active_workers = members.iter().any(|m| m.agents.iter().any(|a| !a.does.is_empty()));
    Ok(Drawn { parts: vec![("team", html)], bells: vec![bell_now], memories: None })
}

fn draw_plain(
    hub: &Hub,
    memory: &Arc<Memory>,
    found: &Found,
    who: &Caller,
    place: &Place,
    since: Millis,
    for_others: bool,
    first_tick: bool,
    known: &HashMap<String, String>,
    seen: &mut Option<(u64, i64)>,
) -> Result<Drawn> {
    let bell_now = memory.bell.now();
    let today = local_day();
    if first_tick
        && let Some(snap) = recent_render(memory, &who.name, found, place, since, for_others)
        && snap.bell == bell_now
        && snap.day == today
        && matches!(snap.detail, RecentDetail::Plain)
        && snap.versions.iter().all(|(name, v)| known.get(*name) == Some(v))
    {
        *seen = Some((bell_now, today));
        return Ok(Drawn { parts: vec![], bells: vec![bell_now], memories: None });
    }
    if *seen == Some((bell_now, today)) {
        return Ok(Drawn { parts: vec![], bells: vec![bell_now], memories: None });
    }
    let project = hub.reach(found)?;
    let parts = page_live(&project, found, who, place, since, for_others)?.parts;
    *seen = Some((bell_now, today));
    Ok(Drawn { parts, bells: vec![bell_now], memories: None })
}

#[derive(Deserialize)]
pub struct Known {
    shown: Option<usize>,
    #[serde(default)]
    v: String,
}

/// Lightweight watermark of everything `Project::mine()` reads beyond `seen` and `at_work`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MineStamp {
    landing: u64,
    chat: u64,
    tasks: u64,
    checks: u64,
    head: i64,
    undoes: i64,
    uncounted: i64,
    open_msgs: (i64, i64),
    open_subs: (i64, i64, i64),
    open_reviews: i64,
    failed_subs: i64,
    check_runs: (i64, i64, i64),
    owners: i64,
}

fn mine_stamp(project: &Project, landing: u64, chat: u64, tasks: u64, checks: u64) -> Result<MineStamp> {
    project.read(|view| {
        let (head, undoes, uncounted) = landed_stamp(view)?;
        let open_msgs = view.row::<(i64, i64)>("SELECT count(*), coalesce(sum(id), 0) FROM messages WHERE state = 'open'", ())?.unwrap_or_default();
        let (open_subs, open_reviews) = open_submissions_stamp(view)?;
        let failed_subs = view.value::<i64>("SELECT count(*) FROM submissions WHERE state IN ('failed', 'collided', 'changes')", ())?.unwrap_or(0);
        let check_runs = view.row::<(i64, i64, i64)>("SELECT count(*), coalesce(max(id), 0), coalesce(sum(passed), 0) FROM check_runs WHERE NOT forgotten", ())?.unwrap_or_default();
        let owners = view.value::<i64>("SELECT count(*) FROM agents WHERE owner <> ''", ())?.unwrap_or(0);
        Ok(MineStamp { landing, chat, tasks, checks, head, undoes, uncounted, open_msgs, open_subs, open_reviews, failed_subs, check_runs, owners })
    })
}

fn workers_signature(at_work: &[Worker]) -> Hash {
    let mut buf = String::new();
    for w in at_work {
        _ = write!(buf, "{}:{:?}:{}:{};", w.face.name, w.face.n, w.face.mood.word(), w.does);
    }
    Hash::of(buf.as_bytes())
}

struct ProjectMeta {
    memory: Arc<Memory>,
    bell: u64,
    since: Millis,
    unsure: bool,
    stamp: Option<MineStamp>,
}

/// Per-connection incremental cache for Home `/live` (strictly owned by one user's SSE task).
#[derive(Default)]
struct OverviewState {
    /// Cached `(mine, found)` rows passed directly to `overview::live_parts` without cloning `Mine`.
    rows: Vec<(Option<Mine>, Found)>,
    /// Per-project metadata keyed by `found.id`.
    meta: HashMap<i64, ProjectMeta>,
    /// Last rendered `(is_asked, local_day, a_day_ago)`.
    last_state: Option<(bool, i64, Millis)>,
}

/// Home, over all projects of somebody. One that begins meanwhile is there with the next page.
pub async fn overview(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, headers: HeaderMap, Query(Known { shown, v }): Query<Known>) -> Response {
    let (this, all, name) = (hub.clone(), hub.clone(), who.name.clone());
    let me = name.clone();
    let Ok(memories) = ask(move || Ok(this.people.projects_of(&name)?.iter().map(|found| this.memory(found)).collect::<Vec<_>>())).await else { return StatusCode::NOT_FOUND.into_response() };
    let draw = move |hub: &Hub, state: &mut OverviewState, _first_tick: bool, rang: bool, _known: &HashMap<String, String>| draw_overview(hub, &who, shown, state, rang);
    stream(&headers, &v, &[Topic::Chat, Topic::Events, Topic::Tasks, Topic::Landing], memories, all, me, OverviewState::default(), draw)
}

fn draw_overview(hub: &Hub, who: &Caller, shown: Option<usize>, state: &mut OverviewState, rang: bool) -> Result<Drawn> {
    let since = overview::a_day_ago();
    let shown = shown.unwrap_or(overview::LANDED).clamp(overview::LANDED, overview::MOST_SHOWN);
    let places = hub.people.projects_of(&who.name)?;
    let today = local_day();
    let is_asked = hub.people.is_asked(&who.name)?;

    if places.is_empty() {
        state.rows.clear();
        state.meta.clear();
        state.last_state = None;
        let mut page = crate::at_home(hub, who, Some(shown))?;
        page.parts.retain(|(name, _)| *name != "hello");
        return Ok(Drawn { parts: page.parts, bells: vec![], memories: Some(vec![]) });
    }

    let mut old_mines: HashMap<i64, Option<Mine>> = std::mem::take(&mut state.rows).into_iter().map(|(mine, found)| (found.id, mine)).collect();
    let mut new_meta = HashMap::with_capacity(places.len());
    let mut new_memories = Vec::with_capacity(places.len());
    let mut wait_bells = Vec::with_capacity(places.len());
    let mut changed = state.last_state != Some((is_asked, today, since)) || places.len() != state.meta.len();

    for found in places {
        let prev = state.meta.get(&found.id);
        let memory = prev.map(|m| m.memory.clone()).unwrap_or_else(|| hub.memory(&found));
        let (bell_now, [landing, chat, tasks, checks]) = memory.bell.topics([&Topic::Landing, &Topic::Chat, &Topic::Tasks, &Topic::Checks]);
        new_memories.push(memory.clone());
        wait_bells.push(bell_now);

        let old_mine = old_mines.remove(&found.id);
        let can_reuse = match (prev, &old_mine) {
            (Some(pm), Some(mine_opt)) if pm.bell == bell_now && since >= pm.since => {
                if pm.unsure != found.unsure {
                    changed = true;
                }
                if rang {
                    true
                } else {
                    // On 30s ANYWAY idle wakeup, re-query only projects whose state can change with wall-clock time
                    // alone (damaged recovery, active workers crossing PATIENCE -> lost, or 7-day stuck expiry).
                    match mine_opt {
                        None => false,
                        Some(mine) => mine.at_work.is_empty() && !mine.waits.iter().any(|w| w.why == Why::Stuck),
                    }
                }
            }
            _ => false,
        };

        let (mine, stamp) = if can_reuse {
            let mut mine = old_mine.flatten();
            if let Some(m) = &mut mine
                && prev.is_some_and(|pm| since > pm.since)
            {
                let before = m.lately.len();
                m.lately.retain(|c| c.at >= since);
                if m.lately.len() != before {
                    changed = true;
                }
            }
            (mine, prev.and_then(|pm| pm.stamp))
        } else if let (Some(pm), Some(Some(mut mine))) = (prev, old_mine)
            && rang
            && since >= pm.since
            && let Some(prev_stamp) = pm.stamp
            && prev_stamp.landing == landing
            && prev_stamp.chat == chat
            && prev_stamp.tasks == tasks
            && prev_stamp.checks == checks
            && prev_stamp.failed_subs == 0
        {
            // Only Topic::Events (or an untagged write) moved this project's bell: check if only `seen`/`at_work`
            // changed instead of re-scanning all 24h changes in `project.mine()`.
            match hub.reach(&found) {
                Ok(project) => match mine_stamp(&project, landing, chat, tasks, checks) {
                    Ok(cur_stamp) if cur_stamp == prev_stamp => {
                        if pm.unsure != found.unsure {
                            changed = true;
                        }
                        if since > pm.since {
                            let before = mine.lately.len();
                            mine.lately.retain(|c| c.at >= since);
                            if mine.lately.len() != before {
                                changed = true;
                            }
                        }
                        match (project.read(|v| v.value::<Option<Millis>>("SELECT max(seen) FROM agents", ())), project.team()) {
                            (Ok(seen), Ok(team)) => {
                                let new_seen = seen.flatten().unwrap_or(0);
                                if new_seen != mine.seen || workers_signature(&team.at_work) != workers_signature(&mine.at_work) {
                                    mine.seen = new_seen;
                                    mine.at_work = team.at_work;
                                    changed = true;
                                }
                                (Some(mine), Some(cur_stamp))
                            }
                            _ => {
                                changed = true;
                                (None, None)
                            }
                        }
                    }
                    Ok(cur_stamp) => {
                        changed = true;
                        (project.mine(&who.name, since, shown + 1).ok(), Some(cur_stamp))
                    }
                    Err(_) => {
                        changed = true;
                        (None, None)
                    }
                },
                Err(_) => {
                    changed = true;
                    (None, None)
                }
            }
        } else {
            changed = true;
            match hub.reach(&found) {
                Ok(project) => {
                    let stamp = mine_stamp(&project, landing, chat, tasks, checks).ok();
                    let mine = project.mine(&who.name, since, shown + 1).ok();
                    (mine, stamp)
                }
                Err(_) => (None, None),
            }
        };

        new_meta.insert(found.id, ProjectMeta { memory, bell: bell_now, since, unsure: found.unsure, stamp });
        state.rows.push((mine, found));
    }

    state.meta = new_meta;
    if !changed {
        return Ok(Drawn { parts: vec![], bells: wait_bells, memories: Some(new_memories) });
    }

    state.last_state = Some((is_asked, today, since));
    state.rows.sort_by_key(|(mine, _)| mine.as_ref().map(|m| Reverse((overview::today(m).count(), m.newest.first().map(|c| c.at), m.seen))));
    let parts = overview::live_parts(&state.rows, &who.name, is_asked, shown);
    Ok(Drawn { parts, bells: wait_bells, memories: Some(new_memories) })
}

/// Draws the parts again whenever something has happened in one of these projects, and sends what is another one then.
fn stream<S>(
    headers: &HeaderMap,
    known: &str,
    topics: &'static [Topic],
    mut memories: Vec<Arc<Memory>>,
    hub: Arc<Hub>,
    who: String,
    mut state: S,
    draw: impl Fn(&Hub, &mut S, bool, bool, &HashMap<String, String>) -> Result<Drawn> + Send + Sync + 'static,
) -> Response
where
    S: Send + 'static,
{
    let mut zstd = if pack::accepts_zstd(headers) { pack::ZstdStream::new().ok() } else { None };
    let use_zstd = zstd.is_some();
    // Cap parsed initial versions so a hostile query string can't bloat memory.
    let mut known: HashMap<String, String> = known
        .split(',')
        .take(16)
        .filter_map(|p| p.split_once(':'))
        .filter(|(k, v)| k.len() <= 32 && v.len() <= 32)
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    // The bell is on every page of whoever is signed in, and nobody else has one.
    let has_bell = known.contains_key("bell");
    let draw = Arc::new(draw);
    let (tx, rx) = channel(1);
    tokio::spawn(async move {
        let mut first_tick = true;
        let mut rang = true;
        loop {
            let (draw_fn, hub_c, who_c) = (draw.clone(), hub.clone(), who.clone());
            let news = ask(move || {
                let mut drawn = draw_fn(&hub_c, &mut state, first_tick, rang, &known)?;
                if has_bell {
                    drawn.parts.push(("bell", bell(hub_c.has_words(&who_c)?)));
                }
                let is_new = |(name, html): &(&'static str, Html)| {
                    let now = version(html);
                    known.insert((*name).into(), now.clone()).as_deref() != Some(now.as_str())
                };
                let changed: HashMap<&str, String> = drawn.parts.into_iter().filter(is_new).map(|(name, html)| (name, part(name, &html).into_string())).collect();
                Ok((state, known, drawn.bells, drawn.memories, event(&changed)?))
            })
            .await;
            let Ok((next_state, next_known, bells, next_memories, news)) = news else { return };
            state = next_state;
            known = next_known;
            if let Some(next_memories) = next_memories {
                memories = next_memories;
            }
            first_tick = false;
            let frame = match &mut zstd {
                Some(encoder) => match encoder.push(&news) {
                    Ok(bytes) => bytes,
                    Err(_) => return,
                },
                None => news,
            };
            if tx.send(frame).await.is_err() {
                return;
            }
            let woken = tokio::select! {
                () = tx.closed() => return,
                woken = async {
                    sleep(CALM).await;
                    let anyway = if memories.iter().all(|memory| memory.is_quiet(QUIET)) { QUIET } else { ANYWAY };
                    first(&memories, topics, &bells, Instant::now() + anyway).await
                } => woken,
            };
            rang = woken;
        }
    });
    let mut response = ([(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store")], Body::from_stream(News(rx))).into_response();
    pack::add_vary(response.headers_mut());
    if use_zstd {
        response.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
    }
    response
}

/// Waits until something happens in any of them, with zero spawned tasks.
async fn first(memories: &[Arc<Memory>], topics: &'static [Topic], bells: &[u64], until: Instant) -> bool {
    match (memories, bells) {
        ([memory], [bell]) => Bell::wait_any(&[(&memory.bell, *bell)], topics, until).await,
        _ => {
            let wait: Vec<(&Bell, u64)> = memories.iter().map(|memory| &memory.bell).zip(bells.iter().copied()).collect();
            Bell::wait_any(&wait, topics, until).await
        }
    }
}

/// JSON has no line breaks in it, so every event is a single line.
fn event(parts: &HashMap<&str, String>) -> Result<Bytes> {
    Ok(if parts.is_empty() { ":\n\n".into() } else { format!("data: {}\n\n", serde_json::to_string(parts)?).into() })
}

pub struct News(pub Receiver<Bytes>);

impl Stream for News {
    type Item = std::result::Result<Bytes, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|news| news.map(Ok))
    }
}
