//! How long things take in a project with 100,000 files: a hook with 200 agents at work, and `show`.
//!
//! cargo test --release -p knujia-hub --test numbers -- --ignored --nocapture

use knujia_core::commands::Call;
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::wire::{Blobs, Desk, Read};
use knujia_core::Hash;
use knujia_hub::{Caller, Hub, Project};
use knujia_hub::rows::{Change, ChangeKind};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const FILES: usize = 100_000;
const AGENTS: usize = 200;

struct Agent {
    who: Caller,
    tree: Hash,
    workspace: Option<WorkspaceId>,
    stamp: u64,
}

fn path(i: usize) -> String {
    format!("src/part{}/area{}/file{i}.rs", i % 40, i % 1000 / 40)
}

/// Forty lines, five functions.
fn text(i: usize, wait: &str, body: &str) -> String {
    let more: String = (0..4).map(|f| format!("/// Does {f}.\npub fn work_{i}_{f}(count: usize) -> usize {{\n    let next = count + {f};\n    if next > 10 {{\n        return next;\n    }}\n    next * 2\n}}\n\n")).collect();
    format!("{more}pub fn take_{i}(count: usize{wait}) -> usize {{\n    {body}\n    count\n}}\n")
}

impl Agent {
    fn call(&mut self, project: &Project, command: &str, args: Value, files: &[(String, String)], read: Vec<Read>) -> (Value, Took) {
        let (mut edits, mut blobs) = (Edits::new(), Blobs::new());
        for (path, text) in files {
            let hash = Hash::of(text.as_bytes());
            edits.insert(path.clone(), Some(FileRef { kind: Kind::File, hash }));
            blobs.insert(hash, text.as_bytes().into());
        }
        self.stamp += 1000;
        let desk = Desk { workspace: self.workspace, tree: self.tree, stamp: self.stamp, turn: 1, edits, read, stays: false };
        let call = Call::read(command, args).unwrap();
        let (started, worked) = (Instant::now(), cpu());
        let answer = project.call(&self.who, "", &call, Some(&desk), &blobs).unwrap();
        let took = Took { all: started.elapsed(), cpu: cpu() - worked };
        let to = answer.desk.unwrap();
        (self.tree, self.workspace) = (to.tree, to.workspace);
        (answer.reply.into(), took)
    }
}

/// Everybody who has a laptop full of agents knows why the time a call takes says little about it.
struct Took {
    all: Duration,
    cpu: Duration,
}

/// What this thread has computed so far.
fn cpu() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: it writes only to `time`.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

fn show(what: &str, times: Vec<Took>) {
    let of = |time: fn(&Took) -> Duration| {
        let mut times: Vec<f64> = times.iter().map(|t| time(t).as_secs_f64() * 1000.0).collect();
        times.sort_by(f64::total_cmp);
        let at = |p: usize| times[(times.len() - 1) * p / 100];
        format!("{:>7.2} ms (95%: {:>6.2}, worst: {:>6.2})", at(50), at(95), at(100))
    };
    println!("{what:<56} {}   computing: {}", of(|t| t.all), of(|t| t.cpu));
}

