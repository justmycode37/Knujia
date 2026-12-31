//! Honest end-to-end speed benchmark for Knujia on a 100,000-file, 100,000-change,
//! 10,000-task, 200-agent project, measured as whole processes from exec to exit.

use knujia_client::Person;
use knujia_core::commands::Call;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::time::now;
use knujia_core::wire::{Blobs, Desk, Read};
use knujia_core::{Hash, Result};
use knujia_hub::project::NewChange;
use knujia_hub::rows::ChangeKind;
use knujia_hub::{Hub, Newcomer};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FILES: usize = 100_000;
const CHANGES: usize = 100_000;
const TASKS: usize = 10_000;
const AGENTS: usize = 200;
const PORT: u16 = 17429;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = "all".to_string();
    let mut dir = PathBuf::from("/private/tmp/neon-fast");
    let mut bin = PathBuf::from("target/release/knujia");
    let mut runs: usize = 200;
    let mut only: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "setup" | "run" | "all" | "git" | "profile" => mode = args[i].clone(),
            "--dir" => { i += 1; dir = PathBuf::from(&args[i]); }
            "--bin" => { i += 1; bin = PathBuf::from(&args[i]); }
            "--runs" => { i += 1; runs = args[i].parse().expect("runs"); }
            "--only" => { i += 1; only = Some(args[i].clone()); }
            other => panic!("unknown arg: {other}"),
        }
        i += 1;
    }
    let bin = bin.canonicalize().unwrap_or(bin);

    if matches!(mode.as_str(), "setup" | "all") && !dir.join("ready").exists() {
        setup(&dir, &bin).expect("setup failed");
    }
    if mode == "profile" {
        run_profile(&dir, &bin, runs.min(100)).expect("profile failed");
        return;
    }
    if matches!(mode.as_str(), "run" | "all") {
        run_bench(&dir, &bin, runs, only.as_deref()).expect("bench failed");
    }
    if matches!(mode.as_str(), "git" | "all") && only.is_none() {
        run_git_bench(&dir, runs.min(50)).expect("git bench failed");
    }
}

fn file_path(i: usize) -> String {
    format!("src/p{:02}/a{:02}/f{:06}.rs", i % 40, (i / 40) % 25, i)
}

fn file_text(i: usize, rev: usize) -> String {
    let caller = if i % 50 == 0 && i >= 200 {
        format!("    let _ = take_{}(x);\n", i % 200)
    } else {
        String::new()
    };
    format!(
        "// rev {rev}\npub fn work_{i}(x: usize) -> usize {{\n    x.wrapping_add({i})\n}}\n\npub fn take_{i}(x: usize) -> usize {{\n{caller}    work_{i}(x) + 1\n}}\n"
    )
}

