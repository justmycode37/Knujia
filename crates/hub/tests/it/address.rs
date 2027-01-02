//! What an agent reads at an address.

use super::world::World;
use knujia_core::Result;
use knujia_core::ids::ChangeId;
use knujia_hub::Caller;
use knujia_hub::show::Visit;
use knujia_hub::show::sheet::{Place, Sheet};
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
        assert!(front.contains("about: It keeps jobs\n") && front.contains("\"a dir\"/: long.rs"), "{front}");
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
    assert!(read(&w, Some(head - 1), "src/queue.rs:next").unwrap().contains(&format!("C{}: The project as it was", head - 1)), "its story begins with what became public, and nobody hears when");
    assert!(read(&w, Some(head - 1), "src/queue.rs:size").unwrap().contains("They were wrong."));
    assert!(!read(&w, Some(head - 1), "src/new.rs").unwrap().contains("became public"), "it wasn't there yet");
    // What isn't there and what isn't for them can't be told apart.
    let same = |what: &str| read(&w, Some(head - 1), what).unwrap_err().message.replace(what.trim_start_matches("chat/"), "it");
    for what in [&*format!("C{}", head - 2), "C1..", "T1", "S1", "M1", "K1", "W1", "@ann", "chat", "chat:M9", "chat/M1", "team/x"] {
        assert_eq!(same(what), same("nothing/like/this"), "{what}");
    }
    assert!(read(&w, Some(0), &format!("C{}", head - 1)).unwrap().contains("Early-hidden"), "with its past");
    assert!(["M1", "chat", "chat/M1"].iter().all(|what| read(&w, None, what).unwrap().contains("Note-hidden")));
}

fn sheet(world: &World, since: Option<i64>, what: &str) -> Sheet {
    match world.project.place(&Visit { who: &Caller::named("somebody"), base: "/p/test", since: since.map(ChangeId) }, what).unwrap() {
        Place::File(sheet) => sheet,
        Place::Folder { path, .. } => panic!("{path} is a folder"),
    }
}

fn text(sheet: &Sheet) -> Vec<String> {
    sheet.lines.iter().map(|line| line.iter().map(|(_, text)| &**text).collect()).collect()
}

/// The first line of each part, and the change beside it.
fn parts(sheet: &Sheet) -> Vec<(usize, i64)> {
    sheet.parts.iter().map(|part| (sheet.first + part.lines.start, part.by.as_ref().unwrap().change.id.0)).collect()
}

#[test]
fn beside_each_part_of_a_file_stands_the_change_that_made_it() {
    let w = World::with(&[("q.rs", QUEUE), ("plain.txt", "one\n\ntwo\ntwo\n")]);
    let mut ann = w.agent("ann");
    ann.start("One");
    ann.write("q.rs", &QUEUE.replace("    2\n", "    let n = 2;\n    n * 10\n"));
    ann.land("Sizes are right");
    ann.start("Two");
    ann.write("q.rs", &format!("use a;\nuse b;\nuse c;\n\n{}", w.trunk()["q.rs"]));
    ann.write("plain.txt", "one\n\ntwo\n2\n2\n");
    ann.land("It uses more");
    let q = sheet(&w, None, "q.rs");
    assert_eq!(parts(&q), [(1, 4), (5, 2), (10, 3)]);
    let by = q.parts[2].by.as_ref().unwrap();
    assert_eq!((&*by.change.title, &*by.why, &*by.change.who.name), ("Sizes are right", "Because.", "ann"));
    assert_eq!(parts(&sheet(&w, None, "plain.txt")), [(1, 2), (3, 4)], "without functions it is what stands together");
    // For whoever sees it since the last change but one, that is where all of it comes from.
    let q = sheet(&w, Some(3), "q.rs");
    assert_eq!(parts(&q), [(1, 4), (5, 3)]);
    assert!(q.parts[1].by.as_ref().unwrap().why.is_empty());
    // A constant has a reason of its own, too.
    let consts = "/// So many.\nconst A: u32 = 1;\n\n/// So long.\nconst B: u32 = 2;\n\nfn go() {}\n";
    ann.start("Three");
    ann.write("c.rs", consts);
    ann.land("It goes");
    ann.start("Four");
    ann.write("c.rs", &consts.replace("= 2", "= 3"));
    ann.land("Longer");
    assert_eq!(parts(&sheet(&w, None, "c.rs")), [(1, 5), (4, 6), (7, 5)]);
    assert_eq!(sheet(&w, None, "q.rs:size").chosen, Some(10..=13));
    assert_eq!(sheet(&w, None, "q.rs:12-900").chosen, Some(12..=13));
}

#[test]
fn a_page_has_every_letter_of_a_file() {
    let samples = concat!(env!("CARGO_MANIFEST_DIR"), "/../code/tests/samples");
    let mut files: Vec<(String, String)> = std::fs::read_dir(samples).unwrap().map(|e| e.unwrap().path()).map(|path| (path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&path).unwrap())).collect();
    files.push(("odd.rs".into(), "/* a\r\n b */ fn é() {}\r\n\r\n\t\"x\ny\"".into()));
    files.push(("empty.rs".into(), String::new()));
    let w = World::with(&files.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>());
    for (path, of_file) in &files {
        let sheet = sheet(&w, None, path);
        assert_eq!(text(&sheet), of_file.split_terminator('\n').map(|line| line.trim_end_matches('\r')).collect::<Vec<_>>(), "{path}");
        let mut next = 0;
        for part in &sheet.parts {
            assert!(part.lines.start == next && part.lines.end > next, "{path}");
            next = part.lines.end;
        }
        assert_eq!(next, sheet.lines.len(), "{path}");
    }
}

