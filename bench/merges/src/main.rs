use knujia_code::Meaning;
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::merge::{FileMerge, Labels, Options, has_markers, merge_file, merge_text, merge_trees};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, Source};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Serialize, Deserialize, Clone)]
struct BlobSpan {
    offset: u64,
    len: u32,
}

#[derive(Serialize, Deserialize, Clone)]
struct Case {
    repo: String,
    commit: String,
    path: String,
    base: BlobSpan,
    p1: BlobSpan,
    p2: BlobSpan,
    human: BlobSpan,
    git_mf_conflict: bool,
    git_mf_exact: bool,
    git_mf_out: Option<BlobSpan>,
    git_mt_conflict: Option<bool>,
    git_mt_exact: Option<bool>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("extract") => {
            let repos = PathBuf::from(args.get(2).expect("usage: extract <repos_dir> <corpus_dir> [max_per_repo]"));
            let corpus = PathBuf::from(args.get(3).expect("usage: extract <repos_dir> <corpus_dir> [max_per_repo]"));
            let max_per_repo: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(2000);
            extract(&repos, &corpus, max_per_repo);
        }
        Some("eval") => {
            let corpus = PathBuf::from(args.get(2).expect("usage: eval <corpus_dir> [--no-syntax] [--dump-wrong N] [--dump-kind KIND] [--dump-order N]"));
            let use_syntax = !args.iter().any(|a| a == "--no-syntax");
            let conflicts_only = args.iter().any(|a| a == "--conflicts-only");
            let dump_wrong = arg_val(&args, "--dump-wrong").and_then(|s| s.parse().ok()).unwrap_or(0);
            let dump_order = arg_val(&args, "--dump-order").and_then(|s| s.parse().ok()).unwrap_or(0);
            let dump_kind = arg_val(&args, "--dump-kind").map(String::from);
            let dump_kind_n = arg_val(&args, "--dump-kind-n").and_then(|s| s.parse().ok()).unwrap_or(10);
            let dump_lang = arg_val(&args, "--dump-lang").map(String::from);
            eval(&corpus, use_syntax, conflicts_only, dump_wrong, dump_order, dump_kind.as_deref(), dump_lang.as_deref(), dump_kind_n);
        }
        Some("tree-bench") => tree_bench(),
        _ => {
            eprintln!("Usage:");
            eprintln!("  bench-merges extract <repos_dir> <corpus_dir> [max_per_repo]");
            eprintln!("  bench-merges eval <corpus_dir> [--no-syntax] [--dump-wrong N] [--dump-order N] [--dump-kind KIND]");
            eprintln!("  bench-merges tree-bench");
            std::process::exit(1);
        }
    }
}

fn arg_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
}

// ============================================================================
// Extraction from bare git repositories (strictly read-only data)
// ============================================================================

struct RawCandidate {
    commit: String,
    p1: String,
    p2: String,
    path: String,
    base_oid: String,
    p1_oid: String,
    p2_oid: String,
    human_oid: String,
}