fn setup(dir: &Path, bin: &Path) -> Result<()> {
    let t0 = Instant::now();
    let home = dir.join("home");
    let project_dir = dir.join("project");
    let empty_home = dir.join("empty_home");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&project_dir)?;
    fs::create_dir_all(&empty_home)?;

    eprintln!("[setup] Opening/creating hub and project 'big' in {} ...", home.display());
    let hub = Hub::open(&home)?;
    let project = if hub.projects()?.iter().any(|p| p == "big") {
        hub.project("big")?
    } else {
        hub.create("big")?
    };

    let existing_changes: i64 = project.read(|view| Ok(view.value("SELECT count(*) FROM changes", ())?.unwrap_or(0)))?;
    let mut cur_tree = project.read(|view| Ok(view.head()?.tree))?;
    let mut initial_hashes = Vec::with_capacity(FILES);
    for i in 0..FILES {
        let text = file_text(i, 0);
        initial_hashes.push(Hash::of(text.as_bytes()));
    }

    if existing_changes < 2 {
        // 1. Seed 100,000 files in one initial change.
        let t = Instant::now();
        let mut edits = Edits::new();
        let mut new_blobs = HashMap::with_capacity(FILES);
        for i in 0..FILES {
            let text = file_text(i, 0);
            let bytes: std::sync::Arc<[u8]> = text.into_bytes().into();
            let hash = initial_hashes[i];
            edits.insert(file_path(i), Some(FileRef { kind: Kind::File, hash }));
            new_blobs.insert(hash, bytes);
        }
        let (tree0, packed0) = project.read(|view| {
            let mut draft = Draft::new(view);
            draft.new.blobs = new_blobs;
            let applied = draft.apply(*EMPTY_TREE, &edits)?;
            assert!(applied.collisions.is_empty());
            let packed = view.pack(draft.new)?;
            Ok((applied.tree, packed))
        })?;
        project.write(|tx| {
            assert!(tx.put(&packed0)?);
            tx.add_change(NewChange {
                kind: ChangeKind::Land,
                tree: tree0,
                agent: "seed".into(),
                model: "m".into(),
                summary: "Seed 100,000 files".into(),
                why: "Initial benchmark tree".into(),
                ..NewChange::default()
            })?;
            Ok(())
        })?;
        cur_tree = tree0;
        eprintln!("[setup] 100,000 files seeded in {:.1}s", t.elapsed().as_secs_f64());
    }

    // 2. Seed 100,000 changes in batches of 1,000 (each touches 1 real file).
    let done_changes = (existing_changes as usize).saturating_sub(2);
    if done_changes < CHANGES {
        let t = Instant::now();
        let batch_size = 1_000;
        let mut rev = done_changes + 1;
        while rev <= CHANGES {
            let end = (rev + batch_size - 1).min(CHANGES);
            let (batch_changes, packed) = project.read(|view| {
                let mut draft = Draft::new(view);
                let mut changes = Vec::with_capacity(end - rev + 1);
                let mut tree = cur_tree;
                for c in rev..=end {
                    let fi = (c * 131) % 5_000;
                    let text = file_text(fi, c);
                    let hash = draft.put_blob(text.into_bytes());
                    let mut e = Edits::new();
                    e.insert(file_path(fi), Some(FileRef { kind: Kind::File, hash }));
                    let applied = draft.apply(tree, &e)?;
                    tree = applied.tree;
                    changes.push((c, tree, fi));
                }
                let packed = view.pack(draft.new)?;
                Ok((changes, packed))
            })?;
            let base_time = now() - ((CHANGES - rev) as i64) * 1000;
            project.write(|tx| {
                assert!(tx.put(&packed)?);
                for (idx, (c, tree, fi)) in batch_changes.iter().enumerate() {
                    tx.add_change(NewChange {
                        kind: ChangeKind::Land,
                        tree: *tree,
                        agent: format!("agent-{}", c % AGENTS),
                        model: "gemini-4-neon".into(),
                        summary: format!("Update module {fi} rev {c}"),
                        why: format!("Benchmark history entry {c} for take_{fi}"),
                        at: Some(base_time + idx as i64 * 1000),
                        ..NewChange::default()
                    })?;
                }
                Ok(())
            })?;
            cur_tree = batch_changes.last().unwrap().1;
            if rev % 20_000 == 1 {
                eprintln!("[setup] changes: {end}/{CHANGES} ({:.1}s)", t.elapsed().as_secs_f64());
            }
            rev = end + 1;
        }
        eprintln!("[setup] {CHANGES} changes added in {:.1}s", t.elapsed().as_secs_f64());
    } else {
        eprintln!("[setup] reusing existing {existing_changes} changes");
    }

    // 3. Seed 10,000 tasks (goals first so foreign keys hold).
    let existing_tasks: i64 = project.read(|view| Ok(view.value("SELECT count(*) FROM tasks", ())?.unwrap_or(0)))?;
    if existing_tasks < TASKS as i64 {
        let t = Instant::now();
        project.write(|tx| {
            let ts = now();
            for i in 1..=TASKS {
                let state = if i <= 20 || i > 7_500 { "open" } else { "done" };
                let priority = (i % 10) as i64 + 1;
                let wish = if i <= 20 { format!("Goal {i}: keep Knujia fast") } else { String::new() };
                let goal: Option<i64> = if i > 9_900 { Some(1 + (i as i64 % 20)) } else { None };
                tx.run(
                    "INSERT INTO tasks (title, spec, priority, state, agent, made_by, wish, goal, people, result, at, updated)
                     VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, '', '', ?8, ?8)",
                    (
                        format!("Task {i}: work on src/p{:02}/a{:02}/f{:06}.rs", i % 40, (i / 40) % 25, i),
                        format!("Details for task {i} touching take_{i}"),
                        priority,
                        state,
                        format!("agent-{}", i % AGENTS),
                        wish,
                        goal,
                        ts - ((TASKS - i) as i64 * 100),
                    ),
                )?;
            }
            for i in 9_500..9_600 {
                tx.run("INSERT OR IGNORE INTO task_needs (task, needs) VALUES (?1, ?2)", (i as i64, (i - 100) as i64))?;
            }
            Ok(())
        })?;
        eprintln!("[setup] {TASKS} tasks added in {:.1}s", t.elapsed().as_secs_f64());
    }

    // 4. Join 200 agents, give them active workspaces, edits, and seen reads.
    let t = Instant::now();
    let mut callers = Vec::with_capacity(AGENTS);
    for i in 0..AGENTS {
        let who = project.join(&Newcomer {
            name: Some(format!("agent-{i}")),
            model: "gemini-4-neon".into(),
            program: "claude".into(),
            session: format!("sess-{i}"),
            person: false,
        })?;
        callers.push(who);
    }
    for (i, who) in callers.iter().enumerate() {
        let mut edits = Edits::new();
        let mut blobs = Blobs::new();
        let fi = 50_000 + i * 2;
        let text = format!("{}// edited by agent-{i}\n", file_text(fi, 999_999));
        let bytes: std::sync::Arc<[u8]> = text.into_bytes().into();
        let hash = Hash::of(&bytes);
        edits.insert(file_path(fi), Some(FileRef { kind: Kind::File, hash }));
        blobs.insert(hash, bytes);
        let reads: Vec<Read> = (0..10)
            .map(|r| {
                let ri = (i * 10 + r) % 2000;
                Read { path: file_path(ri), hash: initial_hashes[ri], lines: Some((1, 10)) }
            })
            .collect();
        let start_call = Call::read("start", json!({ "take": format!("T{}", 7_501 + i) }))?;
        let desk = Desk { workspace: None, tree: cur_tree, stamp: i as u64 + 1, turn: 1, edits, read: reads, stays: false };
        project.call(who, "", &start_call, Some(&desk), &blobs)?;
    }
    eprintln!("[setup] {AGENTS} agents active in {:.1}s", t.elapsed().as_secs_f64());

    // 5. Catch up FTS index completely.
    let t = Instant::now();
    for step in 0..120 {
        project.tick()?;
        let ans = project.call(&callers[0], "", &Call::read("show", json!({ "what": "take_42" }))?, None, &Blobs::new())?;
        if ans.reply.get("incomplete").is_none() && ans.reply.get("at").is_some() {
            break;
        }
        if step % 5 == 0 {
            eprintln!("[setup] indexing in progress (step {step}, {:.1}s)...", t.elapsed().as_secs_f64());
        }
    }
    // Drain any remaining texts/files in index by calling tick a couple times.
    project.tick()?;
    eprintln!("[setup] FTS index caught up in {:.1}s", t.elapsed().as_secs_f64());

    drop(project);
    drop(hub);

    // 6. Start the real hub briefly to initialize credentials, project config, and agent-0's 100k directory.
    let (mut hub_proc, addr) = spawn_hub(bin, &home, &empty_home, PORT);
    // Point KNUJIA_HOME in this process to `home` for Person::at.
    unsafe { std::env::set_var("KNUJIA_HOME", &home); }
    let person = Person::at(&addr)?;
    person.settle_in("big", &project_dir)?;

    let t = Instant::now();
    let out = cmd(bin, &project_dir, &home, &empty_home)
        .args(["start", "--as", "agent-0", "--model", "gemini-4-neon"])
        .output()?;
    assert!(out.status.success(), "initial agent-0 start failed: {}", String::from_utf8_lossy(&out.stderr));
    eprintln!("[setup] agent-0 100,000-file directory populated in {:.1}s", t.elapsed().as_secs_f64());

    stop_hub(&mut hub_proc);

    let db_mb = fs::metadata(home.join("hub/projects/big.db"))?.len() >> 20;
    let idx_mb = fs::metadata(home.join("hub/projects/big.index")).map(|m| m.len() >> 20).unwrap_or(0);
    eprintln!("[setup] DONE in {:.1}s (big.db: {db_mb} MB, big.index: {idx_mb} MB)", t0.elapsed().as_secs_f64());
    fs::write(dir.join("ready"), "ok\n")?;
    Ok(())
}

