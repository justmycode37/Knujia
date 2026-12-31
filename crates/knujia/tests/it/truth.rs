//! What always has to hold, whatever happened. The hub is stopped, and its data is looked at.

use crate::player::Player;
use crate::world::World;
use knujia_core::objects::{Source, diff_trees, files};
use knujia_hub::project::{View, chain};
use knujia_hub::rows::{Agent, Change, ChangeKind, Landing, Submission, Task, TaskState, WorkState, Workspace};
use knujia_hub::Hub;
use std::collections::{BTreeMap, BTreeSet};

/// Stops the hub and checks everything. The next command starts it again.
pub fn check(world: &World, players: &[&Player]) {
    world.kill_hub();
    let project = Hub::open(&world.home()).unwrap().project("p").unwrap();
    project.read(|view| {
        trunk(view)?;
        work(view)?;
        // True after each command, until somebody edits again.
        players.iter().for_each(|player| assert_eq!(player.files(), should_hold(view, player), "the directory of {:?}", player.name));
        Ok(())
    })
    .unwrap();
}

fn trunk(view: &View) -> knujia_core::Result<()> {
    let changes: Vec<Change> = view.all("ORDER BY id", ())?;
    let mut before: Option<&Change> = None;
    let mut landed = BTreeSet::new();
    for c in &changes {
        assert_eq!(c.id.0, before.map_or(1, |b| b.id.0 + 1), "trunk has no gaps");
        assert_eq!(c.hash, chain(before.map(|b| b.hash), c)?, "{} is what it was", c.id);
        if let Some(s) = c.submission {
            assert!(landed.insert(s), "{s} landed twice");
            let s = view.submission(s)?;
            assert_eq!((s.state, s.change), (Landing::Landed, Some(c.id)), "{}", s.id);
        } else {
            assert_ne!(c.kind, ChangeKind::Land, "{} came from nowhere", c.id);
        }
        whole(view, c.tree)?;
        before = Some(c);
    }
    for s in view.all::<Submission>("WHERE state = 'landed'", ())? {
        assert!(landed.contains(&s.id), "{} says that it landed", s.id);
    }
    Ok(())
}

/// Every file of a snapshot is there. Reading compares it with its hash.
fn whole(view: &View, tree: knujia_core::Hash) -> knujia_core::Result<()> {
    files(view, tree)?.values().try_for_each(|file| view.blob(file.hash).map(drop))
}

fn work(view: &View) -> knujia_core::Result<()> {
    let mut busy: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for w in view.all::<Workspace>("ORDER BY id", ())? {
        whole(view, w.tree)?;
        whole(view, w.base_tree)?;
        let edits: BTreeSet<String> = view.column::<String>("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path WHERE e.workspace = ?1", (w.id,))?.into_iter().collect();
        if w.state == WorkState::Active {
            let really: BTreeSet<String> = diff_trees(view, w.base_tree, w.tree)?.into_iter().map(|d| d.path).collect();
            assert_eq!(edits, really, "what others are told about the edits in {}", w.id);
            if let Some(task) = w.task {
                busy.entry(task).or_default().push(w.agent.clone());
            }
        } else {
            assert!(edits.is_empty(), "{} is over", w.id);
        }
    }
    for t in view.all::<Task>("ORDER BY id", ())? {
        let on_it = busy.remove(&t.id).unwrap_or_default();
        match t.state {
            TaskState::Taken => assert_eq!(on_it, [t.agent.clone().unwrap_or_default()], "who is on {} {}", t.id, t.title),
            _ => assert!(on_it.is_empty(), "{} is {}, and {on_it:?} work on it", t.id, t.state),
        }
    }
    for a in view.all::<Agent>("ORDER BY id", ())? {
        if let Some(w) = a.workspace.map(|id| view.workspace(id)).transpose()? {
            assert_eq!((w.state, &w.agent), (WorkState::Active, &a.name), "what {} follows", a.name);
        }
    }
    Ok(())
}

/// What the hub thinks is in somebody's directory. Works beside a hub that runs.
pub fn holds(world: &World, player: &Player) -> BTreeMap<String, String> {
    Hub::open(&world.home()).unwrap().project("p").unwrap().read(|view| Ok(should_hold(view, player))).unwrap()
}

fn should_hold(view: &View, player: &Player) -> BTreeMap<String, String> {
    let follows = player.name.as_ref().and_then(|name| view.agent(name).unwrap()?.workspace);
    let tree = follows.map_or_else(|| view.head().unwrap().tree, |id| view.workspace(id).unwrap().tree);
    files(view, tree).unwrap().into_iter().map(|(path, file)| (path, String::from_utf8_lossy(&view.blob(file.hash).unwrap()).into_owned())).collect()
}
