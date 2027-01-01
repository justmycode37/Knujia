//! A person's own folder, and what agents take along of the edits in it.

use super::world::{Agent, HOUR, World};
use knujia_core::time::now;
use serde_json::{Value, json};

const A: &str = "1\n2\n3\n4\n5\n6\n7\n8\n";
/// What eva has made of it, and where agents have moved that to.
const CHEESE: &str = "1\ncheese\n2\n3\n4\n5\n6\n7\n8\n";
const MOVED: &str = "1\n2\n3\n4\n5\n6\n7\n8\ncheese\n";

/// Eva has edited `a.txt` in her folder.
fn with_edits(text: &str) -> (World, Agent, Agent, Agent) {
    let world = World::with(&[("a.txt", A), ("b.txt", "b\n")]);
    let (mut eva, ann, ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    keep(&mut eva);
    eva.write("a.txt", text);
    keep(&mut eva);
    (world, eva, ann, ben)
}

fn keep(eva: &mut Agent) {
    eva.ok("keep", json!({}));
    assert!(!eva.files.keys().any(|path| eva.read(path).contains("<<<<<<<")));
}

fn take(who: &mut Agent, title: &str) -> Value {
    who.start(title);
    who.ok("undo", json!({ "what": ".", "at": "eva" }))
}

fn lands(who: &mut Agent, path: &str, text: &str) {
    who.start(&format!("{path} {text}"));
    who.write(path, text);
    assert!(who.land(text).get("landed").is_some());
}

/// Her folder has what trunk has, and nobody is told that there is anything else.
fn is_trunk(world: &World, eva: &mut Agent) {
    keep(eva);
    let has: std::collections::BTreeMap<String, String> = eva.files.keys().map(|path| (path.clone(), eva.read(path))).collect();
    assert_eq!(has, world.trunk());
    let begun = world.agent("zoe").start("Look");
    assert!(begun.get("not_on_trunk").is_none(), "{begun:#}");
}

fn way(reply: &Value, key: &str) -> Value {
    json!({ "what": reply[key].as_str().unwrap().strip_prefix("undo ").unwrap() })
}

#[test]
fn what_a_person_has_edited_stays_on_top_of_what_lands() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n"), ("b.txt", "b\n")]);
    let (mut eva, mut ann) = (world.person("eva"), world.agent("ann"));
    eva.ok("keep", json!({}));
    eva.write("a.txt", "1\n2\n3\n4\nfive\n");
    eva.write("photo.txt", "Alps\n");
    eva.ok("keep", json!({}));
    ann.start("One");
    ann.write("a.txt", "one\n2\n3\n4\n5\n");
    ann.write("b.txt", "bee\n");
    ann.land("One");
    eva.ok("keep", json!({}));
    assert_eq!((eva.read("a.txt"), eva.read("b.txt"), eva.read("photo.txt")), ("one\n2\n3\n4\nfive\n".into(), "bee\n".into(), "Alps\n".into()));
    // Nobody has landed that, and it comes back to nothing.
    assert_eq!(world.trunk().len(), 2);
    eva.write("a.txt", "one\n2\n3\n4\n5\n");
    eva.remove("photo.txt");
    eva.ok("keep", json!({}));
    for text in ["bea\n", "ben\n"] {
        ann.start(text);
        ann.write("b.txt", text);
        ann.land(text);
        eva.ok("keep", json!({}));
        assert_eq!((eva.read("b.txt").as_str(), eva.files.len()), (text, 2));
    }
    assert_eq!(world.count("SELECT count(*) FROM workspaces WHERE agent = 'eva' AND state = 'active'"), 0);
}

#[test]
fn a_person_gets_what_an_agent_has_made_out_of_their_edits() {
    let world = World::with(&[("page.html", "<h1>Shop</h1>\n<p>Bread</p>\n<p>Milk</p>\n")]);
    let (mut eva, mut ann) = (world.person("eva"), world.agent("ann"));
    eva.ok("keep", json!({}));
    eva.write("page.html", "<h1>Eva's shop</h1>\n<p>Cheese from the Alps</p>\n<p>Bread</p>\n<p>Milk</p>\n");
    eva.write("photo.txt", "Alps\n");
    eva.ok("keep", json!({}));
    let begun = ann.start("Make the headline blue, and put the cheese at the end");
    assert!(begun["not_on_trunk"][0].as_str().unwrap().starts_with("eva has edited this in the project's own folder: page.html"), "{begun:#}");
    let taken = ann.ok("undo", json!({ "what": ".", "at": "eva" }));
    assert!(taken["next"].as_str().unwrap().contains("the folder of eva"), "{taken}");
    assert_eq!((ann.read("page.html"), ann.read("photo.txt")), (eva.read("page.html"), eva.read("photo.txt")));
    ann.write("page.html", "<h1 class=\"blue\">Eva's shop</h1>\n<p>Bread</p>\n<p>Milk</p>\n<p>Cheese from the Alps</p>\n");
    let (news, seen) = (ann.news(), ann.ok("show", json!({ "what": "page.html" })).to_string());
    assert!(!news.contains("eva") && !seen.contains("eva"), "that is hers already: {news} {seen}");
    // She goes on meanwhile, with something else.
    eva.write("ideas.txt", "Wine\n");
    eva.ok("keep", json!({}));
    ann.land("A blue headline");
    eva.ok("keep", json!({}));
    assert_eq!((eva.read("page.html"), eva.read("ideas.txt")), (world.trunk()["page.html"].clone(), "Wine\n".into()));
    let begun = ann.start("Something else");
    assert!(begun["not_on_trunk"].to_string().contains("folder: ideas.txt"), "{begun:#}");
}