fn spawn_hub(bin: &Path, home: &Path, empty_home: &Path, port: u16) -> (Child, String) {
    let mut child = Command::new(bin)
        .env("KNUJIA_HOME", home)
        .env("HOME", empty_home)
        .env("PATH", "/usr/bin:/bin")
        .env("USER", "bench")
        .args(["serve", "--port", &port.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hub");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).expect("read hub stdout");
    let addr = line.trim().strip_prefix("The hub is at ").unwrap_or_else(|| panic!("bad hub line: {line}")).to_string();
    (child, addr)
}

fn stop_hub(child: &mut Child) {
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM); }
    let _ = child.wait();
}

fn cmd(bin: &Path, cwd: &Path, home: &Path, empty_home: &Path) -> Command {
    let mut c = Command::new(bin);
    c.current_dir(cwd)
        .env("KNUJIA_HOME", home)
        .env("HOME", empty_home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CODEX_SESSION_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .env_remove("GEMINI_SESSION_ID");
    c
}

fn rss_mb(pid: u32) -> f64 {
    let out = Command::new("/bin/ps").args(["-o", "rss=", "-p", &pid.to_string()]).output().ok();
    let kb: f64 = out.and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
    kb / 1024.0
}

fn load_avg() -> [f64; 3] {
    let mut avg = [0.0f64; 3];
    unsafe { libc::getloadavg(avg.as_mut_ptr(), 3); }
    avg
}

fn children_cpu_ms() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage); }
    let user = usage.ru_utime.tv_sec as f64 * 1000.0 + usage.ru_utime.tv_usec as f64 / 1000.0;
    let sys = usage.ru_stime.tv_sec as f64 * 1000.0 + usage.ru_stime.tv_usec as f64 / 1000.0;
    user + sys
}