fn extract(repos_dir: &Path, corpus_dir: &Path, max_per_repo: usize) {
    fs::create_dir_all(corpus_dir).unwrap();
    let mut repo_paths: Vec<PathBuf> = fs::read_dir(repos_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "git") && p.is_dir())
        .collect();
    repo_paths.sort();

    let mut blobs_file = BufWriter::new(File::create(corpus_dir.join("blobs.bin")).unwrap());
    let mut cases_file = BufWriter::new(File::create(corpus_dir.join("cases.jsonl")).unwrap());
    let mut offset: u64 = 0;

    fn write_oid(blobs_file: &mut BufWriter<File>, offset: &mut u64, oid_index: &mut HashMap<String, BlobSpan>, oid: &str, data: &[u8]) -> BlobSpan {
        if let Some(span) = oid_index.get(oid) {
            return span.clone();
        }
        blobs_file.write_all(data).unwrap();
        let span = BlobSpan { offset: *offset, len: data.len() as u32 };
        *offset += data.len() as u64;
        oid_index.insert(oid.to_string(), span.clone());
        span
    }

    let mut total_cases = 0usize;
    let mut total_git_conflicts = 0usize;

    for repo_path in &repo_paths {
        let mut oid_index: HashMap<String, BlobSpan> = HashMap::new();
        let repo_name = repo_path.file_stem().unwrap().to_string_lossy().to_string();
        let t0 = Instant::now();
        let candidates = find_candidates(repo_path, max_per_repo);
        if candidates.is_empty() {
            eprintln!("{repo_name}: 0 candidates");
            continue;
        }

        // Run git merge-tree --write-tree --name-only --no-messages --stdin -z on unique merge commits
        let mut commit_pairs: Vec<(String, String, String)> = vec![];
        let mut seen_commits = HashSet::new();
        for c in &candidates {
            if seen_commits.insert(c.commit.clone()) {
                commit_pairs.push((c.commit.clone(), c.p1.clone(), c.p2.clone()));
            }
        }
        let mt_results = run_git_merge_tree(repo_path, &commit_pairs);

        // Collect all needed blob OIDs
        let mut needed_oids: HashSet<String> = HashSet::new();
        for c in &candidates {
            needed_oids.insert(c.base_oid.clone());
            needed_oids.insert(c.p1_oid.clone());
            needed_oids.insert(c.p2_oid.clone());
            needed_oids.insert(c.human_oid.clone());
        }
        let blobs = fetch_blobs(repo_path, &needed_oids);

        // Filter valid text blobs (<= 256 KB) and run git merge-file in parallel
        let valid: Vec<&RawCandidate> = candidates
            .iter()
            .filter(|c| {
                let get = |oid: &str| blobs.get(oid).filter(|b| b.len() <= 256 * 1024 && is_text(b));
                get(&c.base_oid).is_some() && get(&c.p1_oid).is_some() && get(&c.p2_oid).is_some() && get(&c.human_oid).is_some()
            })
            .collect();

        let tmp_base = corpus_dir.join(format!("tmp_mf_{repo_name}"));
        fs::create_dir_all(&tmp_base).unwrap();
        let counter = AtomicUsize::new(0);

        let mf_results: Vec<(bool, bool, Option<Vec<u8>>)> = valid
            .par_iter()
            .map(|c| {
                let id = counter.fetch_add(1, Ordering::Relaxed);
                let tid = rayon::current_thread_index().unwrap_or(id);
                let dir = tmp_base.join(format!("t{tid}"));
                let _ = fs::create_dir_all(&dir);
                let f_p1 = dir.join("p1");
                let f_base = dir.join("base");
                let f_p2 = dir.join("p2");
                let b = &blobs[&c.base_oid];
                let p1 = &blobs[&c.p1_oid];
                let p2 = &blobs[&c.p2_oid];
                let human = &blobs[&c.human_oid];
                fs::write(&f_p1, p1).unwrap();
                fs::write(&f_base, b).unwrap();
                fs::write(&f_p2, p2).unwrap();
                let out = Command::new("git")
                    .args(["merge-file", "-p", "-q"])
                    .arg(&f_p1)
                    .arg(&f_base)
                    .arg(&f_p2)
                    .output()
                    .unwrap();
                let conflict = !out.status.success();
                let exact = !conflict && out.stdout == *human;
                let keep_out = if !conflict && !exact { Some(out.stdout) } else { None };
                (conflict, exact, keep_out)
            })
            .collect();
        let _ = fs::remove_dir_all(&tmp_base);

        let mut repo_cases = 0usize;
        let mut repo_conflicts = 0usize;

        for (c, (mf_conflict, mf_exact, mf_out)) in valid.iter().zip(mf_results) {
            let base_span = write_oid(&mut blobs_file, &mut offset, &mut oid_index, &c.base_oid, &blobs[&c.base_oid]);
            let p1_span = write_oid(&mut blobs_file, &mut offset, &mut oid_index, &c.p1_oid, &blobs[&c.p1_oid]);
            let p2_span = write_oid(&mut blobs_file, &mut offset, &mut oid_index, &c.p2_oid, &blobs[&c.p2_oid]);
            let human_span = write_oid(&mut blobs_file, &mut offset, &mut oid_index, &c.human_oid, &blobs[&c.human_oid]);
            let mf_out_span = mf_out.as_deref().map(|data| {
                blobs_file.write_all(data).unwrap();
                let span = BlobSpan { offset, len: data.len() as u32 };
                offset += data.len() as u64;
                span
            });

            let (mt_conflict, mt_exact) = match mt_results.get(&c.commit) {
                Some(mt) => {
                    let is_conf = mt.conflicted_paths.contains(&c.path);
                    let is_exact = if is_conf {
                        Some(false)
                    } else {
                        mt.tree_oids.get(&c.path).map(|oid| oid == &c.human_oid)
                    };
                    (Some(is_conf), is_exact)
                }
                None => (None, None),
            };

            let case = Case {
                repo: repo_name.clone(),
                commit: c.commit.clone(),
                path: c.path.clone(),
                base: base_span,
                p1: p1_span,
                p2: p2_span,
                human: human_span,
                git_mf_conflict: mf_conflict,
                git_mf_exact: mf_exact,
                git_mf_out: mf_out_span,
                git_mt_conflict: mt_conflict,
                git_mt_exact: mt_exact,
            };
            serde_json::to_writer(&mut cases_file, &case).unwrap();
            cases_file.write_all(b"\n").unwrap();
            repo_cases += 1;
            if mf_conflict {
                repo_conflicts += 1;
            }
        }
        blobs_file.flush().unwrap();
        cases_file.flush().unwrap();

        total_cases += repo_cases;
        total_git_conflicts += repo_conflicts;
        eprintln!(
            "{repo_name}: {repo_cases} cases ({repo_conflicts} git merge-file conflicts) in {:.1}s",
            t0.elapsed().as_secs_f64()
        );
    }

    blobs_file.flush().unwrap();
    cases_file.flush().unwrap();
    eprintln!("TOTAL: {total_cases} cases, {total_git_conflicts} git merge-file conflicts, blobs.bin = {:.1} MB", offset as f64 / 1e6);
}

fn find_candidates(repo: &Path, max_per_repo: usize) -> Vec<RawCandidate> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-list", "--merges", "--min-parents=2", "--max-parents=2", "--parents", "-n", "15000", "HEAD"])
        .output()
        .unwrap();
    if !out.status.success() {
        return vec![];
    }
    let merges: Vec<(String, String, String)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let m = it.next()?.to_string();
            let p1 = it.next()?.to_string();
            let p2 = it.next()?.to_string();
            if it.next().is_some() {
                return None;
            }
            Some((m, p1, p2))
        })
        .collect();

    let mut out = vec![];
    for chunk in merges.chunks(800) {
        let with_base: Vec<(String, String, String, String)> = chunk
            .par_iter()
            .filter_map(|(m, p1, p2)| {
                let res = Command::new("git")
                    .arg("-C")
                    .arg(repo)
                    .args(["merge-base", "--all", p1, p2])
                    .output()
                    .ok()?;
                if !res.status.success() {
                    return None;
                }
                let text = String::from_utf8_lossy(&res.stdout);
                let bases: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
                if bases.len() != 1 {
                    return None;
                }
                Some((m.clone(), p1.clone(), p2.clone(), bases[0].to_string()))
            })
            .collect();

        let d1 = batch_diff_tree(repo, &with_base.iter().map(|(_, p1, _, b)| (b.as_str(), p1.as_str())).collect::<Vec<_>>());
        let d2 = batch_diff_tree(repo, &with_base.iter().map(|(_, _, p2, b)| (b.as_str(), p2.as_str())).collect::<Vec<_>>());
        let dm = batch_diff_tree(repo, &with_base.iter().map(|(m, _, _, b)| (b.as_str(), m.as_str())).collect::<Vec<_>>());

        for (idx, (m, p1, p2, _b)) in with_base.into_iter().enumerate() {
            let m1 = &d1[idx];
            let m2 = &d2[idx];
            let mm = &dm[idx];
            if m1.is_empty() || m2.is_empty() {
                continue;
            }
            for (path, (b1_oid, p1_oid)) in m1 {
                let Some((b2_oid, p2_oid)) = m2.get(path) else { continue };
                if b1_oid != b2_oid || p1_oid == p2_oid || p1_oid == b1_oid || p2_oid == b1_oid {
                    continue;
                }
                let human_oid = match mm.get(path) {
                    Some((_, h_oid)) => h_oid.clone(),
                    None => b1_oid.clone(),
                };
                if [b1_oid, p1_oid, p2_oid, &human_oid].iter().any(|o| o.chars().all(|c| c == '0')) {
                    continue;
                }
                out.push(RawCandidate {
                    commit: m.clone(),
                    p1: p1.clone(),
                    p2: p2.clone(),
                    path: path.clone(),
                    base_oid: b1_oid.clone(),
                    p1_oid: p1_oid.clone(),
                    p2_oid: p2_oid.clone(),
                    human_oid,
                });
                if out.len() >= max_per_repo {
                    return out;
                }
            }
        }
    }
    out
}