/// An agent whose computer went off had begun without a title. The next one was told that there was
/// nothing, made it all again, and left out half.
#[test]
fn what_an_agent_left_without_a_task_goes_to_whoever_takes_it_along() {
    let world = World::with(&[("todo.py", "add\nlist\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ann.write("todo.py", "add\ndue dates\nlist\n");
    ann.save();
    let line = "ann stopped before landing this: todo.py";
    assert!(!ben.ok("show", json!({})).to_string().contains(line), "ann is still at it");
    world.time_out();
    for asked in [ben.ok("show", json!({})), ben.ok("start", json!({})), ben.start("Finish the due dates")] {
        assert!(asked["not_on_trunk"].to_string().contains(line), "{asked:#}");
    }
    // After a day hardly anybody means that.
    let left = |ago: i64| world.project.write(|tx| tx.run("UPDATE workspaces SET updated = ?1 WHERE agent = 'ann'", (now() - ago * HOUR,))).unwrap();
    left(25);
    assert!(ben.ok("show", json!({ "what": "ben" })).get("not_on_trunk").is_none() && world.agent("cid").start("Look").get("not_on_trunk").is_none());
    left(23);
    // Somebody else is here, so it matters only to whoever has to do with that file.
    assert!(!world.agent("dan").start("Another look").to_string().contains(line));
    assert!(world.agent("eve").start("Due dates in todo.py").to_string().contains(line));
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    assert_eq!(ben.read("todo.py"), "add\ndue dates\nlist\n");
    ben.write("todo.py", "add\ndue dates\nlist, the first due first\n");
    ben.land("Due dates");
    assert!(ben.start("Something else").get("not_on_trunk").is_none());
    // Its computer is on again, and there is nothing to do twice.
    ann.save();
    assert_eq!(ann.read("todo.py"), world.trunk()["todo.py"]);
}

#[test]
fn an_agent_settles_what_a_person_has_edited_at_the_same_place() {
    let world = World::with(&[("page.html", "<h1>Shop</h1>\n<p>Bread</p>\n"), ("b.txt", "b\n")]);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    eva.ok("keep", json!({}));
    eva.write("page.html", "<h1>Eva's shop</h1>\n<p>Bread</p>\n");
    eva.ok("keep", json!({}));
    ann.start("Another headline");
    ann.write("page.html", "<h1>The best shop</h1>\n<p>Bread</p>\n");
    ann.write("b.txt", "bee\n");
    let news = ann.news();
    assert!(news.contains("those of eva don't merge") && news.contains("undo page.html --at W") && !news.contains("without a task"), "{news}");
    // She doesn't listen, so the folder can't follow. Nothing of eva's is gone or full of marks.
    let landed = ann.land("The best shop");
    assert!(landed["not_on_trunk"].to_string().contains("nothing new gets there"), "{landed:#}");
    let before = eva.files.clone();
    eva.ok("keep", json!({}));
    assert_eq!(eva.files, before);
    let begun = ben.start("Sell cheese");
    assert!(begun["not_on_trunk"].to_string().contains("nothing new gets there"), "{begun:#}");
    let taken = ben.ok("undo", json!({ "what": ".", "at": "eva" }));
    assert_eq!(taken["to_settle"], json!(["page.html"]));
    assert!(ben.read("page.html").contains("<h1>Eva's shop</h1>\n>>>>>>> theirs: eva\n"), "{}", ben.read("page.html"));
    ben.write("page.html", "<h1>Eva's best shop</h1>\n<p>Bread</p>\n<p>Cheese</p>\n");
    ben.land("Cheese");
    eva.ok("keep", json!({}));
    assert_eq!((eva.read("page.html"), eva.read("b.txt")), (world.trunk()["page.html"].clone(), "bee\n".into()));
}

#[test]
fn what_a_person_takes_back_is_not_what_an_agent_had_from_trunk() {
    let world = World::with(&[("a.txt", "old\n")]);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Two");
    ben.write("a.txt", "new\n");
    ben.land("Two");
    eva.ok("keep", json!({}));
    eva.write("a.txt", "old\n");
    eva.ok("keep", json!({}));
    // Ann has seen the old text too, but she has gone on from the new one.
    ann.save();
    ann.write("a.txt", "newer\n");
    ann.land("One");
    eva.ok("keep", json!({}));
    assert_eq!(eva.read("a.txt"), "old\n");
}

#[test]
fn what_trunk_got_after_somebody_took_it_along_is_no_edit_of_the_person() {
    for last in ["ONE\n2\n3\n4\n5\n6\n7\n8\n", A] {
        let (world, mut eva, mut ann, mut ben) = with_edits("1\n2\n3\n4\n5\n6\n7\neight\n");
        take(&mut ann, "Take");
        lands(&mut ben, "a.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
        keep(&mut eva);
        lands(&mut ben, "a.txt", last);
        ann.save();
        ann.land("Take");
        is_trunk(&world, &mut eva);
        assert!(eva.read("a.txt").ends_with("eight\n"));
    }
}

#[test]
fn whoever_goes_back_before_it_has_nothing_of_a_persons_edits() {
    let (_world, mut eva, mut ann, mut ben) = with_edits("1\n2\n3\n4\n5\n6\n7\neight\n");
    ann.start("Mine");
    ann.write("a.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
    ann.save();
    let taken = ann.ok("undo", json!({ "what": ".", "at": "eva" }));
    ann.ok("undo", way(&taken, "to_go_back"));
    ann.land("Mine");
    keep(&mut eva);
    assert_eq!(eva.read("a.txt"), "one\n2\n3\n4\n5\n6\n7\neight\n");
    assert!(ben.start("Else").to_string().contains("folder: a.txt"));
}

#[test]
fn whoever_goes_forward_again_has_them_again() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    let taken = take(&mut ann, "Take");
    let back = ann.ok("undo", way(&taken, "to_go_back"));
    let forward = way(&back, "to_go_forward_again");
    ann.ok("undo", forward.clone());
    ann.ok("undo", way(&taken, "to_go_back"));
    // Now they are nobody's, so ben may have them.
    take(&mut ben, "Also");
    assert!(ann.fails("undo", forward.clone()).is("taken"));
    ben.write("a.txt", MOVED);
    ben.land("Moved");
    ann.ok("undo", forward);
    ann.write("c.txt", "c\n");
    ann.save();
    ann.land("Take");
    assert_eq!(world.trunk()["a.txt"], MOVED);
    is_trunk(&world, &mut eva);
}

#[test]
fn what_is_taken_back_of_a_persons_edits_is_theirs_again() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    eva.write("b.txt", "wine\n");
    keep(&mut eva);
    let taken = take(&mut ann, "Take");
    assert!(ben.start("Else").get("not_on_trunk").is_none());
    assert!(ben.fails("undo", json!({ "what": ".", "at": "eva" })).is("taken"));
    ann.ok("undo", json!({ "what": "b.txt" }));
    ben.ok("undo", json!({ "what": ".", "at": "eva" }));
    assert_eq!((ben.read("a.txt").as_str(), ben.read("b.txt").as_str()), (A, "wine\n"));
    ben.write("b.txt", "b\n");
    ben.write("wine.txt", "wine\n");
    ben.land("Wine");
    // Ann goes back to nothing, and gets the cheese again out of a save that has all of it.
    let all = ann.ok("undo", way(&taken, "to_go_back"));
    let all = all["to_go_forward_again"].as_str().unwrap().strip_prefix("undo ").unwrap();
    ann.ok("undo", json!({ "what": "a.txt", "at": all }));
    ann.write("a.txt", MOVED);
    ann.land("Moved");
    assert_eq!((world.trunk()["a.txt"].as_str(), world.trunk()["b.txt"].as_str()), (MOVED, "b\n"));
    is_trunk(&world, &mut eva);
}

#[test]
fn an_answer_that_gets_lost_brings_nothing_back() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    take(&mut ann, "Take");
    ann.write("a.txt", MOVED);
    ann.save();
    lands(&mut ben, "b.txt", "bee\n");
    eva.write("n.txt", "note\n");
    eva.lost("", "keep", json!({}));
    ann.land("Moved");
    eva.write("ideas.txt", "Wine\n");
    keep(&mut eva);
    assert_eq!((eva.read("a.txt"), eva.read("b.txt")), (world.trunk()["a.txt"].clone(), "bee\n".into()));
    assert_eq!((eva.read("n.txt"), eva.read("ideas.txt")), ("note\n".into(), "Wine\n".into()));
}

#[test]
fn a_person_who_never_got_what_landed_keeps_their_own_version() {
    let (world, mut eva, mut ann, _) = with_edits(CHEESE);
    lands(&mut ann, "b.txt", "bee\n");
    eva.lost("", "keep", json!({}));
    // She writes where trunk has something else by now, which she hasn't seen.
    eva.write("b.txt", "eva\n");
    keep(&mut eva);
    assert_eq!((eva.read("a.txt").as_str(), eva.read("b.txt").as_str()), (CHEESE, "eva\n"));
    take(&mut ann, "Settle");
    ann.write("b.txt", "both\n");
    ann.write("a.txt", MOVED);
    ann.land("Settled");
    is_trunk(&world, &mut eva);
}

#[test]
fn a_person_goes_on_editing_after_two_answers_that_got_lost() {
    let (world, mut eva, mut ann, _) = with_edits(CHEESE);
    lands(&mut ann, "b.txt", "bee\n");
    eva.lost("", "keep", json!({}));
    eva.write("ideas.txt", "Wine\n");
    eva.lost("", "keep", json!({}));
    eva.write("b.txt", "eva\n");
    keep(&mut eva);
    assert_eq!((&*eva.read("a.txt"), &*eva.read("b.txt"), &*eva.read("ideas.txt")), (CHEESE, "eva\n", "Wine\n"));
    take(&mut ann, "Settle");
    ann.write("b.txt", "both\n");
    ann.land("Settled");
    is_trunk(&world, &mut eva);
}

#[test]
fn what_a_person_has_undone_stays_undone_if_the_answer_gets_lost() {
    let (_world, mut eva, ..) = with_edits(CHEESE);
    eva.lost("7", "undo", json!({ "what": "a.txt" }));
    eva.write("c.txt", "c\n");
    eva.again("7", "undo", json!({ "what": "a.txt" }));
    assert_eq!((eva.read("a.txt").as_str(), eva.read("c.txt").as_str()), (A, "c\n"));
}

#[test]
fn only_one_brings_a_persons_edit_also_if_they_give_the_task_back_or_disappear() {
    for disappears in [false, true] {
        let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
        take(&mut ann, "Take");
        ann.write("a.txt", MOVED);
        ann.save();
        let task = world.column("SELECT 'T' || id FROM tasks WHERE title = 'Take'").remove(0);
        if disappears { world.time_out() } else { _ = ann.ok("task", json!({ "task": task, "state": "open" })) }
        assert!(ben.start("Else").get("not_on_trunk").is_none());
        let taken = ben.fails("undo", json!({ "what": ".", "at": "eva" }));
        assert!(taken.is("taken") && taken.next[0].contains(&format!("start {task}")), "{taken:?}");
        let mut cid = if disappears { ann } else { world.agent("cid") };
        cid.start(&task);
        cid.land("Moved");
        assert_eq!(world.trunk()["a.txt"], MOVED);
        is_trunk(&world, &mut eva);
    }
}

#[test]
fn a_person_lands_what_somebody_has_taken_along() {
    for in_line in [false, true] {
        let (world, mut eva, mut ann, _) = with_edits(CHEESE);
        take(&mut ann, "Take");
        ann.write("a.txt", MOVED);
        ann.save();
        if in_line {
            // Both wait for the same check, and neither knows of the other.
            world.check("true");
            eva.land("Cheese");
            ann.land("Moved");
            let _line = world.line();
            world.settled();
        } else {
            eva.land("Cheese");
            ann.land("Moved");
        }
        assert_eq!(world.trunk()["a.txt"], MOVED);
        is_trunk(&world, &mut eva);
    }
}

#[test]
fn a_persons_landing_that_collides_leaves_their_folder_alone() {
    for (in_line, is_away) in [(false, false), (true, false), (true, true)] {
        let (world, mut eva, mut ann, mut ben) = with_edits(A);
        if in_line {
            world.check("true");
            ann.start("T");
            ann.write("b.txt", "ann\n");
            ann.land("T");
            eva.write("b.txt", "eva\n");
            eva.land("E");
            let _line = world.line();
            world.settled();
            world.rules(json!({ "checks": [] }));
        } else {
            lands(&mut ann, "b.txt", "ann\n");
            eva.write("b.txt", "eva\n");
            let said = eva.land("E");
            assert!(said["next"].as_str().unwrap().contains("undo . --at W"), "{said:#}");
        }
        keep(&mut eva);
        assert_eq!(eva.read("b.txt"), "eva\n");
        if is_away {
            world.time_out();
            eva.write("c.txt", "c\n");
            keep(&mut eva);
        }
        assert!(ben.start("Settle").to_string().contains("nothing new gets there"));
        ben.ok("undo", json!({ "what": ".", "at": "eva" }));
        ben.write("b.txt", "both\n");
        ben.land("Settled");
        is_trunk(&world, &mut eva);
        assert_eq!(world.count("SELECT count(*) FROM tasks WHERE agent = 'eva' AND state = 'taken'"), 0);
        // And it goes on.
        lands(&mut ben, "a.txt", "a\n");
        is_trunk(&world, &mut eva);
    }
}

#[test]
fn an_agent_takes_a_file_along_and_puts_it_somewhere_else() {
    let (world, mut eva, mut ann, _) = with_edits(A);
    eva.write("new.txt", "Evas\nnew\nfile\n");
    keep(&mut eva);
    take(&mut ann, "Take");
    ann.remove("new.txt");
    ann.write("docs/notes.txt", "Notes:\nEvas\nnew\nfile\n");
    ann.land("Take");
    is_trunk(&world, &mut eva);
}

#[test]
fn a_new_file_of_a_person_moves_with_its_directory_and_still_only_one_brings_it() {
    let world = World::with(&[("src/a.txt", A), ("src/b.txt", "b\nb\nb\n")]);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    keep(&mut eva);
    eva.write("src/new.txt", "Evas\n");
    eva.write("x.txt", "x\n");
    keep(&mut eva);
    ann.start("Take");
    ann.ok("undo", json!({ "what": "src", "at": "eva" }));
    ben.start("Move");
    for path in ["a.txt", "b.txt"] {
        let text = ben.read(&format!("src/{path}"));
        ben.remove(&format!("src/{path}"));
        ben.write(&format!("lib/{path}"), &text);
    }
    ben.land("Moved");
    keep(&mut eva);
    ann.save();
    assert_eq!((eva.read("lib/new.txt"), ann.read("lib/new.txt")), ("Evas\n".into(), "Evas\n".into()));
    assert!(ben.start("Else").to_string().contains("folder: x.txt."));
    assert!(ben.fails("undo", json!({ "what": "lib", "at": "eva" })).is("taken"));
    ann.write("lib/new.txt", "Anns\n");
    ann.land("Take");
    keep(&mut eva);
    assert_eq!(eva.read("lib/new.txt"), "Anns\n");
}

#[test]
fn only_one_brings_an_edit_also_if_the_person_renames_the_file() {
    // Of a tiny file nobody can tell.
    let list = |cheese: &str| format!("bread\n{cheese}milk\neggs\napples\nsomething for the children\n");
    let world = World::with(&[("list.txt", &list(""))]);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    keep(&mut eva);
    eva.write("list.txt", &list("cheese\n"));
    keep(&mut eva);
    take(&mut ann, "Take");
    eva.remove("list.txt");
    eva.write("shop.txt", &(list("cheese\n") + "salt\n"));
    eva.write("x.txt", "x\n");
    keep(&mut eva);
    take(&mut ben, "Else");
    assert_eq!((ben.files.contains_key("shop.txt"), ben.read("list.txt"), ben.read("x.txt")), (false, list(""), "x\n".into()));
    ben.land("Else");
    ann.write("list.txt", &list("Gouda\n"));
    ann.land("Gouda");
    // What is left is the new name, and what she has added.
    keep(&mut eva);
    take(&mut ben, "The rest");
    ben.land("The rest");
    assert_eq!((world.trunk().contains_key("list.txt"), &*world.trunk()["shop.txt"]), (false, &*(list("Gouda\n") + "salt\n")));
    is_trunk(&world, &mut eva);
}

#[test]
fn whoever_needed_no_edits_has_decided_only_what_collided_with_trunk() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    eva.write("b.txt", "eva\n");
    keep(&mut eva);
    take(&mut ann, "Take");
    lands(&mut ben, "b.txt", "ben\n");
    ann.save();
    ann.write("a.txt", A);
    ann.write("b.txt", "ben\n");
    ann.save();
    ann.ok("task", json!({ "task": "T2", "state": "done", "note": "Ben's is better." }));
    keep(&mut eva);
    assert_eq!((eva.read("a.txt").as_str(), eva.read("b.txt").as_str()), (CHEESE, "ben\n"));
    take(&mut ann, "The rest");
    ann.land("The rest");
    is_trunk(&world, &mut eva);
}

#[test]
fn two_folders_of_a_person_never_overwrite_each_other() {
    let (_world, mut eva, mut ann, mut ben) = with_edits(A);
    let mut there = eva.elsewhere();
    keep(&mut there);
    ann.start("More");
    there.write("b.txt", "there\n");
    there.lost("", "keep", json!({}));
    eva.write("a.txt", "here\n");
    keep(&mut eva);
    there.write("c.txt", "more\n");
    keep(&mut there);
    keep(&mut eva);
    assert_eq!(eva.files, there.files);
    assert_eq!((eva.read("a.txt"), eva.read("b.txt"), eva.read("c.txt")), ("here\n".into(), "there\n".into(), "more\n".into()));
    // Where both write, the first one counts, and whoever is at work hears of the other.
    eva.write("a.txt", "x\n");
    keep(&mut eva);
    there.write("a.txt", "y\n");
    there.write("new.txt", "new\n");
    keep(&mut there);
    keep(&mut eva);
    assert_eq!((&eva.files, &*eva.read("a.txt"), &*eva.read("new.txt")), (&there.files, "x\n", "new\n"));
    ann.write("d.txt", "d\n");
    let said = ann.land("More").to_string();
    assert!(said.contains("didn't fit"), "{said}");
    is_offered(&mut ben, "y");
}

/// Eva has written "x" and "new.txt" in one folder, and "y" and "more.txt" in another one.
fn in_two_folders() -> (World, Agent, Agent) {
    let (world, mut eva, _, ben) = with_edits(A);
    let mut there = eva.elsewhere();
    keep(&mut there);
    for (who, text, new) in [(&mut eva, "x\n", "new.txt"), (&mut there, "y\n", "more.txt")] {
        who.write("a.txt", text);
        who.write(new, "new\n");
        keep(who);
    }
    keep(&mut eva);
    assert!(eva.files.contains_key("more.txt"));
    (world, eva, ben)
}

#[test]
fn of_what_a_person_writes_in_two_folders_only_what_collides_is_set_apart() {
    let (world, mut eva, mut ben) = in_two_folders();
    eva.remove("more.txt");
    {
        let _line = world.line();
        eva.ok("land", json!({ "summary": "Mine", "why": "-" }));
        world.settled();
    }
    is_offered(&mut ben, "y");
    assert!(ben.files.contains_key("new.txt") && !ben.files.contains_key("more.txt"));
}

#[test]
fn a_file_of_which_one_part_fits_is_set_apart_as_a_whole_and_kept_once() {
    let (world, mut eva, mut ann, mut ben) = with_edits(A);
    let mut there = eva.elsewhere();
    keep(&mut there);
    eva.write("a.txt", CHEESE);
    keep(&mut eva);
    there.write("a.txt", &(A.replace("1\n", "1\nwater\n") + "salt\n"));
    there.write("new.txt", "new\n");
    keep(&mut there);
    keep(&mut eva);
    assert_eq!((&*eva.read("a.txt"), &*eva.read("new.txt")), (CHEESE, "new\n"));
    is_offered(&mut ben, "water");
    assert!(!ben.files.contains_key("new.txt"));
    assert!(ben.read("a.txt").contains("salt"));
    ben.land("Water and salt");
    take(&mut ann, "Cheese");
    ann.write("a.txt", &(CHEESE.replace("cheese\n", "cheese\nwater\n") + "salt\n"));
    ann.write("new.txt", "better\n");
    ann.land("Cheese");
    is_trunk(&world, &mut eva);
    is_trunk(&world, &mut there);
    assert_eq!(eva.read("new.txt"), "better\n");
}

#[test]
fn what_was_set_apart_is_offered_to_nobody_after_somebody_has_thrown_it_out() {
    for state in ["done", "cancelled"] {
        let (world, mut eva, mut ben) = in_two_folders();
        is_offered(&mut ben, "y");
        ben.ok("undo", json!({ "what": "." }));
        assert!(!ben.read("a.txt").contains('y'));
        ben.ok("task", json!({ "task": world.column("SELECT 'T' || max(id) FROM tasks")[0], "state": state, "note": "Not wanted." }));
        let begun = ben.start("Else")["not_on_trunk"].to_string();
        assert!(begun.contains("a.txt") && !begun.contains("didn't fit"), "{state}: {begun}");
        keep(&mut eva);
        // It is still there for whoever wants it after all.
        let work = world.column("SELECT 'W' || max(id) FROM workspaces WHERE agent = 'eva'").remove(0);
        ben.ok("undo", json!({ "what": ".", "at": work }));
        assert!(ben.read("a.txt").contains('y'));
    }
}

#[test]
fn somebody_who_took_only_a_part_of_what_was_set_apart_decides_nothing_about_the_rest() {
    let (world, mut eva, _, mut ben) = with_edits(A);
    let mut there = eva.elsewhere();
    keep(&mut there);
    for (who, text) in [(&mut eva, "x\n"), (&mut there, "y\n")] {
        ["a.txt", "b.txt"].iter().for_each(|path| who.write(path, text));
        keep(who);
    }
    let work = world.column("SELECT 'W' || max(id) FROM workspaces WHERE agent = 'eva'").remove(0);
    ben.start("A part");
    ben.ok("undo", json!({ "what": "a.txt", "at": work }));
    ben.write("a.txt", "z\n");
    ben.land("A part");
    let begun = ben.start("Else")["not_on_trunk"].to_string();
    assert!(begun.contains("b.txt") && begun.contains("didn't fit"), "{begun}");
}

#[test]
fn of_what_was_set_apart_only_the_newest_three_are_told() {
    let (_world, mut eva, _, mut ben) = with_edits(A);
    let mut there = eva.elsewhere();
    for i in 0..5 {
        keep(&mut there);
        keep(&mut eva);
        for (who, text) in [(&mut eva, "x"), (&mut there, "y")] {
            who.write("a.txt", &format!("{text}{i}\n"));
            keep(who);
        }
    }
    let begun = ben.start("Else")["not_on_trunk"].clone();
    assert_eq!(begun.as_array().unwrap().iter().filter(|line| line.to_string().contains("didn't fit")).count(), 3, "{begun}");
}

#[test]
fn what_was_set_apart_is_over_once_somebody_has_landed_it() {
    let (world, mut eva, mut ben) = in_two_folders();
    let active = || world.count("SELECT count(*) FROM workspaces WHERE agent = 'eva' AND state = 'active'");
    is_offered(&mut ben, "y");
    ben.write("a.txt", "y\n");
    keep(&mut eva);
    assert_eq!(active(), 2, "ben may still give it back");
    ben.land("What eva wrote");
    keep(&mut eva);
    assert_eq!(active(), 1);
}

#[test]
fn what_was_set_apart_is_over_if_trunk_has_it_anyway() {
    let (world, mut eva, mut ben) = in_two_folders();
    lands(&mut ben, "a.txt", "y\n");
    keep(&mut eva);
    assert_eq!(world.count("SELECT count(*) FROM workspaces WHERE agent = 'eva' AND state = 'active'"), 1);
}

#[test]
fn a_person_comes_back_from_a_review_to_their_edits() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    world.rules(json!({ "approvals": 1 }));
    ann.start("New");
    ann.write("new.txt", "new\n");
    let id = ann.land("New")["handed_in"].clone();
    eva.ok("start", json!({ "what": id }));
    assert_eq!(eva.read("a.txt"), A);
    eva.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    assert_eq!(eva.read("a.txt"), CHEESE);
    take(&mut ben, "Take");
    assert_eq!(ben.read("a.txt"), CHEESE);
    let said = eva.fails("start", json!({}));
    assert!(said.is("for_agents"), "{said:?}");
}