struct Stats {
    min: f64,
    p50: f64,
    p95: f64,
    cpu_avg: f64,
    n: usize,
}

fn measure(label: &str, n: usize, mut f: impl FnMut(usize)) -> Stats {
    // 3 warmup runs so keeper watch & caches are warm.
    for w in 0..3.min(n) {
        f(w);
    }
    let cpu_before = children_cpu_ms();
    let mut times = Vec::with_capacity(n);
    for i in 0..n {
        let t = Instant::now();
        f(i + 1000);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let cpu_after = children_cpu_ms();
    times.sort_by(f64::total_cmp);
    let at = |p: usize| times[(times.len() - 1) * p / 100];
    let stats = Stats { min: times[0], p50: at(50), p95: at(95), cpu_avg: (cpu_after - cpu_before) / n as f64, n };
    println!("{:<38} min {:>7.2} ms | p50 {:>7.2} ms | p95 {:>7.2} ms | cpu {:>6.2} ms  (n={})", label, stats.min, stats.p50, stats.p95, stats.cpu_avg, stats.n);
    stats
}

fn run_cmd(bin: &Path, cwd: &Path, home: &Path, empty_home: &Path, args: &[&str], stdin_data: Option<&str>, session: Option<&str>) -> String {
    let mut c = cmd(bin, cwd, home, empty_home);
    if let Some(s) = session {
        c.env("CLAUDECODE", "1").env("CLAUDE_CODE_SESSION_ID", s);
    }
    c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        c.stdin(Stdio::piped());
    } else {
        c.stdin(Stdio::null());
    }
    let mut child = c.spawn().expect("spawn");
    if let Some(data) = stdin_data {
        child.stdin.take().unwrap().write_all(data.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().expect("wait");
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let so = String::from_utf8_lossy(&out.stdout);
        panic!("cmd {args:?} failed: {so}{err}");
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn run_bench(dir: &Path, bin: &Path, runs: usize, only: Option<&str>) -> Result<()> {
    let home = dir.join("home");
    let project_dir = dir.join("project");
    let empty_home = dir.join("empty_home");
    let agent_dir = project_dir.join(".knujia/agents/agent-0");

    let bin_mb = fs::metadata(bin)?.len() as f64 / (1024.0 * 1024.0);
    let load = load_avg();
    println!("=== Knujia Speed Benchmark (100k files, 100k changes, 10k tasks, 200 agents) ===");
    println!("binary: {:.2} MB ({}) | load avg: {:.2} {:.2} {:.2}", bin_mb, bin.display(), load[0], load[1], load[2]);

    let (mut hub_proc, _addr) = spawn_hub(bin, &home, &empty_home, PORT);
    let hub_pid = hub_proc.id();
    // Wait briefly for keeper to open & watch agent-0's directory.
    std::thread::sleep(Duration::from_millis(800));
    let rss_start = rss_mb(hub_pid);
    println!("hub pid: {hub_pid} | initial RSS: {rss_start:.1} MB\n");

    // Ensure session mapping for sess-0 -> agent-0 exists for hooks.
    let sessions_file = project_dir.join(".knujia/sessions.json");
    if !sessions_file.exists() {
        fs::write(&sessions_file, r#"{"sess-0":"agent-0"}"#)?;
    }

    let want = |name: &str| only.is_none_or(|f| name.contains(f));

    let sample_file = agent_dir.join(file_path(42));
    let sample_file_str = sample_file.to_string_lossy().to_string();
    let agent_dir_str = agent_dir.to_string_lossy().to_string();

    // 1. Hooks (every kind)
    let hook_pre_edit = json!({
        "hook_event_name": "PreToolUse", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "tool_name": "Edit",
        "tool_input": { "file_path": sample_file_str, "old_string": "pub fn take_42", "new_string": "pub fn take_42" }
    }).to_string();
    let hook_post_read = json!({
        "hook_event_name": "PostToolUse", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "tool_name": "Read",
        "tool_input": { "file_path": sample_file_str },
        "tool_response": { "type": "text", "file": { "startLine": 1, "numLines": 10, "totalLines": 10 } }
    }).to_string();
    let hook_post_other = json!({
        "hook_event_name": "PostToolUse", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "tool_name": "Bash",
        "tool_input": { "command": "echo hi" }
    }).to_string();
    let hook_pre_shell = json!({
        "hook_event_name": "PreToolUse", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "tool_name": "Bash",
        "tool_input": { "command": "cargo test -p knujia-core" }
    }).to_string();
    let hook_stop = json!({
        "hook_event_name": "Stop", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "stop_hook_active": false
    }).to_string();
    let hook_begin = json!({
        "hook_event_name": "SessionStart", "session_id": "sess-0", "cwd": agent_dir_str,
        "model": "gemini-4-neon", "source": "resume"
    }).to_string();

    for (name, payload) in [
        ("hook PreToolUse (Edit)", &hook_pre_edit),
        ("hook PreToolUse (Bash safe)", &hook_pre_shell),
        ("hook PostToolUse (Read)", &hook_post_read),
        ("hook PostToolUse (Other)", &hook_post_other),
        ("hook Stop (End)", &hook_stop),
        ("hook SessionStart (Begin)", &hook_begin),
    ] {
        if want(name) {
            measure(name, runs, |_| {
                run_cmd(bin, &agent_dir, &home, &empty_home, &["hook"], Some(payload), Some("sess-0"));
            });
        }
    }

    // 2. save (clean + 1 file edited)
    if want("save (clean)") {
        measure("save (clean)", runs, |_| {
            run_cmd(bin, &agent_dir, &home, &empty_home, &["save"], None, None);
        });
    }
    if want("save (1 file edited)") {
        let edit_target = agent_dir.join(file_path(50_000));
        measure("save (1 file edited)", runs, |i| {
            fs::write(&edit_target, file_text(50_000, 1_000_000 + i)).unwrap();
            run_cmd(bin, &agent_dir, &home, &empty_home, &["save"], None, None);
        });
    }

    // 3. show <function> & show (glance)
    if want("show <function>") {
        measure("show <function>", runs, |_| {
            run_cmd(bin, &agent_dir, &home, &empty_home, &["show", "take_42"], None, None);
        });
    }
    if want("show (glance)") {
        measure("show (glance)", runs, |_| {
            run_cmd(bin, &agent_dir, &home, &empty_home, &["show"], None, None);
        });
    }

    // 4. say (check if implemented yet)
    if want("say") {
        let test_say = cmd(bin, &agent_dir, &home, &empty_home).args(["say", "agent-1", "ping"]).output()?;
        if test_say.status.success() {
            measure("say", runs, |i| {
                let msg = format!("ping {i}");
                run_cmd(bin, &agent_dir, &home, &empty_home, &["say", "agent-1", &msg], None, None);
            });
        } else {
            println!("{:<38} SKIPPED ({})", "say", String::from_utf8_lossy(&test_say.stderr).trim());
        }
    }

    // 5. task
    if want("task") {
        measure("task", runs, |i| {
            let title = format!("Speed bench task {i} {}", now());
            run_cmd(bin, &agent_dir, &home, &empty_home, &["task", &title], None, None);
        });
    }

    // 6. start (with work under way)
    if want("start (work under way)") {
        measure("start (work under way)", runs, |_| {
            run_cmd(bin, &agent_dir, &home, &empty_home, &["start"], None, None);
        });
    }

    // 7. land without checks, 10 files edited
    if want("land (10 files, no checks)") {
        let land_runs = runs.min(50);
        let base_files: Vec<PathBuf> = (0..10).map(|k| agent_dir.join(file_path(80_000 + k))).collect();
        // Prime one edit + land, then measure!
        let mut times = Vec::with_capacity(land_runs);
        let cpu_before = children_cpu_ms();
        for i in 0..land_runs {
            for (k, p) in base_files.iter().enumerate() {
                fs::write(p, file_text(80_000 + k, 2_000_000 + i)).unwrap();
            }
            let summary = format!("Bench land {i}");
            let t = Instant::now();
            run_cmd(bin, &agent_dir, &home, &empty_home, &["land", &summary, "--why", "bench", "--more"], None, None);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let cpu_after = children_cpu_ms();
        times.sort_by(f64::total_cmp);
        let at = |p: usize| times[(times.len() - 1) * p / 100];
        println!(
            "{:<38} min {:>7.2} ms | p50 {:>7.2} ms | p95 {:>7.2} ms | cpu {:>6.2} ms  (n={})",
            "land (10 files, no checks)",
            times[0],
            at(50),
            at(95),
            (cpu_after - cpu_before) / land_runs as f64,
            land_runs
        );
    }

    // 8. start that makes a new directory with all 100,000 files
    if want("start (new 100k dir)") {
        let fresh_name = format!("fresh-{}", now() % 1_000_000);
        let fresh_dir = project_dir.join(".knujia/agents").join(&fresh_name);
        let _ = fs::remove_dir_all(&fresh_dir);
        let cpu_before = children_cpu_ms();
        let t = Instant::now();
        let fresh_title = format!("Fresh 100k checkout {fresh_name}");
        run_cmd(bin, &project_dir, &home, &empty_home, &["start", "--as", &fresh_name, "--model", "gemini-4-neon", "--title", &fresh_title], None, None);
        let elapsed = t.elapsed().as_secs_f64() * 1000.0;
        let cpu = children_cpu_ms() - cpu_before;
        println!("{:<38} {:>11.2} ms | cpu {:>6.2} ms  (n=1)", "start (new 100k dir)", elapsed, cpu);
        let _ = fs::remove_dir_all(&fresh_dir);
    }

    let rss_end = rss_mb(hub_pid);
    let load_end = load_avg();
    println!("\nhub RSS: start {rss_start:.1} MB -> end {rss_end:.1} MB | load avg end: {:.2} {:.2} {:.2}", load_end[0], load_end[1], load_end[2]);

    stop_hub(&mut hub_proc);
    Ok(())
}

fn run_git_bench(dir: &Path, runs: usize) -> Result<()> {
    let git_dir = dir.join("git-repo");
    let agent_src = dir.join("project/.knujia/agents/agent-0/src");
    if !git_dir.join(".git").exists() {
        eprintln!("\n[git] Preparing 100,000-file git repo (APFS clone)...");
        fs::create_dir_all(&git_dir)?;
        let st = Command::new("/bin/cp").args(["-cR"]).arg(&agent_src).arg(git_dir.join("src")).status()?;
        assert!(st.success(), "cp -cR failed");
        let g = |args: &[&str]| {
            let st = Command::new("git").current_dir(&git_dir).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        g(&["init", "-b", "main"]);
        g(&["config", "user.email", "bench@local"]);
        g(&["config", "user.name", "bench"]);
        g(&["add", "-A"]);
        g(&["commit", "-m", "init 100k"]);
    }
    println!("\n=== Git Comparison (same 100,000-file tree) ===");
    let git_run = |args: &[&str]| {
        let out = Command::new("git").current_dir(&git_dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };

    measure("git status (clean)", runs, |_| {
        git_run(&["status", "--porcelain"]);
    });

    let target = git_dir.join(file_path(50_000));
    measure("git commit (1 file)", runs.min(30), |i| {
        fs::write(&target, file_text(50_000, 3_000_000 + i)).unwrap();
        git_run(&["add", &file_path(50_000)]);
        git_run(&["commit", "-m", &format!("c{i}")]);
    });

    // git merge: 10 files edited on side branch vs 1 file edited on main
    let merge_runs = runs.min(20);
    let mut times = Vec::with_capacity(merge_runs);
    let cpu_before = children_cpu_ms();
    for i in 0..merge_runs {
        let br = format!("side-{i}");
        git_run(&["checkout", "-q", "-b", &br]);
        for k in 0..10 {
            let p = file_path(80_000 + k);
            fs::write(git_dir.join(&p), file_text(80_000 + k, 4_000_000 + i)).unwrap();
            git_run(&["add", &p]);
        }
        git_run(&["commit", "-q", "-m", &format!("side {i}")]);
        git_run(&["checkout", "-q", "main"]);
        let mp = file_path(80_100);
        fs::write(git_dir.join(&mp), file_text(80_100, 5_000_000 + i)).unwrap();
        git_run(&["add", &mp]);
        git_run(&["commit", "-q", "-m", &format!("main {i}")]);

        let t = Instant::now();
        git_run(&["merge", "-q", "--no-edit", &br]);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        git_run(&["branch", "-D", &br]);
    }
    let cpu_after = children_cpu_ms();
    times.sort_by(f64::total_cmp);
    let at = |p: usize| times[(times.len() - 1) * p / 100];
    println!(
        "{:<38} min {:>7.2} ms | p50 {:>7.2} ms | p95 {:>7.2} ms | cpu {:>6.2} ms  (n={})",
        "git merge (10 files)",
        times[0],
        at(50),
        at(95),
        (cpu_after - cpu_before) / merge_runs as f64,
        merge_runs
    );
    Ok(())
}

fn run_profile(dir: &Path, bin: &Path, runs: usize) -> Result<()> {
    let home = dir.join("home");
    let project_dir = dir.join("project");
    let empty_home = dir.join("empty_home");
    let agent_dir = project_dir.join(".knujia/agents/agent-0");
    let load = load_avg();
    println!("=== Layer-by-Layer Micro-Profile (load avg: {:.2} {:.2} {:.2}) ===\n", load[0], load[1], load[2]);

    // 1. Raw exec overhead
    measure("exec /usr/bin/true", runs, |_| {
        let st = Command::new("/usr/bin/true").stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert!(st.success());
    });
    measure("exec knujia --version", runs, |_| {
        let st = cmd(bin, &agent_dir, &home, &empty_home).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert!(st.success());
    });

    // 2. Folder scan with FSEvents Watch::take()
    let folder = knujia_folder::Folder::open(&agent_dir, agent_dir.join(".knujia/desk"))?;
    folder.watch();
    {
        let mut locked = folder.lock(Duration::from_secs(5))?;
        let _ = locked.scan()?;
    }
    measure("folder.scan() [warm FSEvents]", runs, |_| {
        let mut locked = folder.lock(Duration::from_secs(5)).unwrap();
        let _ = locked.scan().unwrap();
    });

    // 3. Direct in-process Hub calls (no exec, no HTTP, no FSEvents!)
    let hub = Hub::open(&home)?;
    let project = hub.project("big")?;
    let who = knujia_hub::Caller { name: "agent-0".into(), model: "gemini-4-neon".into(), session: "sess-0".into(), person: false };
    let (mut tree, mut ws, mut stamp) = {
        let locked = folder.lock(Duration::from_secs(5))?;
        (locked.tree(), locked.workspace(), 900_000u64)
    };
    let make_desk = |ws: Option<knujia_core::ids::WorkspaceId>, tree: Hash, stamp: u64, edits: Edits| Desk {
        workspace: ws, tree, stamp, turn: 1, edits, read: vec![], stays: false,
    };

    for (label, name, args) in [
        ("hub: keep (after)", "keep", json!({ "moment": "after" })),
        ("hub: keep (before Edit)", "keep", json!({ "moment": "before", "about": format!("{}:5-7", file_path(42)) })),
        ("hub: keep (end)", "keep", json!({ "moment": "end" })),
        ("hub: save (clean)", "save", json!({})),
        ("hub: show <function>", "show", json!({ "what": "take_42" })),
        ("hub: show (glance)", "show", json!({})),
        ("hub: say", "say", json!({ "to": "agent-1", "text": "ping" })),
        ("hub: start (work under way)", "start", json!({})),
    ] {
        let call = Call::read(name, args)?;
        measure(label, runs, |i| {
            let desk = make_desk(ws, tree, stamp + i as u64, Edits::new());
            let ans = project.call(&who, &format!("p-{label}-{i}"), &call, Some(&desk), &Blobs::new()).unwrap();
            if let Some(d) = ans.desk { (tree, ws) = (d.tree, d.workspace); }
        });
        stamp += 10_000;
    }

    measure("hub: task", runs, |i| {
        let call = Call::read("task", json!({ "title": format!("Prof task {i} {}", now()) })).unwrap();
        let desk = make_desk(ws, tree, stamp + i as u64, Edits::new());
        let _ = project.call(&who, &format!("p-task-{i}"), &call, Some(&desk), &Blobs::new()).unwrap();
    });
    stamp += 10_000;

    measure("hub: land (10 files, no checks)", runs.min(30), |i| {
        let mut edits = Edits::new();
        let mut blobs = Blobs::new();
        for k in 0..10 {
            let bytes: std::sync::Arc<[u8]> = file_text(80_000 + k, 8_000_000 + i).into_bytes().into();
            let hash = Hash::of(&bytes);
            edits.insert(file_path(80_000 + k), Some(FileRef { kind: Kind::File, hash }));
            blobs.insert(hash, bytes);
        }
        let desk = make_desk(ws, tree, stamp + i as u64, edits);
        let call = Call::read("land", json!({ "summary": format!("Prof land {i}"), "why": "profile", "more": true })).unwrap();
        let ans = project.call(&who, &format!("p-land-{i}"), &call, Some(&desk), &blobs).unwrap();
        if let Some(d) = ans.desk { (tree, ws) = (d.tree, d.workspace); }
    });
    Ok(())
}