/// Runs one `git diff-tree --stdin -r --raw --no-abbrev` for many (from, to) pairs.
/// Returns for each pair a map of path -> (before_oid, after_oid) for regular file modifications.
fn batch_diff_tree(repo: &Path, pairs: &[(&str, &str)]) -> Vec<HashMap<String, (String, String)>> {
    if pairs.is_empty() {
        return vec![];
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff-tree", "--stdin", "--always", "-r", "--raw", "--no-abbrev", "--no-renames", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    // On --stdin, `git diff-tree` takes `<new> <old>` and diffs `old -> new`, printing `<new>\0` as header.
    let input: String = pairs.iter().map(|(from, to)| format!("{to} {from}\n")).collect();
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });

    let mut buf = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut buf).unwrap();
    let _ = child.wait();

    let mut results = vec![HashMap::new(); pairs.len()];
    let tokens: Vec<&[u8]> = buf.split(|&b| b == 0).collect();
    let mut pair_idx = 0usize;
    let mut cur: Option<usize> = None;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok.is_empty() {
            i += 1;
            continue;
        }
        if tok.starts_with(b":") {
            let meta = String::from_utf8_lossy(&tok[1..]);
            let parts: Vec<&str> = meta.split_whitespace().collect();
            if parts.len() >= 5 && i + 1 < tokens.len() {
                let (m1, m2, o1, o2, st) = (parts[0], parts[1], parts[2], parts[3], parts[4]);
                let path = String::from_utf8_lossy(tokens[i + 1]).into_owned();
                i += 2;
                if let Some(idx) = cur
                    && st == "M"
                    && (m1 == "100644" || m1 == "100755")
                    && (m2 == "100644" || m2 == "100755")
                {
                    results[idx].insert(path, (o1.to_string(), o2.to_string()));
                }
                continue;
            }
        } else {
            // Header token is `<to>` (with possible trailing newline on empty diffs or first token)
            let s = String::from_utf8_lossy(tok);
            let header = s.trim();
            while pair_idx < pairs.len() && pairs[pair_idx].1 != header {
                pair_idx += 1;
            }
            if pair_idx < pairs.len() {
                cur = Some(pair_idx);
                pair_idx += 1;
            }
        }
        i += 1;
    }
    results
}

struct MergeTreeResult {
    conflicted_paths: HashSet<String>,
    tree_oids: HashMap<String, String>,
}

fn run_git_merge_tree(repo: &Path, commits: &[(String, String, String)]) -> HashMap<String, MergeTreeResult> {
    if commits.is_empty() {
        return HashMap::new();
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let input: String = commits.iter().map(|(_, p1, p2)| format!("{p1} {p2}\n")).collect();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });

    let mut buf = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut buf).unwrap();
    let _ = child.wait();

    let mut map = HashMap::with_capacity(commits.len());
    // Records are terminated by `\0\0`: `<status>\0<tree_oid>[\0<path>...]\0\0`
    let mut idx = 0usize;
    let mut pos = 0usize;
    while pos < buf.len() && idx < commits.len() {
        let end = buf[pos..].windows(2).position(|w| w == [0, 0]).map_or(buf.len(), |p| pos + p);
        let record = &buf[pos..end];
        let mut fields = record.split(|&b| b == 0);
        let status = fields.next().unwrap_or(b"");
        let _tree_oid = fields.next();
        let mut conflicted_paths = HashSet::new();
        if status == b"0" {
            for f in fields {
                if !f.is_empty() {
                    conflicted_paths.insert(String::from_utf8_lossy(f).into_owned());
                }
            }
        }
        map.insert(commits[idx].0.clone(), MergeTreeResult { conflicted_paths, tree_oids: HashMap::new() });
        idx += 1;
        pos = end + 2;
    }
    map
}

fn fetch_blobs(repo: &Path, oids: &HashSet<String>) -> HashMap<String, Vec<u8>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let list: Vec<String> = oids.iter().cloned().collect();
    let input: String = list.iter().map(|o| format!("{o}\n")).collect();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });

    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut map = HashMap::with_capacity(list.len());
    let mut header = String::new();
    for oid in list {
        header.clear();
        if reader.read_line(&mut header).unwrap() == 0 {
            break;
        }
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() >= 3 && parts[1] == "blob" {
            let size: usize = parts[2].parse().unwrap();
            let mut data = vec![0u8; size];
            reader.read_exact(&mut data).unwrap();
            let mut nl = [0u8; 1];
            reader.read_exact(&mut nl).unwrap();
            map.insert(oid, data);
        }
    }
    let _ = child.wait();
    map
}

// ============================================================================
// Evaluation & Classification
// ============================================================================

#[derive(Default, Clone)]
struct Counts {
    total: usize,
    exact: usize,
    fine: usize,
    conflict: usize,
    wrong: usize,
    // Specifically on cases where git merge-file conflicted:
    on_git_conflict_total: usize,
    on_git_conflict_exact: usize,
    on_git_conflict_fine: usize,
    on_git_conflict_conflict: usize,
    on_git_conflict_wrong: usize,
}

impl Counts {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Exact,
    Fine,
    Conflict,
    Wrong,
}