#[test]
#[ignore = "takes half a minute, and only says something with --release"]
fn hooks() {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    let project = hub.create("large").unwrap();
    let agent = |name: String, i: usize| Agent { who: Caller { name, model: "m".into(), session: format!("s{i}"), person: false, ..Caller::default() }, tree: *EMPTY_TREE, workspace: None, stamp: i as u64 + 1 };
    let mut first = agent("first".into(), 900);
    let all: Vec<(String, String)> = (0..FILES).map(|i| (path(i), text(i, "", "let _ = 1;"))).collect();
    let land = json!({ "summary": "All", "why": "-" });
    println!("{FILES} files landed in {:.1} s", first.call(&project, "land", land.clone(), &all, vec![]).1.all.as_secs_f64());

    let mut agents: Vec<Agent> = (0..AGENTS).map(|i| agent(format!("agent-{i}"), i)).collect();
    // One gets all files into an empty directory. The others have them from an earlier piece of work.
    agents.iter_mut().skip(1).for_each(|a| a.tree = first.tree);
    let mut times = vec![];
    for (i, a) in agents.iter_mut().enumerate() {
        times.push(a.call(&project, "start", json!({ "what": format!("Work {i}") }), &[], vec![]).1);
    }
    show("start with a title", times);

    let after = || json!({ "moment": "after" });
    let reads = |from: usize, count: usize| (from..from + count).map(|i| Read { path: path(i), hash: Hash::of(all[i].1.as_bytes()), lines: (i % 2 == 0).then_some((1, 20)) }).collect::<Vec<_>>();
    // Everybody has read a hundred files, the first ten of them the same.
    for (i, a) in agents.iter_mut().enumerate() {
        a.call(&project, "keep", after(), &[], reads(0, 10));
        a.call(&project, "keep", after(), &[], reads(1000 + i * 90, 90));
    }
    // Everybody edits five files, one of them together with four others, and calls something from file 3.
    let mut times = vec![];
    for (i, a) in agents.iter_mut().enumerate() {
        for f in 0..5 {
            let at = if f == 0 { 50_000 + i / 5 } else { 60_000 + i * 5 + f };
            times.push(a.call(&project, "keep", after(), &[(path(at), text(at, "", &format!("let _ = file3::take_3({i});")))], vec![]).1);
        }
    }
    show("after an edit", times);
    let again = |(i, a): (usize, &mut Agent)| a.call(&project, "keep", after(), &[(path(50_000 + i / 5), text(50_000 + i / 5, "", "let _ = 2;"))], vec![]).1;
    show("after an edit, when everybody else has edits too", agents.iter_mut().enumerate().map(again).collect());
    let tasks: Vec<Value> = (0..60).map(|i| json!({ "title": format!("Better {}", path(50_000 + i)) })).collect();
    first.call(&project, "task", json!({ "tasks": tasks }), &[], vec![]);
    let newcomer = |i: usize| Agent { tree: first.tree, ..agent(format!("new-{i}"), 1000 + i) };
    show("start without words, when everybody else has edits", (0..20).map(|i| newcomer(i).call(&project, "start", json!({}), &[], vec![]).1).collect());
    let project = Hub::open(home.path()).unwrap().project("large").unwrap();
    show("the first one after the hub has begun again", vec![newcomer(20).call(&project, "start", json!({}), &[], vec![]).1]);
    show("after a read", agents.iter_mut().enumerate().map(|(i, a)| a.call(&project, "keep", after(), &[], reads(30_000 + i, 1)).1).collect());
    show("after anything else", (0..5).flat_map(|_| agents.iter_mut().map(|a| a.call(&project, "keep", after(), &[], vec![]).1).collect::<Vec<_>>()).collect());

    let mut landing = vec![];
    let (mut hooks, mut heard) = (vec![], 0);
    for n in 0..10 {
        first.call(&project, "start", json!({ "what": format!("Landing {n}") }), &[], vec![]);
        let edits: Vec<_> = [3, 5, 70_000 + n].iter().map(|i| (path(*i), text(*i, &format!(", wait{n}: u8"), "let _ = 1;"))).collect();
        landing.push(first.call(&project, "land", land.clone(), &edits, vec![]).1);
        for a in &mut agents {
            let (reply, took) = a.call(&project, "keep", after(), &[], vec![]);
            heard += usize::from(reply["news"].to_string().contains(&format!("wait{n}")));
            hooks.push(took);
        }
    }
    show("landing something that all of them have read", landing);
    show("the first hook after that, with what is no longer true", hooks);
    assert_eq!(heard, 10 * AGENTS);
    println!("{} MB on disk", std::fs::metadata(home.path().join("hub/projects/large.db")).unwrap().len() >> 20);
}