#[test]
fn a_page_has_the_lines_that_were_asked_for_however_long_the_file_is() {
    let long: String = (1..=20_000).map(|i| format!("line {i}\n")).collect();
    let w = World::with(&[("long.txt", &long), ("wide.txt", &"é".repeat(100_000))]);
    let all = sheet(&w, None, "long.txt");
    assert_eq!((all.first, all.lines.len(), all.count), (1, 3000, 20_000));
    let some = sheet(&w, None, "long.txt:15000-15010");
    assert_eq!(text(&some)[15_000 - some.first], "line 15000");
    assert!(some.first > 14_000 && w.project.place(&Visit { who: &Caller::default(), base: "", since: None }, "long.txt:20001").is_err());
    let wide = text(&sheet(&w, None, "wide.txt")).remove(0);
    assert!(wide.len() < 2010 && wide.ends_with('…'));
}

#[test]
fn whoever_takes_back_what_was_before_says_none_of_its_words_outside() {
    let w = world();
    let head = w.count("SELECT max(id) FROM changes");
    let mut ann = w.agent("ann");
    // The one with which it became public, that again, and one that everybody has read.
    for (id, why) in [(head - 1, "Back-hidden."), (head + 1, "Again-hidden."), (head, "They were right.")] {
        ann.ok("undo", json!({ "what": format!("C{id}"), "why": why }));
    }
    let [takes, brings, last] = [1, 2, 3].map(|n| format!("C{}", head + n));
    let outside = |what: &str| read(&w, Some(head - 1), what).unwrap();
    for what in ["", "src", "src/queue.rs", "src/queue.rs:next", "src/queue.rs:size", &takes, &brings, &last, &format!("C{head}..{last}"), &format!("{takes}/src/queue.rs")] {
        assert!(!outside(what).contains("hidden"), "{what}:\n{}", outside(what));
    }
    assert!(outside(&takes).contains(": Takes back an earlier change") && outside(&brings).contains(": Brings back an earlier change"));
    assert!(outside(&last).contains(&format!("Takes back C{head}: Sizes are right")) && outside(&last).contains("They were right."));
    for since in [None, Some(0)] {
        assert!(read(&w, since, &brings).unwrap().contains(&format!("Brings back C{}: Early-hidden", head - 1)), "{since:?}");
    }
}

#[test]
fn a_page_that_begins_inside_of_a_comment_has_its_colour() {
    let w = World::with(&[("long.rs", &format!("/*\n{}*/\nfn end() {{}}\n", "so\n".repeat(15_000)))]);
    let some = sheet(&w, None, "long.rs:15000-");
    assert!(some.first > 10_000 && some.lines[0] == [(Some(knujia_code::Colour::Comment), "so".to_string())]);
    assert!(some.lines.last().unwrap().contains(&(Some(knujia_code::Colour::Name), "end".into())));
}

#[test]
fn a_folder_can_be_called_about() {
    let w = World::with(&[("README.md", "# All\n"), ("about/README.md", "# A part\n"), ("about/x.rs", "fn x() {}\n"), ("docs/idea.md", "# Idea\n")]);
    for (what, says) in [("about", "# All"), ("about/README.md", "# A part"), ("about/x.rs", "fn x()"), ("about/x.rs:1-1", "fn x()"), ("about/docs/idea.md", "# Idea")] {
        assert!(read(&w, None, what).unwrap().contains(says), "{what}");
    }
    let document = |path| w.project.document(path).unwrap().unwrap().text;
    assert_eq!([document(""), document("README.md"), document("docs/idea.md")], ["# All\n", "# A part\n", "# Idea\n"]);
}

#[test]
fn a_folder_reads_nothing_huge_to_say_what_is_in_it() {
    let w = World::with(&[("a/small.rs", "//! It is small.\n\nfn a() {}\n"), ("a/huge.rs", &format!("//! It is huge.\n\n{}", "// so\n".repeat(700_000)))]);
    let text = read(&w, None, "a/").unwrap();
    assert!(text.contains("small.rs: It is small") && text.contains("- huge.rs\n"), "{text}");
}

#[test]
fn an_address_can_be_anything() {
    let w = world();
    for what in ["/", "..", "../..", ":", "::", ":1", "src/queue.rs:", "src/queue.rs:0-0", "src/queue.rs:9999999999999999999999", "C99999999999999999999", "C1/", "C1/..", "@", "\0", "é:é", "src//queue.rs", &"a/".repeat(5000), &"é".repeat(9000)] {
        for since in [None, Some(0), Some(2), Some(99)] {
            let visit = Visit { who: &Caller::default(), base: "/p/test", since: since.map(ChangeId) };
            for e in [w.project.text(&visit, what).err(), w.project.place(&visit, what).err()].into_iter().flatten() {
                assert_eq!(e.status, 404, "{what:.40}: {}", e.message);
            }
        }
    }
}
