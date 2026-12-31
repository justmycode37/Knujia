//! The hub is killed at any moment, checks fail, some of them for no reason, and reviewers repair
//! things or disappear. Whatever was handed in has exactly one end, and nothing gets lost.

use super::storm::{Dice, edit, storms};
use super::world::{Agent, World};
use knujia_core::objects::{Source, files};
use serde_json::json;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Does what an agent does with whatever `start` gives it.
fn go_on(who: &mut Agent, dice: &mut Dice) {
    let begun = who.ok("start", json!({}));
    if begun.get("review").is_some() {
        let verdict = ["approve", "approve", "changes"][dice.roll(3)];
        _ = who.call("review", json!({ "verdict": verdict, "text": "I tried it." }));
    }
}

/// Repairs and lands everything that somebody still has. `false` if there is nothing.
pub fn finish(who: &mut Agent) -> bool {
    let begun = who.ok("start", json!({}));
    if begun.get("review").is_some() {
        // It may have been decided since.
        if let Err(e) = who.call("review", json!({ "verdict": "approve", "text": "Fine." })) {
            assert!(e.is("not_reviewing"), "{e:?}");
        }
        return true;
    }
    who.ok("save", json!({}));
    who.keep_both();
    for (_, data) in who.files.values_mut() {
        let text = String::from_utf8_lossy(data).into_owned();
        *data = text.lines().filter(|line| !line.starts_with("bad-")).map(|line| format!("{line}\n")).collect::<String>().into_bytes().into();
    }
    if who.call("land", json!({ "summary": "The end", "why": "-" })).is_ok() {
        return true;
    }
    if let Some((task, _)) = begun["task"].as_str().and_then(|task| task.split_once(' ')) {
        _ = who.call("task", json!({ "task": task, "state": "done", "note": "Nothing to change." }));
    }
    begun.get("nothing").is_none()
}

