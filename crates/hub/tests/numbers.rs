//! How long a hook takes in the hub: 200 agents at work in a project with 100,000 files.
//!
//! cargo test --release -p knujia-hub --test numbers -- --ignored --nocapture

use knujia_core::commands::Call;
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::wire::{Blobs, Desk, Read};
use knujia_core::Hash;
use knujia_hub::{Caller, Hub, Project};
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
    let agent = |name: String, i: usize| Agent { who: Caller { name, model: "m".into(), session: format!("s{i}"), person: false }, tree: *EMPTY_TREE, workspace: None, stamp: i as u64 + 1 };
    let mut first = agent("first".into(), 900);
    let all: Vec<(String, String)> = (0..FILES).map(|i| (path(i), text(i, "", "let _ = 1;"))).collect();
    let land = json!({ "summary": "All", "why": "-" });
    println!("{FILES} files landed in {:.1} s", first.call(&project, "land", land.clone(), &all, vec![]).1.all.as_secs_f64());

    let mut agents: Vec<Agent> = (0..AGENTS).map(|i| agent(format!("agent-{i}"), i)).collect();
    // One gets all files into an empty directory. The others have them from an earlier piece of work.
    agents.iter_mut().skip(1).for_each(|a| a.tree = first.tree);
    let mut times = vec![];
    for (i, a) in agents.iter_mut().enumerate() {
        times.push(a.call(&project, "start", json!({ "title": format!("Work {i}") }), &[], vec![]).1);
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
    show("before an edit", agents.iter_mut().enumerate().map(|(i, a)| a.call(&project, "keep", json!({ "moment": "before", "about": format!("{}:38-39", path(50_000 + i / 5)) }), &[], vec![]).1).collect());
    show("after a read", agents.iter_mut().enumerate().map(|(i, a)| a.call(&project, "keep", after(), &[], reads(30_000 + i, 1)).1).collect());
    show("after anything else", (0..5).flat_map(|_| agents.iter_mut().map(|a| a.call(&project, "keep", after(), &[], vec![]).1).collect::<Vec<_>>()).collect());

    let mut landing = vec![];
    let (mut hooks, mut heard) = (vec![], 0);
    for n in 0..10 {
        first.call(&project, "start", json!({ "title": format!("Landing {n}") }), &[], vec![]);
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
