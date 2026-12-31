//! What an agent reads at an address.

use super::world::World;
use knujia_core::Result;
use knujia_core::ids::ChangeId;
use knujia_hub::Caller;
use knujia_hub::show::Visit;
use serde_json::json;

fn read(world: &World, since: Option<i64>, what: &str) -> Result<String> {
    world.project.text(&Visit { who: &Caller::named("somebody"), base: "/p/test", since: since.map(ChangeId) }, what)
}

const QUEUE: &str = "/// Jobs that wait.\npub fn next() -> u32 {\n    1\n}\n\npub fn size() -> u32 {\n    2\n}\n";

/// Two changes of ann. The first one is the one with which the project becomes public.
fn world() -> World {
    let w = World::with(&[("README.md", "# Test\n\nIt keeps *jobs*.\n\nMore.\n"), ("src/queue.rs", QUEUE), ("team", "A file.\n"), ("C1", "Another.\n")]);
    let mut ann = w.agent("ann");
    ann.start("Task-hidden");
    ann.write("src/queue.rs", &QUEUE.replace("    1", "    10"));
    ann.ok("land", json!({ "summary": "Early-hidden", "why": "Reason-hidden." }));
    ann.start("Task-hidden again");
    ann.write("src/queue.rs", &QUEUE.replace("    1", "    10").replace("    2", "    20"));
    ann.write("src/new.rs", "pub fn new() {}\n");
    ann.ok("say", json!({ "text": "Note-hidden about src/queue.rs", "to": "all" }));
    ann.ok("land", json!({ "summary": "Sizes are right", "why": "They were wrong." }));
    w
}

/// Every address in a text.
fn addresses(text: &str) -> Vec<String> {
    text.split_whitespace().filter_map(|word| word.trim_matches(|c| "\"',()".contains(c)).strip_prefix("/p/test/")).map(|to| to.trim_end_matches([',', '.']).into()).collect()
}

#[test]
fn an_address_says_the_same_as_show() {
    let w = world();
    for what in ["src/queue.rs", "src/queue.rs:2-4", "src/queue.rs:next", "queue.rs:next", "src", "C1", "T1", "S1", "size", "C1..C2", "@ann"] {
        let reads = read(&w, None, what).unwrap();
        let mut ann = w.agent("ann");
        let shown = knujia_core::reply::render(&ann.ok("show", json!({ "what": what, "at": "trunk" })));
        // The second one is asked for a moment later.
        let without_age = |line: &str| line.split_once(" ago").map_or(line.into(), |(before, after)| format!("{}{after}", before.rsplit_once(' ').map_or("", |(rest, _)| rest)));
        let without_hints = |text: &str| text.lines().filter(|line| !line.contains("show ") && !line.contains("/p/test/") && !line.contains("(you)")).map(without_age).collect::<Vec<_>>();
        if what != "@ann" {
            assert_eq!(without_hints(&reads), without_hints(&shown), "{what}");
        }
    }
    assert!(read(&w, None, "src/queue.rs:next").unwrap().contains("    10"));
    assert!(read(&w, None, &format!("C{}/src/queue.rs", w.count("SELECT max(id) FROM changes"))).unwrap().contains("+    20"));
    assert!(read(&w, None, "team").unwrap().contains("trunk:"), "a page by name wins over a file");
}

#[test]
fn a_project_begins_with_what_it_is_and_every_address_in_an_answer_leads_on() {
    let long: String = (0..900).map(|i| format!("    let value_{i} = {i} + 1; // so that it is long\n")).collect();
    let w = World::with(&[("README.md", "# Test\n\n[![x](y)](z)\n\nIt keeps *jobs*.\n"), ("a dir/long.rs", &format!("pub fn long() {{\n{long}}}\n"))]);
    for since in [None, Some(0), Some(1)] {
        let front = read(&w, since, "").unwrap();
        assert!(front.contains("about: It keeps *jobs*.") && front.contains("\"a dir\"/: long.rs"), "{front}");
        assert!(addresses(&front).contains(&"<path>:120-140".into()), "{front}");
        let cut = read(&w, since, "a dir/long.rs:1-").unwrap();
        let on = addresses(&cut);
        assert!(!cut.contains("show ") && on.len() == 1 && on[0].starts_with("a%20dir/long.rs:"), "{cut}");
        assert!(read(&w, since, &on[0].replace("%20", " ")).unwrap().contains("value_"));
    }
}

#[test]
fn nobody_outside_sees_what_was_before_or_what_is_said() {
    let w = world();
    let head = w.count("SELECT max(id) FROM changes");
    let all = ["", "src", "src/queue.rs", "src/queue.rs:next", "src/queue.rs:size", "src/queue.rs:1-8", "next", "README.md", "src/new.rs", &format!("C{head}"), &format!("C{}", head - 1), &format!("C{}..C{head}", head - 1), &format!("C{head}/src/queue.rs"), &format!("C{}/src/queue.rs", head - 1)];
    for what in all {
        let text = read(&w, Some(head - 1), what).unwrap();
        assert!(!text.contains("hidden"), "{what}:\n{text}");
    }
    assert!(read(&w, Some(head - 1), "src/queue.rs:next").unwrap().contains(&format!("C{}, ", head - 1)), "its story begins with what became public");
    assert!(read(&w, Some(head - 1), "src/queue.rs:size").unwrap().contains("They were wrong."));
    assert!(!read(&w, Some(head - 1), "src/new.rs").unwrap().contains("became public"), "it wasn't there yet");
    // What isn't there and what isn't for them can't be told apart.
    let same = |what: &str| read(&w, Some(head - 1), what).unwrap_err().message.replace(what, "it");
    for what in [&*format!("C{}", head - 2), "C1..", "T1", "S1", "M1", "K1", "W1", "@ann"] {
        assert_eq!(same(what), same("nothing/like/this"), "{what}");
    }
    assert!(read(&w, Some(0), &format!("C{}", head - 1)).unwrap().contains("Early-hidden"), "with its past");
    assert!(read(&w, None, "M1").unwrap().contains("Note-hidden"));
}

#[test]
fn an_address_can_be_anything() {
    let w = world();
    for what in ["/", "..", "../..", ":", "::", ":1", "src/queue.rs:", "src/queue.rs:0-0", "src/queue.rs:9999999999999999999999", "C99999999999999999999", "C1/", "C1/..", "@", "\0", "é:é", "src//queue.rs", &"a/".repeat(5000), &"é".repeat(9000)] {
        for since in [None, Some(0), Some(2), Some(99)] {
            if let Err(e) = read(&w, since, what) {
                assert_eq!(e.status, 404, "{what:.40}: {}", e.message);
            }
        }
    }
}