fn lang_of(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "Rust",
        "py" => "Python",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "C++",
        "go" => "Go",
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => "JS/TS",
        "rb" | "rake" => "Ruby",
        "php" => "PHP",
        "java" => "Java",
        "ex" | "exs" => "Elixir",
        "sh" | "bash" | "zsh" | "pl" | "pm" => "Shell/Perl",
        "json" | "toml" | "yml" | "yaml" | "xml" | "ini" | "cfg" | "lock" => "Config",
        "md" | "txt" | "rst" | "adoc" => "Docs",
        _ => "Other",
    }
}

fn classify_git_conflict(base: &[u8], p1: &[u8], p2: &[u8]) -> &'static str {
    // Run strict merge_text (Git-like) to get the conflicting regions
    let b = lines(base);
    let y = lines(p1);
    let t = lines(p2);
    let hy = hunks(&b, &y);
    let ht = hunks(&b, &t);

    // Check if any hunk pair overlaps vs only touches
    let mut any_overlap = false;
    let mut any_touching_disjoint = false;
    let mut any_both_add_same_spot = false;
    let mut add_pairs: Vec<(Vec<&[u8]>, Vec<&[u8]>)> = vec![];
    let mut overlap_pairs: Vec<(Vec<&[u8]>, Vec<&[u8]>, Vec<&[u8]>)> = vec![];

    for a in &hy {
        for c in &ht {
            // Disjoint and not touching?
            if a.a.end < c.a.start || c.a.end < a.a.start {
                continue;
            }
            if a.a.is_empty() && c.a.is_empty() && a.a.start == c.a.start {
                let ys = &y[a.b.clone()];
                let ts = &t[c.b.clone()];
                if ys != ts {
                    any_both_add_same_spot = true;
                    add_pairs.push((ys.to_vec(), ts.to_vec()));
                }
            } else if a.a.end == c.a.start || c.a.end == a.a.start {
                any_touching_disjoint = true;
            } else {
                let start = a.a.start.min(c.a.start);
                let end = a.a.end.max(c.a.end);
                // Extract rough slices
                let bs = &b[start..end];
                let ys = &y[a.b.clone()];
                let ts = &t[c.b.clone()];
                if ys != ts {
                    any_overlap = true;
                    overlap_pairs.push((bs.to_vec(), ys.to_vec(), ts.to_vec()));
                }
            }
        }
    }

    if !any_overlap && !any_both_add_same_spot && any_touching_disjoint {
        return "adjacent_lines";
    }
    if !any_overlap && any_both_add_same_spot {
        let all_imports = add_pairs.iter().all(|(a, b)| is_import_block(a) && is_import_block(b));
        if all_imports {
            return "both_added_imports";
        }
        let all_similar = add_pairs.iter().any(|(a, b)| looks_similar_add(a, b));
        if all_similar {
            return "both_added_similar";
        }
        let any_block = add_pairs.iter().any(|(a, b)| a.len() >= 3 || b.len() >= 3);
        if any_block {
            return "both_added_blocks";
        }
        return "both_added_items";
    }

    if !overlap_pairs.is_empty() {
        // Check whitespace-only on one side
        let all_ws = overlap_pairs.iter().all(|(old, a, b)| {
            norm_ws(old) == norm_ws(a) || norm_ws(old) == norm_ws(b) || norm_ws(a) == norm_ws(b)
        });
        if all_ws {
            return "whitespace_only";
        }
        // Check modify vs delete
        let any_mod_del = overlap_pairs.iter().any(|(old, a, b)| !old.is_empty() && (a.is_empty() || b.is_empty()));
        if any_mod_del {
            // Could be a moved block! Check if deleted lines appear elsewhere in the deleting side.
            let is_move = overlap_pairs.iter().any(|(old, a, b)| {
                if old.len() < 3 {
                    return false;
                }
                let needle: Vec<&[u8]> = old.iter().copied().filter(|l| !l.trim_ascii().is_empty()).collect();
                if needle.len() < 2 {
                    return false;
                }
                if a.is_empty() {
                    contains_subseq(&y, &needle)
                } else if b.is_empty() {
                    contains_subseq(&t, &needle)
                } else {
                    false
                }
            });
            if is_move {
                return "moved_block";
            }
            return "modify_delete";
        }
        // Check same_change_plus_more: one side's edit is a prefix/suffix/subset of the other's
        let same_plus = overlap_pairs.iter().all(|(_old, a, b)| {
            !a.is_empty() && !b.is_empty() && (is_subslice(a, b) || is_subslice(b, a) || shares_edge_edit(a, b))
        });
        if same_plus {
            return "same_change_plus_more";
        }
        // Check single-line disjoint intra-line edit
        let all_intraline = overlap_pairs.iter().all(|(old, a, b)| {
            old.len() == 1 && a.len() == 1 && b.len() == 1 && intraline_disjoint(old[0], a[0], b[0])
        });
        if all_intraline {
            return "intraline_disjoint";
        }
    }

    "overlapping_edit"
}

fn is_import_line(line: &[u8]) -> bool {
    let s = line.trim_ascii();
    if s.is_empty() {
        return true;
    }
    s.starts_with(b"use ")
        || s.starts_with(b"import ")
        || s.starts_with(b"from ")
        || s.starts_with(b"#include ")
        || s.starts_with(b"require ")
        || s.starts_with(b"require(")
        || s.starts_with(b"require_relative ")
        || s.starts_with(b"alias ")
        || s.starts_with(b"export ")
        || s.starts_with(b"using ")
        || (s.starts_with(b"\"") && s.ends_with(b"\""))
}

fn is_import_block(ls: &[&[u8]]) -> bool {
    let non_empty = ls.iter().filter(|l| !l.trim_ascii().is_empty()).count();
    non_empty > 0 && ls.iter().all(|l| is_import_line(l))
}

fn looks_similar_add(a: &[&[u8]], b: &[&[u8]]) -> bool {
    fn words<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter()
            .map(|l| l.trim_ascii())
            .filter(|l| l.iter().any(|c| c.is_ascii_alphanumeric() || *c == b'_'))
            .collect()
    }
    let (wa, wb) = (words(a), words(b));
    if wa.is_empty() || wb.is_empty() {
        return true;
    }
    if wa[0] == wb[0] {
        return true;
    }
    wa.iter().all(|l| wb.contains(l)) || wb.iter().all(|l| wa.contains(l))
}