#[test]
fn what_another_folder_has_edited_is_known_also_after_two_weeks() {
    let (world, mut eva, _, mut ben) = with_edits(A);
    let mut there = eva.elsewhere();
    for who in [&mut eva, &mut there] {
        keep(who);
    }
    eva.write("a.txt", CHEESE);
    keep(&mut eva);
    lands(&mut ben, "b.txt", "ben\n");
    keep(&mut eva);
    world.weeks_pass();
    there.write("a.txt", &A.replace("1\n", "1\nwater\n"));
    keep(&mut there);
    keep(&mut eva);
    assert_eq!((eva.read("a.txt"), there.read("a.txt")), (CHEESE.into(), CHEESE.into()));
    is_offered(&mut ben, "water");
}

/// Eva has edits of her own, and looks at something of ann's at the same place.
fn in_a_review() -> (World, Agent, Agent, Agent, Value) {
    let (world, eva, mut ann, ben) = with_edits(CHEESE);
    world.rules(json!({ "approvals": 1 }));
    ann.start("Wine");
    ann.write("a.txt", &A.replace("1\n", "1\nwine\n"));
    let id = ann.land("Wine")["handed_in"].clone();
    (world, eva, ann, ben, id)
}

/// What eva wrote is in none of her files any more, and whoever begins something hears where it is.
fn is_offered(ben: &mut Agent, text: &str) {
    let begun = ben.start("What eva wrote")["not_on_trunk"].to_string();
    let at = begun.split("undo . --at W").nth(1).unwrap_or_else(|| panic!("{begun}"));
    let work = at.split(|c: char| !c.is_ascii_digit()).next().unwrap();
    ben.ok("undo", json!({ "what": ".", "at": format!("W{work}") }));
    assert!(ben.read("a.txt").contains(text), "{}", ben.read("a.txt"));
}