/// What has to be true at any moment.
pub fn check(world: &World, seed: u64) {
    let bad: Vec<_> = world.trunk().into_iter().filter(|(_, text)| text.contains("bad-") || text.contains("<<<<<<<")).collect();
    assert!(bad.is_empty(), "seed {seed}: trunk fails its check: {bad:?}");
    for (what, sql) in [
        ("landed twice", "SELECT count(*) FROM (SELECT 1 FROM changes WHERE submission IS NOT NULL GROUP BY submission HAVING count(*) > 1)"),
        ("landed without a change", "SELECT count(*) FROM submissions s WHERE (s.state = 'landed') <> EXISTS (SELECT 1 FROM changes c WHERE c.submission = s.id AND c.id = s.change)"),
        ("told twice", "SELECT count(*) FROM submissions s WHERE (SELECT count(*) FROM messages m WHERE m.text LIKE 'S' || s.id || ' landed as%' OR m.text LIKE 'S' || s.id || ' \"%didn''t land%') > 1"),
        ("not told", "SELECT count(*) FROM submissions s JOIN workspaces w ON w.id = s.workspace WHERE s.state IN ('failed', 'collided', 'changes')
          AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.text LIKE 'S' || s.id || ' \"%didn''t land%')"),
        ("landed although something newer had replaced it", "SELECT count(*) FROM submissions s JOIN changes c ON c.submission = s.id WHERE EXISTS (SELECT 1 FROM submissions n WHERE n.workspace = s.workspace AND n.id > s.id AND n.at < c.at) AND NOT s.more"),
        ("two at once, and the first wasn't a step", "SELECT count(*) FROM submissions s JOIN submissions n ON n.workspace = s.workspace AND n.id > s.id WHERE s.state = 'open' AND n.state = 'open' AND NOT s.more"),
        ("landed without the step before it", "SELECT count(*) FROM submissions s JOIN submissions n ON n.workspace = s.workspace AND n.id > s.id JOIN changes c ON c.submission = n.id
          WHERE s.state = 'open' OR s.change > c.id OR s.state <> 'landed' AND s.updated > c.at"),
        ("trunk has not passed its check", "SELECT count(*) FROM changes c WHERE id = (SELECT max(id) FROM changes) AND id > 2 AND EXISTS (SELECT 1 FROM check_runs) AND NOT EXISTS (SELECT 1 FROM check_runs r WHERE r.tree = c.tree AND r.passed)"),
    ] {
        assert_eq!(world.count(sql), 0, "seed {seed}: {what}");
    }
}

fn storm(seed: u64) {
    let mut world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("b.txt", "1\n2\n3\n")]);
    // Every fifth run fails for no reason. A `!` before grep would also pass if grep couldn't run.
    world.check("grep -rq bad- .; [ $? = 1 ] && [ $(od -An -N1 -tu1 /dev/urandom) -gt 50 ]");
    // Two such runs at the very beginning would mean that it says nothing.
    world.once_it_passed();
    let mut dice = Dice(seed);
    let mut team: Vec<Agent> = ["ann", "ben", "cid", "dan"].iter().map(|name| world.agent(name)).collect();
    let mut line = world.line();
    let mut words = BTreeSet::new();
    for step in 0..100 {
        let at = dice.roll(team.len());
        let who = &mut team[at];
        let word = format!("{}{}-{step}", if dice.roll(12) == 0 { "bad-" } else { "" }, who.who.name);
        match dice.roll(20) {
            0..=7 => {
                edit(who, &mut dice, &word);
                words.insert(word);
            }
            8 | 9 => go_on(who, &mut dice),
            10 => _ = who.save(),
            11 => {
                let state = ["done", "open", "cancelled"][dice.roll(3)];
                _ = who.call("task", json!({ "state": state, "note": word }));
            }
            12..=14 => {
                who.ok("save", json!({}));
                who.keep_both();
                _ = who.call("land", json!({ "summary": word, "why": "-", "more": dice.roll(2) == 0 }));
            }
            15 => world.rules(json!({ "approvals": dice.roll(2) })),
            16 => std::thread::sleep(Duration::from_millis(dice.roll(60) as u64)),
            17 => world.time_out(),
            _ => {
                // It dies somewhere in the middle of a call, or of what it does by itself.
                let moment = Duration::from_micros(dice.roll(6000) as u64);
                let after = std::thread::scope(|threads| {
                    threads.spawn(|| who.send(&word, "land", json!({ "summary": word, "why": "-" })).is_ok());
                    std::thread::sleep(moment);
                    world.killed()
                });
                drop(line);
                world = after;
                team.iter_mut().for_each(|who| who.follow(&world));
                line = world.line();
                check(&world, seed);
            }
        }
    }
    world.check("grep -rq bad- .; [ $? = 1 ]");
    world.once_it_passed();
    let (mut rounds, started) = (0, Instant::now());
    loop {
        assert!(rounds < 200 && started.elapsed() < Duration::from_secs(300), "seed {seed}: this never ends: {:?}", world.column("SELECT 'S' || id || ' of ' || agent FROM submissions WHERE state = 'open'"));
        // Asked first: what comes back while they look would otherwise go unseen.
        let quiet = world.count("SELECT count(*) FROM submissions WHERE state = 'open'") == 0;
        let more = team.iter_mut().map(finish).filter(|more| *more).count();
        if more == 0 && quiet {
            break;
        }
        // Those in which the line was only slow don't count.
        rounds += u32::from(quiet);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(line);
    check(&world, seed);
    let trunk: BTreeSet<String> = world.trunk().values().flat_map(|text| text.lines().map(String::from).collect::<Vec<_>>()).collect();
    // What somebody wrote after others had taken over, or in a review that was over, is kept there.
    let left = world.project.read(|view| {
        let mut lines = BTreeSet::new();
        for tree in view.column("SELECT tree FROM workspaces WHERE state IN ('lost', 'closed')", ())? {
            for file in files(view, tree)?.values() {
                lines.extend(String::from_utf8_lossy(&view.blob(file.hash)?).lines().map(String::from));
            }
        }
        Ok(lines)
    });
    let left = left.unwrap();
    for word in words.iter().filter(|word| !word.starts_with("bad-")) {
        assert!(trunk.contains(word) || left.contains(word), "seed {seed}: {word} is gone");
    }
}

#[test]
fn every_submission_ends_once_however_often_the_hub_is_killed() {
    storms().take(1).for_each(storm);
}