fn norm_ws(ls: &[&[u8]]) -> Vec<Vec<u8>> {
    ls.iter()
        .map(|l| l.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(&b' '))
        .filter(|l| !l.is_empty())
        .collect()
}

fn contains_subseq(haystack: &[&[u8]], needle: &[&[u8]]) -> bool {
    let hay: Vec<&[u8]> = haystack.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect();
    let ned: Vec<&[u8]> = needle.iter().map(|l| l.trim_ascii()).collect();
    hay.windows(ned.len()).any(|w| w == ned.as_slice())
}

fn is_subslice(small: &[&[u8]], big: &[&[u8]]) -> bool {
    small.len() < big.len() && big.windows(small.len()).any(|w| w == small)
}

fn shares_edge_edit(a: &[&[u8]], b: &[&[u8]]) -> bool {
    a.first() == b.first() || a.last() == b.last()
}

fn intraline_disjoint(old: &[u8], a: &[u8], b: &[u8]) -> bool {
    let mut a_pre = 0;
    while a_pre < old.len() && a_pre < a.len() && old[a_pre] == a[a_pre] {
        a_pre += 1;
    }
    let mut a_suf = 0;
    while a_suf < old.len() - a_pre && a_suf < a.len() - a_pre && old[old.len() - 1 - a_suf] == a[a.len() - 1 - a_suf] {
        a_suf += 1;
    }
    let a_end = old.len() - a_suf;

    let mut b_pre = 0;
    while b_pre < old.len() && b_pre < b.len() && old[b_pre] == b[b_pre] {
        b_pre += 1;
    }
    let mut b_suf = 0;
    while b_suf < old.len() - b_pre && b_suf < b.len() - b_pre && old[old.len() - 1 - b_suf] == b[b.len() - 1 - b_suf] {
        b_suf += 1;
    }
    let b_end = old.len() - b_suf;

    a_end < b_pre || b_end < a_pre
}

/// Strict verification of a clean merge result `got` against `human` (and `base`, `p1`, `p2`).
fn verify_clean(path: &str, base: &[u8], p1: &[u8], p2: &[u8], human: &[u8], got: &[u8], git_clean_out: Option<&[u8]>) -> Outcome {
    if got == human {
        return Outcome::Exact;
    }
    // Rule 4: never introduce conflict markers
    if has_markers(got) && !has_markers(base) && !has_markers(p1) && !has_markers(p2) {
        return Outcome::Wrong;
    }
    // If Git merge-file ALSO merged cleanly and produced the EXACT same bytes as Knujia,
    // the human made an extra manual ("evil merge") edit on top of a clean standard merge.
    if let Some(g) = git_clean_out
        && got == g
    {
        return Outcome::Fine;
    }
    // Real tree-sitter syntax check across 20 languages: if p1, p2, and human all parse cleanly
    // and our merge introduces new syntax errors, it is unconditionally WRONG!
    if knujia_code::broken(path, base, got).is_some()
        && knujia_code::broken(path, base, p1).is_none()
        && knujia_code::broken(path, base, p2).is_none()
        && knujia_code::broken(path, base, human).is_none()
    {
        return Outcome::Wrong;
    }
    // Delimiter balance fallback for languages without tree-sitter grammar
    if delimiters_balanced(human) && delimiters_balanced(p1) && delimiters_balanced(p2) && !delimiters_balanced(got) {
        return Outcome::Wrong;
    }
    // 2. Exact same multiset of non-blank trimmed lines as human (no lost lines, no doubled lines, no wrong content)
    let norm = |data: &[u8]| -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = lines(data)
            .into_iter()
            .map(|l| l.trim_ascii().to_vec())
            .filter(|l| !l.is_empty())
            .collect();
        v.sort();
        v
    };
    if norm(got) == norm(human) {
        // Also verify: only whitespace/blank-line differences OR pure order swap of independent blocks!
        // Check if non-blank trimmed lines in sequence are equal (pure whitespace/blank-line diff)
        fn seq(data: &[u8]) -> Vec<&[u8]> {
            lines(data).into_iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect()
        }
        if seq(got) == seq(human) {
            return Outcome::Fine;
        }
        // Order swap: check if the differing region between got and human is just [A, B] vs [B, A]
        let (sg, sh) = (seq(got), seq(human));
        if is_pure_swap(&sg, &sh) {
            return Outcome::Fine;
        }
    }
    Outcome::Wrong
}

fn is_pure_swap(a: &[&[u8]], b: &[&[u8]]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] == b[i] {
            i += 1;
            continue;
        }
        // Allow backtracking up to 4 shared attribute/header lines (e.g. `#[test]`, `@Test`)
        // that precede both swapped blocks: `[A, X, A, Y]` vs `[A, Y, A, X]`.
        let mut found = None;
        'search: for back in 0..=i.min(4) {
            let start = i - back;
            for end in (i + 2)..=a.len() {
                let sa = &a[start..end];
                let sb = &b[start..end];
                if let Some(k) = (1..sa.len()).find(|&k| sa[..k] == sb[sa.len() - k..] && sa[k..] == sb[..sa.len() - k]) {
                    let x = &sa[..k];
                    let y = &sa[k..];
                    if changes_section(x, y) || changes_section(y, x) {
                        continue;
                    }
                    found = Some(end);
                    break 'search;
                }
            }
        }
        match found {
            Some(end) => i = end,
            None => return false,
        }
    }
    true
}

/// True if block `header_side` starts with a section header (`[sec]`, `# heading`) while `other`
/// does not, so putting `other` after `header_side` moves `other` into the wrong section.
fn changes_section(header_side: &[&[u8]], other: &[&[u8]]) -> bool {
    let is_sec = |l: &[u8]| {
        (l.starts_with(b"[") && l.ends_with(b"]"))
            || l.starts_with(b"# ")
            || l.starts_with(b"## ")
            || l.starts_with(b"### ")
    };
    let starts_sec = header_side.first().is_some_and(|l| is_sec(l));
    let other_starts_sec = other.first().is_some_and(|l| is_sec(l));
    starts_sec && !other_starts_sec
}