#[test]
fn however_a_review_ends_what_the_person_still_wrote_there_is_kept_and_their_folder_goes_on() {
    type End = fn(&World, &mut Agent, &mut Agent, &Value);
    let ends: [(&str, End); 4] = [
        ("cancelled", |world, ann, _, _| _ = ann.ok("task", json!({ "task": world.column("SELECT 'T' || max(id) FROM tasks")[0], "state": "cancelled", "note": "No." }))),
        ("landed", |_, _, ben, id| {
            ben.ok("start", json!({ "what": id }));
            ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
        }),
        ("ran out", |world, _, _, _| world.time_out()),
        ("taken back", |_, ann, _, _| {
            ann.write("a.txt", "beer\n");
            ann.land("Beer");
        }),
    ];
    for (how, end) in ends {
        let (world, mut eva, mut ann, mut ben, id) = in_a_review();
        eva.ok("start", json!({ "what": id }));
        end(&world, &mut ann, &mut ben, &id);
        eva.write("a.txt", &A.replace("1\n", "1\nwater\n"));
        eva.write("new.txt", "new\n");
        for _ in 0..2 {
            eva.ok("keep", json!({}));
        }
        assert!(eva.files.contains_key("new.txt"), "{how}");
        if eva.read("a.txt") == CHEESE {
            is_offered(&mut ben, "water");
        } else {
            // Then she is still in it.
            assert!(eva.read("a.txt").contains("water"), "{how}: {}", eva.read("a.txt"));
        }
    }
}