/// How long `show` takes with 100,000 files and as many changes, how big the index is, and how long
/// it takes to make it.
#[test]
#[ignore = "takes a minute or two, and only says something with --release"]
fn lookups() {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    let project = hub.create("big").unwrap();
    // Real projects have rare words and common ones.
    let word = |n: usize| { let n = n.wrapping_mul(2_654_435_761) % 1_000_003; format!("{}{}", ["ba", "ke", "li", "mo", "nu", "ra", "se", "ti"][n % 8], ["dor", "fin", "gal", "hem", "jup", "kos", "lam", "mir", "nox"][n / 8 % 9].to_string() + &(n % (1 + n % 3000)).to_string()) };
    let sentence = |n: usize| (0..12).map(|w| word(n * 12 + w)).collect::<Vec<_>>().join(" ");
    project
        .write(|tx| {
            let mut draft = Draft::new(&**tx);
            let edits: Edits = (0..FILES).map(|i| { let text = format!("//! {}\n\n{}", sentence(i), text(i, "", &format!("take_{}(count);", i / 2))); (path(i), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text.into_bytes()) })) }).collect();
            let tree = draft.apply(*EMPTY_TREE, &edits)?.tree;
            tx.put(&tx.pack(draft.new)?)?;
            let first = tx.add_change(Change { summary: "Everything".into(), ..Change::new(ChangeKind::Land, tree) })?;
            for i in 0..FILES {
                tx.run(
                    "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at) VALUES (?1, ?2, ?3, 'land', ?4, '', ?5, ?6, '', '', '{}', 0)",
                    (first.id.0 + 1 + i as i64, first.hash, tree, format!("agent-{}", i % 50), sentence(i + 7), sentence(i + 9)),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let started = Instant::now();
    // Each tick does a part, until there is nothing left to do.
    while { let tick = Instant::now(); project.tick().unwrap(); tick.elapsed() > Duration::from_millis(50) } {}
    let size = |name: &str| std::fs::metadata(home.path().join("hub/projects").join(name)).map_or(0, |file| file.len() >> 20);
    println!("the index: {:.0?}, {} MB, and the project {} MB", started.elapsed(), size("big.index"), size("big.db"));
    let who = Caller { name: "ann".into(), ..Caller::default() };
    let some = word(77);
    for what in ["", "take_500", "src/part3", "src/part0/area0/file0.rs", &some, &format!("how {} {} {}", word(1200), word(1201), word(1202)), "work count next", "\"take_77(count)\"", "nothing_like_it"] {
        let call = Call::read("show", json!({ "what": what })).unwrap();
        let mut times: Vec<Duration> = (0..21).map(|_| { let started = Instant::now(); _ = project.call(&who, "", &call, None, &Blobs::new()); started.elapsed() }).collect();
        times.sort();
        println!("show {what}: {:.1?}", times[10]);
    }
}

/// Two agents who rename something in all 100,000 files: what each of them hears of the other.
#[test]
#[ignore = "takes a minute, and only says something with --release"]
fn together() {
    let home = tempfile::tempdir().unwrap();
    let project = Hub::open(home.path()).unwrap().create("large").unwrap();
    let agent = |name: &str, i: u64| Agent { who: Caller { name: name.into(), model: "m".into(), session: name.into(), person: false, ..Caller::default() }, tree: *EMPTY_TREE, workspace: None, stamp: i };
    let all = |body: &str| (0..FILES).map(|i| (path(i), text(i, "", body))).collect::<Vec<_>>();
    let (mut ann, mut ben) = (agent("ann", 1), agent("ben", 2));
    ann.call(&project, "land", json!({ "summary": "All", "why": "-" }), &all("let _ = 1;"), vec![]);
    ben.tree = ann.tree;
    for a in [&mut ann, &mut ben] {
        a.call(&project, "start", json!({ "what": "Two everywhere" }), &[], vec![]);
        a.call(&project, "keep", json!({ "moment": "after" }), &all("let _ = 2;"), vec![]);
    }
    let again = |n| ben.call(&project, "keep", json!({ "moment": "after" }), &[(path(n), text(n, "", "let _ = 3;"))], vec![]).1;
    let times: Vec<Took> = (0..5).map(again).collect();
    // Ten times what it takes. Comparing each file with each took 45 seconds.
    assert!(times.iter().all(|t| t.cpu < Duration::from_millis(500)));
    show("after an edit, when both have changed every file", times);
}