fn delimiters_balanced(data: &[u8]) -> bool {
    let mut stack: Vec<u8> = vec![];
    let mut in_str: Option<u8> = None;
    let mut esc = false;
    for &b in data {
        if let Some(q) = in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == q {
                in_str = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_str = Some(b),
            b'(' | b'[' | b'{' => stack.push(b),
            b')' => if stack.pop() != Some(b'(') { return false; },
            b']' => if stack.pop() != Some(b'[') { return false; },
            b'}' => if stack.pop() != Some(b'{') { return false; },
            _ => {}
        }
    }
    stack.is_empty()
}

fn eval(corpus_dir: &Path, use_syntax: bool, conflicts_only: bool, dump_wrong: usize, dump_order: usize, dump_kind: Option<&str>, dump_lang: Option<&str>, dump_kind_n: usize) {
    let blobs = fs::read(corpus_dir.join("blobs.bin")).unwrap();
    let cases_text = fs::read_to_string(corpus_dir.join("cases.jsonl")).unwrap();
    let cases: Vec<Case> = cases_text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str::<Case>(l).unwrap())
        .filter(|c| !conflicts_only || c.git_mf_conflict)
        .collect();

    let slice = |s: &BlobSpan| &blobs[s.offset as usize..s.offset as usize + s.len as usize];
    let t0 = Instant::now();

    struct EvalRow<'a> {
        case: &'a Case,
        lang: &'static str,
        kind: &'static str,
        git_outcome: Outcome,
        knujia_outcome: Outcome,
        resolved_by: Vec<String>,
        knujia_text: Option<Vec<u8>>,
    }

    let rows: Vec<EvalRow> = cases
        .par_iter()
        .map(|c| {
            let b = slice(&c.base);
            let p1 = slice(&c.p1);
            let p2 = slice(&c.p2);
            let human = slice(&c.human);
            let lang = lang_of(&c.path);
            let kind = if c.git_mf_conflict { classify_git_conflict(b, p1, p2) } else { "git_clean" };

            let git_clean_out = c.git_mf_out.as_ref().map(slice);
            let git_outcome = if c.git_mf_conflict {
                Outcome::Conflict
            } else if c.git_mf_exact {
                Outcome::Exact
            } else {
                // Git was clean but differed from human (evil merge)
                Outcome::Fine
            };

            let (is_conflict, out_text, resolved_by) = if use_syntax {
                let mut store = MemoryStore::default();
                let mut draft = Draft::new(&store);
                let bh = FileRef { kind: Kind::File, hash: draft.put_blob(b) };
                let y = FileRef { kind: Kind::File, hash: draft.put_blob(p1) };
                let t = FileRef { kind: Kind::File, hash: draft.put_blob(p2) };
                let new = draft.new;
                store.keep(new);
                let opts = Options { syntax: Some(&Meaning), ..Options::default() };
                match merge_file(&store, &c.path, Some(bh), y, t, &opts).unwrap() {
                    FileMerge::Same(f) => (false, store.blob(f.hash).unwrap().to_vec(), vec![]),
                    FileMerge::Text(_, m) => (!m.regions.is_empty(), m.text, m.resolved),
                    FileMerge::Binary => (true, vec![], vec![]),
                }
            } else {
                let m = merge_text(b, p1, p2, &Labels::default());
                (!m.regions.is_empty(), m.text, m.resolved)
            };
            let knujia_outcome = if is_conflict {
                Outcome::Conflict
            } else {
                verify_clean(&c.path, b, p1, p2, human, &out_text, if c.git_mf_conflict { None } else { Some(git_clean_out.unwrap_or(human)) })
            };
            let keep_text = (dump_wrong > 0 && knujia_outcome == Outcome::Wrong)
                || (dump_order > 0 && c.git_mf_conflict && knujia_outcome == Outcome::Fine);

            EvalRow {
                case: c,
                lang,
                kind,
                git_outcome,
                knujia_outcome,
                resolved_by,
                knujia_text: keep_text.then_some(out_text),
            }
        })
        .collect();

    let elapsed = t0.elapsed();

    let mut total_git = Counts::default();
    let mut total_knujia = Counts::default();
    let mut mt_conflicts = 0usize;
    let mut mt_total = 0usize;
    let mut by_lang: BTreeMap<&str, (Counts, Counts)> = BTreeMap::new();
    let mut by_kind: BTreeMap<&str, Counts> = BTreeMap::new();
    let mut by_reason: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    let bump = |c: &mut Counts, o: Outcome, git_conf: bool| {
        c.total += 1;
        match o {
            Outcome::Exact => c.exact += 1,
            Outcome::Fine => c.fine += 1,
            Outcome::Conflict => c.conflict += 1,
            Outcome::Wrong => c.wrong += 1,
        }
        if git_conf {
            c.on_git_conflict_total += 1;
            match o {
                Outcome::Exact => c.on_git_conflict_exact += 1,
                Outcome::Fine => c.on_git_conflict_fine += 1,
                Outcome::Conflict => c.on_git_conflict_conflict += 1,
                Outcome::Wrong => c.on_git_conflict_wrong += 1,
            }
        }
    };

    for r in &rows {
        let gc = r.case.git_mf_conflict;
        bump(&mut total_git, r.git_outcome, gc);
        bump(&mut total_knujia, r.knujia_outcome, gc);
        if let Some(mtc) = r.case.git_mt_conflict {
            mt_total += 1;
            if mtc {
                mt_conflicts += 1;
            }
        }
        let le = by_lang.entry(r.lang).or_default();
        bump(&mut le.0, r.git_outcome, gc);
        bump(&mut le.1, r.knujia_outcome, gc);
        if gc {
            let ke = by_kind.entry(r.kind).or_default();
            bump(ke, r.knujia_outcome, true);
            if r.knujia_outcome != Outcome::Conflict {
                let key = if r.resolved_by.is_empty() {
                    "(line merge)".to_string()
                } else {
                    r.resolved_by.join(" + ")
                };
                let e = by_reason.entry(key).or_default();
                if r.knujia_outcome == Outcome::Wrong {
                    e.1 += 1;
                } else {
                    e.0 += 1;
                }
            }
        }
    }

    let pct = |a: usize, b: usize| if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 };
    let solved = total_knujia.on_git_conflict_exact + total_knujia.on_git_conflict_fine;
    let gc_tot = total_knujia.on_git_conflict_total;

    println!("Evaluated {} real file merges in {:.2}s (syntax={})", rows.len(), elapsed.as_secs_f64(), use_syntax);
    println!();
    println!("## Overall");
    println!("| Merger | Total | Same as people | Different but fine | Conflict | Wrong |");
    println!("|---|---:|---:|---:|---:|---:|");
    println!("| Git (`git merge-file`) | {} | {} ({:.1}%) | {} ({:.1}%) | {} ({:.1}%) | {} |",
        total_git.total, total_git.exact, pct(total_git.exact, total_git.total),
        total_git.fine, pct(total_git.fine, total_git.total),
        total_git.conflict, pct(total_git.conflict, total_git.total), total_git.wrong);
    if mt_total > 0 {
        println!("| Git (`git merge-tree`) | {} | — | — | {} ({:.1}%) | — |", mt_total, mt_conflicts, pct(mt_conflicts, mt_total));
    }
    println!("| **Knujia** | {} | {} ({:.1}%) | {} ({:.1}%) | {} ({:.1}%) | **{}** |",
        total_knujia.total, total_knujia.exact, pct(total_knujia.exact, total_knujia.total),
        total_knujia.fine, pct(total_knujia.fine, total_knujia.total),
        total_knujia.conflict, pct(total_knujia.conflict, total_knujia.total), total_knujia.wrong);
    println!();
    println!("**Git conflicts solved cleanly (without wrong merges):** {solved} / {gc_tot} ({:.1}%) — exact: {}, order/ws fine: {}, **wrong on Git conflicts: {}**, still conflict: {}",
        pct(solved, gc_tot),
        total_knujia.on_git_conflict_exact,
        total_knujia.on_git_conflict_fine,
        total_knujia.on_git_conflict_wrong,
        total_knujia.on_git_conflict_conflict);

    println!();
    println!("## Per Language");
    println!("| Language | Merges | Git conflicts | Solved | Exact | Fine | Wrong | Solve % |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    for (lang, (g, k)) in &by_lang {
        let s = k.on_git_conflict_exact + k.on_git_conflict_fine;
        println!("| {lang} | {} | {} | {s} | {} | {} | {} | {:.1}% |",
            g.total, k.on_git_conflict_total, k.on_git_conflict_exact, k.on_git_conflict_fine, k.on_git_conflict_wrong, pct(s, k.on_git_conflict_total));
    }

    println!();
    println!("## Per Kind of Git Conflict");
    println!("| Kind | Git conflicts | Solved | Exact | Fine | Still conflict | Wrong | Solve % |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    let mut kinds: Vec<_> = by_kind.into_iter().collect();
    kinds.sort_by_key(|(_, c)| std::cmp::Reverse(c.on_git_conflict_total));
    for (kind, k) in &kinds {
        let s = k.on_git_conflict_exact + k.on_git_conflict_fine;
        println!("| {kind} | {} | {s} | {} | {} | {} | {} | {:.1}% |",
            k.on_git_conflict_total, k.on_git_conflict_exact, k.on_git_conflict_fine,
            k.on_git_conflict_conflict, k.on_git_conflict_wrong, pct(s, k.on_git_conflict_total));
    }

    println!();
    println!("## Solved Git Conflicts by Resolver");
    println!("| Resolver | Solved | Wrong |");
    println!("|---|---:|---:|");
    let mut reasons: Vec<_> = by_reason.into_iter().collect();
    reasons.sort_by_key(|(_, (s, w))| std::cmp::Reverse(*s + *w));
    for (reason, (s, w)) in &reasons {
        println!("| {reason} | {s} | {w} |");
    }

    println!();
    println!("## Unresolved COMBINABLE Git Conflicts (human != p1/p2/base) by (Language, Kind)");
    let mut unres: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for r in &rows {
        if r.case.git_mf_conflict && r.knujia_outcome == Outcome::Conflict {
            let h = slice(&r.case.human);
            let b = slice(&r.case.base);
            let p1 = slice(&r.case.p1);
            let p2 = slice(&r.case.p2);
            if h != p1 && h != p2 && h != b {
                *unres.entry((r.lang, r.kind)).or_default() += 1;
            }
        }
    }
    let mut unres_vec: Vec<_> = unres.into_iter().collect();
    unres_vec.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    println!("| Language | Kind | Unresolved combinable |");
    println!("|---|---|---:|");
    for ((lang, kind), n) in unres_vec.iter().take(25) {
        println!("| {lang} | {kind} | {n} |");
    }

    if dump_wrong > 0 {
        println!();
        println!("## Sample WRONG merges (up to {dump_wrong})");
        for r in rows.iter().filter(|r| r.knujia_outcome == Outcome::Wrong).take(dump_wrong) {
            let by = if r.resolved_by.is_empty() { "(line)".to_string() } else { r.resolved_by.join(" + ") };
            let human = slice(&r.case.human);
            let p1 = slice(&r.case.p1);
            let p2 = slice(&r.case.p2);
            let b = slice(&r.case.base);
            let got = r.knujia_text.as_deref().unwrap_or(b"");
            let one_sided = if human == p1 { "human==p1" } else if human == p2 { "human==p2" } else if human == b { "human==base" } else { "combined" };
            let broken_got = knujia_code::broken(&r.case.path, b, got).is_some();
            println!("--- WRONG [{}/{}] {} ({}: {}, by={}, {}, broken={}) ---", r.case.repo, &r.case.commit[..8], r.case.path, r.lang, r.kind, by, one_sided, broken_got);
            let d = knujia_core::diff::unified(human, got, 2);
            for l in d.lines().take(30) {
                println!("  {l}");
            }
        }
    }

    if dump_order > 0 {
        println!();
        println!("## Sample FINE (non-exact) solved Git conflicts (up to {dump_order})");
        for r in rows.iter().filter(|r| r.case.git_mf_conflict && r.knujia_outcome == Outcome::Fine).take(dump_order) {
            println!("--- FINE [{}/{}] {} ({}: {}) ---", r.case.repo, &r.case.commit[..8], r.case.path, r.lang, r.kind);
            let human = slice(&r.case.human);
            let got = r.knujia_text.as_deref().unwrap_or(b"");
            let d = knujia_core::diff::unified(human, got, 2);
            for l in d.lines().take(25) {
                println!("  {l}");
            }
        }
    }

    if dump_kind.is_some() || dump_lang.is_some() {
        println!();
        println!("## Sample unresolved COMBINABLE conflicts (kind={dump_kind:?}, lang={dump_lang:?}, up to {dump_kind_n})");
        for r in rows
            .iter()
            .filter(|r| {
                r.case.git_mf_conflict
                    && r.knujia_outcome == Outcome::Conflict
                    && dump_kind.is_none_or(|k| r.kind == k)
                    && dump_lang.is_none_or(|l| r.lang == l)
                    && {
                        let h = slice(&r.case.human);
                        h != slice(&r.case.p1) && h != slice(&r.case.p2) && h != slice(&r.case.base)
                    }
            })
            .take(dump_kind_n)
        {
            println!("--- CONFLICT [{}/{}] {} ({}: {}) ---", r.case.repo, &r.case.commit[..8], r.case.path, r.lang, r.kind);
            let b = slice(&r.case.base);
            let p1 = slice(&r.case.p1);
            let p2 = slice(&r.case.p2);
            let human = slice(&r.case.human);
            let m = merge_text(b, p1, p2, &Labels::default());
            for reg in m.regions.iter().take(2) {
                println!("  BASE:\n{}", indent(&reg.base));
                println!("  P1:\n{}", indent(&reg.yours));
                println!("  P2:\n{}", indent(&reg.trunk));
            }
            let d = knujia_core::diff::unified(b, human, 1);
            println!("  HUMAN vs BASE:");
            for l in d.lines().take(16) {
                println!("    {l}");
            }
        }
    }
}