#[test]
fn a_folder_goes_on_also_if_the_other_one_shows_a_review_by_now() {
    let (_world, mut eva, _, mut ben, id) = in_a_review();
    let mut there = eva.elsewhere();
    keep(&mut there);
    eva.write("a.txt", &CHEESE.replace("cheese", "old cheese"));
    keep(&mut eva);
    eva.ok("start", json!({ "what": id }));
    there.write("a.txt", &CHEESE.replace("cheese", "water"));
    keep(&mut there);
    assert!(there.read("a.txt").contains("wine"));
    is_offered(&mut ben, "water");
}

/// What she has repaired lands no more with it, and trunk has something else there by now.
#[test]
fn a_person_comes_back_to_their_edits_also_if_what_they_repaired_has_landed() {
    let (world, mut eva, mut ann, mut ben, id) = in_a_review();
    eva.ok("start", json!({ "what": id }));
    eva.write("a.txt", &A.replace("1\n", "1\nwater\n"));
    keep(&mut eva);
    ben.ok("start", json!({ "what": id }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    {
        let _line = world.line();
        world.settled();
    }
    assert!(world.trunk()["a.txt"].contains("wine"));
    keep(&mut eva);
    assert_eq!(eva.read("a.txt"), CHEESE);
    is_offered(&mut ann, "water");
}

/// Eva begins a second review without having finished the first one, of a file that is there in neither.
fn in_the_next_review(text: &str) -> (World, Agent, Agent, Agent, [Value; 2]) {
    let (world, mut eva, mut ann, mut ben) = with_edits(text);
    world.rules(json!({ "approvals": 1 }));
    let ids = [(&mut ann, "one.txt"), (&mut ben, "two.txt")].map(|(who, path)| {
        who.start(path);
        who.write(path, "1\n");
        who.land(path)["handed_in"].clone()
    });
    ids.iter().for_each(|id| _ = eva.ok("start", json!({ "what": id })));
    (world, eva, ann, ben, ids)
}

#[test]
fn what_a_person_writes_in_another_folder_is_never_a_part_of_an_earlier_review() {
    let (world, mut eva, mut ann, mut ben, [one, _]) = in_the_next_review(A);
    let mut there = eva.elsewhere();
    there.write("mine.txt", "mine\n");
    keep(&mut there);
    ben.ok("start", json!({ "what": one }));
    ben.ok("review", json!({ "verdict": "changes", "text": "No." }));
    ann.ok("start", json!({}));
    assert!(!ann.files.contains_key("mine.txt"));
    world.time_out();
    for who in [&mut eva, &mut there] {
        keep(who);
        assert!(who.files.contains_key("mine.txt"));
    }
}

#[test]
fn edits_that_wait_for_the_second_review_in_a_row_are_not_called_lost() {
    let (_world, mut eva, mut ann, ..) = in_the_next_review(CHEESE);
    let begun = ann.start("Else")["not_on_trunk"].to_string();
    assert!(begun.contains("a.txt") && !begun.contains("didn't fit"), "{begun}");
    assert!(eva.files.contains_key("two.txt"));
    eva.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    keep(&mut eva);
    assert_eq!(eva.read("a.txt"), CHEESE);
}

#[test]
fn what_a_person_wrote_before_they_got_a_review_is_no_part_of_it() {
    let (world, mut eva, _, _, id) = in_a_review();
    eva.lost("", "start", json!({ "what": id }));
    eva.write("a.txt", &CHEESE.replace("cheese", "more cheese"));
    keep(&mut eva);
    assert!(eva.read("a.txt").contains("wine") && !eva.read("a.txt").contains("cheese"));
    eva.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    keep(&mut eva);
    assert_eq!(eva.read("a.txt"), CHEESE.replace("cheese", "more cheese"));
    assert!(!world.trunk()["a.txt"].contains("cheese"));
}

#[test]
fn a_folder_whose_last_state_nobody_knows_any_more_goes_on() {
    let (world, mut eva, _, mut ben) = with_edits(CHEESE);
    lands(&mut ben, "a.txt", MOVED);
    eva.lost("", "keep", json!({}));
    world.weeks_pass();
    eva.write("a.txt", &CHEESE.replace("8\n", "8\nwater\n"));
    keep(&mut eva);
    assert_eq!(eva.read("a.txt"), CHEESE.replace("8\n", "8\ncheese\n"));
    is_offered(&mut ben, "water");
}

#[test]
fn a_person_never_gets_two_versions_of_somebody_elses_work() {
    let (_world, mut eva, mut ann, _) = with_edits(CHEESE);
    ann.start("Wine");
    ann.write("a.txt", "1\nwine\n2\n3\n4\n5\n6\n7\n8\n");
    ann.save();
    assert!(eva.fails("undo", json!({ "what": "a.txt", "at": "ann" })).is("collides"));
    assert_eq!(eva.read("a.txt"), CHEESE);
}

/// One had stopped, and nobody could know that yet. Whoever went on with its files was warned about them.
#[test]
fn what_is_made_out_of_taken_edits_collides_with_others_also_where_it_is_none_without_them() {
    let world = World::with(&[("a.txt", A)]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("Cheese");
    ann.write("a.txt", CHEESE);
    ann.save();
    ben.start("Blue cheese");
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    ben.write("a.txt", &CHEESE.replace("cheese", "blue cheese").replace('7', "seven"));
    ben.save();
    cid.start("Numbers");
    // That goes with what ann has, and not with what ben has made out of it.
    cid.write("a.txt", &A.replace('7', "VII"));
    let heard = [cid.save().to_string(), cid.news()].concat();
    assert!(heard.contains("those of ben don't merge: line 8 in a.txt") && !heard.contains("those of ann"), "{heard}");
    let heard = ben.news();
    assert!(heard.contains("those of cid don't merge: line 8 in a.txt"), "{heard}");
}

#[test]
fn whoever_takes_the_files_of_an_agent_along_hears_only_what_is_new_there() {
    let world = World::with(&[("a.txt", A), ("b.txt", A)]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Cheese");
    ann.write("a.txt", CHEESE);
    ann.save();
    ben.start("What ann has begun");
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    let quiet = |ben: &mut Agent, text: &str| {
        ben.write("a.txt", text);
        let heard = [ben.save().to_string(), ben.news(), ben.ok("show", json!({ "what": "a.txt" }))["near"].to_string()];
        assert!(!heard.iter().any(|heard| heard.contains("ann")), "{heard:?}");
    };
    quiet(&mut ben, &CHEESE.replace("cheese", "blue cheese"));
    // She is still there, and hears of him. He knows what she has.
    ann.write("b.txt", CHEESE);
    let heard = ann.save().to_string();
    assert!(heard.contains("those of ben don't merge: line 2 in a.txt"), "{heard}");
    quiet(&mut ben, &CHEESE.replace("cheese", "old cheese"));
    // But not what he hasn't got from her, nor what she does with it from now on.
    ben.write("b.txt", &CHEESE.replace("cheese", "wine"));
    let news = ben.save().to_string();
    assert!(news.contains("those of ann don't merge: line 2 in b.txt") && !news.contains("a.txt"), "{news}");
    ann.write("a.txt", &CHEESE.replace("cheese", "red cheese"));
    ann.save();
    let news = ben.save().to_string();
    assert!(news.contains("those of ann don't merge: line 2 in a.txt"), "{news}");
}

#[test]
fn whoever_has_landed_a_first_step_still_has_the_files_of_the_other() {
    let world = World::with(&[("a.txt", A), ("b.txt", A)]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Cheese");
    ann.write("a.txt", CHEESE);
    ann.write("b.txt", CHEESE);
    ann.save();
    ben.start("What ann has begun");
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    ben.write("b.txt", A);
    assert!(ben.ok("land", json!({ "summary": "Cheese", "why": "A test", "more": true })).get("landed").is_some());
    ben.write("b.txt", &CHEESE.replace("cheese", "old cheese"));
    let heard = [ben.save().to_string(), ben.news()];
    assert!(!heard.iter().any(|heard| heard.contains("ann")), "{heard:?}");
}

#[test]
fn an_edit_that_is_in_a_stash_for_a_moment_is_still_the_same_one() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    take(&mut ann, "Take");
    eva.write("a.txt", A);
    keep(&mut eva);
    eva.write("a.txt", CHEESE);
    keep(&mut eva);
    ben.start("Take it too");
    assert!(ben.fails("undo", json!({ "what": ".", "at": "eva" })).is("taken"));
    ann.write("a.txt", MOVED);
    ann.land("Moved");
    is_trunk(&world, &mut eva);
}

#[test]
fn an_edit_that_has_landed_while_it_was_in_a_stash_is_not_taken_back() {
    let (world, mut eva, mut ann, _) = with_edits(CHEESE);
    take(&mut ann, "Take");
    ann.write("a.txt", MOVED);
    ann.land("Moved");
    eva.write("a.txt", A);
    is_trunk(&world, &mut eva);
}

#[test]
fn whoever_took_back_what_somebody_has_landed_since_does_not_stay_behind_unnoticed() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    eva.write("more.txt", "more\n");
    keep(&mut eva);
    take(&mut ann, "Take");
    eva.write("a.txt", A);
    keep(&mut eva);
    ann.write("a.txt", "1\ncheese and wine\n2\n3\n4\n5\n6\n7\n8\n");
    ann.land("With wine");
    keep(&mut eva);
    let told = ben.start("Look")["not_on_trunk"].to_string();
    assert!(told.contains("a.txt") && told.contains("nothing new gets there"), "{told}");
    ben.ok("undo", json!({ "what": ".", "at": "eva" }));
    ben.write("a.txt", A);
    ben.land("Without");
    is_trunk(&world, &mut eva);
}

#[test]
fn loose_edits_that_go_into_another_task_are_still_the_same_ones() {
    let world = World::with(&[("a.txt", A), ("b.txt", "b\n")]);
    let [mut ann, mut ben, mut cal] = ["ann", "ben", "cal"].map(|name| world.agent(name));
    cal.start("Begun");
    cal.write("b.txt", "bee\n");
    cal.ok("task", json!({ "state": "open", "note": "Somebody else." }));
    ann.save();
    ann.write("a.txt", CHEESE);
    ann.save();
    world.time_out();
    ben.start("Take");
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    ann.ok("start", json!({ "what": "T2" }));
    assert_eq!((ann.read("a.txt"), ann.read("b.txt")), (CHEESE.into(), "bee\n".into()));
    ben.write("a.txt", MOVED);
    ben.land("Moved");
    ann.land("Finished");
    assert_eq!((&*world.trunk()["a.txt"], &*world.trunk()["b.txt"]), (MOVED, "bee\n"));
}

/// Of two edits, one collides with trunk and has been settled. Whichever goes back to eva, the other lands.
#[test]
fn a_part_of_what_somebody_took_along_can_go_back_also_after_a_collision() {
    for (back, lands_too, own) in [("a.txt", "b.txt", "eva\n"), ("b.txt", "a.txt", "also\n")] {
        let (world, mut eva, mut ann, mut ben) = with_edits("eva\n");
        eva.write("b.txt", "also\n");
        keep(&mut eva);
        lands(&mut ben, lands_too, "ben\n");
        take(&mut ann, "Take");
        ann.write(lands_too, "settled\n");
        ann.save();
        ann.ok("undo", json!({ "what": back }));
        ann.land("Settled");
        keep(&mut eva);
        assert_eq!(world.trunk()[lands_too], "settled\n");
        assert_eq!((eva.read(lands_too), eva.read(back)), ("settled\n".into(), own.into()));
    }
}

#[test]
fn whoever_takes_one_file_along_has_nothing_of_another_that_collides() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    eva.write("b.txt", "eva\n");
    keep(&mut eva);
    lands(&mut ben, "b.txt", "ben\n");
    ann.save();
    ann.ok("undo", json!({ "what": ".", "at": "eva" }));
    world.time_out();
    ben.start("Only the cheese");
    ben.ok("undo", json!({ "what": "a.txt", "at": "ann" }));
    ben.land("Cheese");
    keep(&mut eva);
    assert_eq!((&*world.trunk()["a.txt"], &*world.trunk()["b.txt"]), (CHEESE, "ben\n"));
    assert_eq!(eva.read("b.txt"), "eva\n");
}

#[test]
fn what_goes_from_one_agent_to_the_next_is_still_the_same_edit_of_a_person() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    ann.save();
    ann.ok("undo", json!({ "what": ".", "at": "eva" }));
    world.time_out();
    ben.start("Finish it");
    ben.ok("undo", json!({ "what": ".", "at": "ann" }));
    ben.write("a.txt", MOVED);
    ben.land("Moved");
    is_trunk(&world, &mut eva);
}

#[test]
fn what_a_person_has_edited_can_be_taken_along_while_they_review() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    world.rules(json!({ "approvals": 1 }));
    ann.start("New");
    ann.write("new.txt", "new\n");
    let id = ann.land("New")["handed_in"].clone();
    eva.ok("start", json!({ "what": id }));
    let told = ben.start("Take")["not_on_trunk"].to_string();
    let work = told.split("undo . --at ").nth(1).and_then(|at| at.split('"').next()).unwrap();
    ben.ok("undo", json!({ "what": ".", "at": work }));
    assert_eq!(ben.read("a.txt"), CHEESE);
}

#[test]
fn nobody_gets_what_somebody_else_has_not_settled_yet() {
    let (_world, mut eva, mut ann, mut ben) = with_edits(A);
    ann.start("Edit");
    ann.write("a.txt", "ann\n");
    ann.write("new.txt", "new\n");
    ann.save();
    lands(&mut ben, "a.txt", "ben\n");
    ann.save();
    assert!(ann.read("a.txt").contains("<<<<<<<"));
    for who in [&mut eva, &mut ben] {
        let said = who.fails("undo", json!({ "what": ".", "at": "ann" }));
        assert!(said.is("unsettled") && said.message.contains("ann hasn't settled a.txt"), "{said:?}");
        who.ok("undo", json!({ "what": "new.txt", "at": "ann" }));
        assert!(who.files.contains_key("new.txt") && !who.read("a.txt").contains("<<<<<<<"));
    }
}

#[test]
fn whoever_follows_the_advice_too_late_gets_nothing_a_second_time() {
    let (world, mut eva, mut ann, mut ben) = with_edits(CHEESE);
    let told = ben.start("Take")["not_on_trunk"].to_string();
    let work = told.split("undo . --at ").nth(1).and_then(|at| at.split('"').next()).unwrap();
    take(&mut ann, "Take too");
    ann.write("a.txt", MOVED);
    ann.land("Moved");
    is_trunk(&world, &mut eva);
    ben.save();
    ben.write("b.txt", "bee\n");
    for at in [work, "eva"] {
        assert!(ben.fails("undo", json!({ "what": ".", "at": at })).is("nothing_to_undo"));
    }
    assert_eq!((ben.read("a.txt"), ben.read("b.txt")), (MOVED.into(), "bee\n".into()));
}