fn indent(s: &str) -> String {
    s.lines().take(12).map(|l| format!("    | {l}\n")).collect()
}

// ============================================================================
// 100,000-file snapshot merge speed benchmark
// ============================================================================

fn tree_bench() {
    let mut store = MemoryStore::default();
    let mut draft = Draft::new(&store);
    let mut edits = Edits::new();
    // Build 100,000 files across 100 top dirs x 10 subdirs x 100 files
    let shared_blob = draft.put_blob(b"fn main() {\n    println!(\"hello\");\n}\n".as_slice());
    for a in 0..100 {
        for b in 0..10 {
            for c in 0..100 {
                edits.insert(
                    format!("pkg_{a:02}/mod_{b:02}/file_{c:02}.rs"),
                    Some(FileRef { kind: Kind::File, hash: shared_blob }),
                );
            }
        }
    }
    let t_build = Instant::now();
    let base = draft.apply(*EMPTY_TREE, &edits).unwrap().tree;
    let new = draft.new;
    store.keep(new);
    println!("Built 100,000-file base snapshot in {:.1} ms", t_build.elapsed().as_secs_f64() * 1000.0);

    // 100 changes on yours, 100 changes on trunk (including 10 overlapping files that merge cleanly,
    // 5 renames, 5 additions, 5 deletions)
    let mut make_side = |tag: &str, offset: usize| {
        let mut d = Draft::new(&store);
        let mut e = Edits::new();
        for i in 0..80 {
            let idx = i + offset;
            let path = format!("pkg_{:02}/mod_{:02}/file_{:02}.rs", idx % 100, (idx / 100) % 10, 1 + (idx * 7) % 90);
            let h = d.put_blob(format!("// {tag} {i}\nfn main() {{\n    println!(\"hello\");\n}}\n").into_bytes());
            e.insert(path, Some(FileRef { kind: Kind::File, hash: h }));
        }
        // 10 shared files (disjoint line edits)
        for i in 0..10 {
            let path = format!("pkg_{i:02}/mod_00/file_00.rs");
            let body = if tag == "yours" {
                format!("// header {i}\nfn main() {{\n    println!(\"hello\");\n}}\n")
            } else {
                format!("fn main() {{\n    println!(\"hello\");\n}}\n// footer {i}\n")
            };
            let h = d.put_blob(body.into_bytes());
            e.insert(path, Some(FileRef { kind: Kind::File, hash: h }));
        }
        // 5 additions + 5 deletions
        for i in 0..5 {
            let h = d.put_blob(format!("// new {tag} {i}\n").into_bytes());
            e.insert(format!("pkg_{:02}/mod_05/new_{tag}_{i}.rs", (i + offset) % 100), Some(FileRef { kind: Kind::File, hash: h }));
            e.insert(format!("pkg_{:02}/mod_09/file_{:02}.rs", (i + offset) % 100, 91 + i), None);
        }
        let tree = d.apply(base, &e).unwrap().tree;
        let new = d.new;
        store.keep(new);
        tree
    };

    let yours = make_side("yours", 0);
    let trunk = make_side("trunk", 200);

    // Warmup + 20 runs
    let mut times_ms = vec![];
    for run in 0..25 {
        let mut d = Draft::new(&store);
        let t = Instant::now();
        let (_merged_tree, res) = merge_trees(&mut d, base, yours, trunk, &Options::default()).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert!(res.conflicts.is_empty(), "expected 0 conflicts, got {:?}", res.conflicts);
        if run >= 5 {
            times_ms.push(ms);
        }
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    println!(
        "merge_trees (100,000 files, 100 changes/side, 20 runs): min={:.2}ms median={:.2}ms p95={:.2}ms max={:.2}ms",
        times_ms[0],
        times_ms[times_ms.len() / 2],
        times_ms[(times_ms.len() * 95 / 100).min(times_ms.len() - 1)],
        times_ms[times_ms.len() - 1]
    );
}