#[test]
fn whoever_has_thrown_out_what_they_took_along_keeps_nobody_from_it() {
    let (_world, _eva, mut ann, mut ben) = with_edits(CHEESE);
    ann.save();
    ann.ok("undo", json!({ "what": ".", "at": "eva" }));
    ann.write("a.txt", A);
    ann.save();
    take(&mut ben, "Take");
    assert_eq!(ben.read("a.txt"), CHEESE);
}

/// Three agents, two functions, and what each hears. Ann has changed `one` and ben has it from her.
#[test]
fn what_somebody_has_taken_along_is_in_the_way_of_whoever_made_it() {
    let text = |one: &str, two: &str| format!("pub fn one() -> u32 {{\n    {one}\n}}\n\n// Between them.\n// So that they merge.\n// Each alone.\n\npub fn two() -> u32 {{\n    {two}\n}}\n");
    let world = World::with(&[("a.rs", &text("1", "2")), ("b.rs", "b\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    world.check("true");
    ann.start("One");
    ann.write("a.rs", &text("10", "2"));
    let step = ann.land("One")["handed_in"].clone();
    ben.start("Two");
    ben.ok("undo", json!({ "what": ".", "at": step }));
    assert_eq!(ben.read("a.rs"), text("10", "2"));
    ben.save();
    // Cid is in ann's way, and not in ben's.
    cid.start("Three");
    cid.write("a.rs", &text("100", "2"));
    let heard = cid.news();
    assert!(heard.contains("those of ann don't merge: one() in a.rs") && !heard.contains("ben"), "{heard}");
    assert!(!ben.news().contains("cid"));
    // What ben does himself is his, in the same file too.
    ben.write("a.rs", &text("10", "20"));
    ben.save();
    let heard = cid.news();
    assert!(!heard.contains("ben"), "{heard}");
    cid.write("a.rs", &text("100", "200"));
    let heard = cid.news();
    assert!(heard.contains("those of ben don't merge: two() in a.rs"), "{heard}");
    assert!(ben.news().contains("those of cid don't merge: two() in a.rs"));
    // The same once trunk has them.
    let _line = world.line();
    world.settled();
    ben.save();
    assert!(!ben.news().contains("one()"));
}

#[test]
fn what_was_taken_along_and_taken_out_again_is_nobody_elses() {
    let world = World::with(&[("a.rs", "pub fn one() -> u32 {\n    1\n}\n"), ("b.rs", "b\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("One");
    ann.write("a.rs", "pub fn one() -> u32 {\n    10\n}\n");
    ann.save();
    ben.start("Two");
    ben.ok("undo", json!({ "what": "a.rs", "at": "ann" }));
    ben.ok("undo", json!({ "what": "a.rs" }));
    ben.write("a.rs", "// Counts.\npub fn one() -> u32 {\n    1\n}\n");
    ben.save();
    cid.start("Three");
    cid.write("a.rs", "// Counts from one.\npub fn one() -> u32 {\n    1\n}\n");
    assert!(cid.news().contains("those of ben don't merge"));
}

const ONE: &str = "pub fn one() -> u32 {\n    1\n}\n";

#[test]
fn what_its_author_has_dropped_is_in_the_way_of_whoever_still_has_it() {
    let world = World::with(&[("a.rs", ONE), ("b.rs", "b\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("One");
    ann.write("a.rs", &ONE.replace('1', "10"));
    ann.save();
    ben.start("Two");
    ben.ok("undo", json!({ "what": "a.rs", "at": "ann" }));
    ben.save();
    ann.ok("undo", json!({ "what": "a.rs" }));
    ann.write("b.rs", "ann\n");
    ann.save();
    cid.start("Three");
    cid.write("a.rs", &ONE.replace('1', "100"));
    let heard = cid.news();
    assert!(heard.contains("those of ben don't merge: one() in a.rs") && !heard.contains("ann"), "{heard}");
    assert!(ben.news().contains("those of cid don't merge: one() in a.rs"));
}

#[test]
fn an_earlier_landing_of_who_is_gone_brings_nothing_that_came_after_it() {
    let world = World::with(&[("a.rs", ONE), ("b.rs", "b\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("One");
    ann.write("b.rs", "ann\n");
    let step = ann.ok("land", json!({ "summary": "A step", "why": "It is done.", "more": true }));
    assert!(step["landed"].is_string(), "{step:#}");
    ann.write("a.rs", &ONE.replace('1', "10"));
    ann.save();
    ben.start("Two");
    ben.ok("undo", json!({ "what": "a.rs", "at": "ann" }));
    ben.save();
    world.time_out();
    ben.save();
    cid.start("Three");
    cid.write("a.rs", &ONE.replace('1', "100"));
    let heard = cid.news();
    assert!(heard.contains("those of ben don't merge: one() in a.rs"), "{heard}");
    assert!(ben.news().contains("those of cid don't merge: one() in a.rs"));
}

/// It looks like a false alarm, as one has only what the other has made. But whoever lands second has to settle it.
#[test]
fn who_goes_on_with_what_another_has_taken_along_is_in_their_way() {
    for (anns, bens) in [("red cheese", "cheese"), ("cheese", "blue cheese"), ("red cheese", "blue cheese")] {
        let world = World::with(&[("a.txt", A), ("b.txt", A)]);
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ann.start("Cheese");
        ann.write("a.txt", CHEESE);
        ann.save();
        ben.start("Wine");
        ben.ok("undo", json!({ "what": ".", "at": "ann" }));
        ben.write("b.txt", "wine\n");
        ben.save();
        ann.write("a.txt", &CHEESE.replace("cheese", anns));
        ben.write("a.txt", &CHEESE.replace("cheese", bens));
        let heard = [ann.news(), ben.news(), ann.news()].concat();
        assert!(heard.contains("don't merge: line 2 in a.txt"), "{anns}, {bens}: {heard}");
        ben.land("Wine");
        assert!(ann.ok("save", json!({}))["collides"][0]["path"] == "a.txt:2", "{anns}, {bens}");
    }
}

#[test]
fn what_somebody_does_on_top_of_what_they_took_along_makes_them_a_neighbour() {
    let world = World::with(&[("a.rs", ONE), ("b.rs", "b\n")]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("One");
    ann.write("a.rs", &ONE.replace('1', "10"));
    ann.save();
    ben.start("Two");
    ben.ok("undo", json!({ "what": "a.rs", "at": "ann" }));
    ben.save();
    cid.start("Three");
    cid.write("a.rs", &format!("{ONE}\npub fn three() {{}}\n"));
    cid.save();
    let near = |agent: &mut Agent, other: &str| agent.ok("show", json!({}))["team"].as_array().unwrap().iter().any(|line| line.as_str().unwrap().starts_with(other) && line.as_str().unwrap().contains("Edits a.rs too"));
    assert!(!near(&mut cid, "ben") && !near(&mut ben, "cid") && near(&mut cid, "ann"));
    // Also once something else has landed in that file.
    let mut dan = world.agent("dan");
    dan.start("Four");
    dan.write("a.rs", &format!("pub fn zero() {{}}\n\n{ONE}"));
    dan.land("Four");
    ben.save();
    cid.save();
    assert!(!near(&mut cid, "ben") && !near(&mut ben, "cid"));
    ben.write("a.rs", &format!("pub fn zero() {{}}\n\n{}\npub fn two() {{}}\n", ONE.replace('1', "10")));
    ben.save();
    assert!(near(&mut cid, "ben") && near(&mut ben, "cid"));
}

/// For a day everybody was told about files of a language that the project didn't use any more.
#[test]
fn what_somebody_has_left_in_something_that_is_gone_is_not_said() {
    let world = World::with(&[("web/a.ts", "a\n"), ("web/b.ts", "b\n"), ("c.rs", "c\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ann.write("web/a.ts", "mine\n");
    ann.write("web/new.ts", "new\n");
    ann.save();
    ben.save();
    world.time_out();
    assert!(ben.start("Look")["not_on_trunk"].to_string().contains("web/a.ts"));
    ben.remove("web/a.ts");
    ben.remove("web/b.ts");
    ben.land("No web");
    assert!(ben.start("Else").get("not_on_trunk").is_none() && ben.ok("show", json!({})).get("not_on_trunk").is_none());
}
