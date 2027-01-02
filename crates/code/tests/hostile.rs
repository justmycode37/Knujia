//! Text can be anything. Nothing here may panic, hang or take long.

use knujia_code::{Meaning, breaks, changes, outline, uses};
use knujia_core::merge::Syntax;
use std::fs;

fn samples() -> Vec<(String, Vec<u8>)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");
    let mut list: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), fs::read(&p).unwrap())).collect();
    list.sort();
    list
}

fn random(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    move |max| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % max
    }
}

fn everything(path: &str, a: &[u8], b: &[u8]) {
    let lines = b.split(|c| *c == b'\n').count().max(1);
    for s in outline(path, b) {
        assert!(*s.lines.start() >= 1 && s.lines.start() <= s.lines.end() && *s.lines.end() <= lines, "{path}: {s:?} of {lines}");
    }
    for c in changes(&outline(path, a), &outline(path, b)) {
        assert!(!c.to_string().is_empty());
    }
    assert!(uses(path, b).iter().all(|u| u.line >= 1 && u.line <= lines));
    assert!(!breaks(path, b, b));
    Meaning.merge(path, a, b, a);
}

/// `KNUJIA_ROUNDS=2000 cargo test --release` tries more.
fn rounds(usual: u64) -> u64 {
    std::env::var("KNUJIA_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(usual)
}

#[test]
fn damaged_files_are_no_problem() {
    const NASTY: &[&[u8]] = &[b"{", b"}", b"(", b")", b"\"", b"'", b"`", b"/*", b"*/", b"//", b"#", b"\n", b"\n\n", b"\t", b"    ", b"\xff\xfe", b"\0", b"\\", b"<<EOF\n", b"\"\"\"", b"${", b"<", b">", b"@", b"|", b":", b"---\n", b"\r\n", "é😀\u{202e}".as_bytes(), b"R\"x("];
    for (path, text) in samples() {
        for seed in 1..rounds(3) {
            let mut next = random(seed);
            let mut edit = |text: &[u8]| {
                let mut out = text.to_vec();
                for _ in 0..1 + next(5) {
                    let at = next(out.len() + 1);
                    let end = at + next((out.len() - at).min(30) + 1);
                    out.splice(at..end, NASTY[next(NASTY.len())].iter().copied());
                }
                out
            };
            let (a, b) = (edit(&text), edit(&text));
            everything(&path, &a, &b);
            Meaning.merge(&path, &text, &a, &b);
        }
    }
}

#[test]
fn endless_repetition_is_given_up() {
    let size = if rounds(1) > 1 { 1 << 18 } else { 800 };
    let mut slow = vec![];
    for (path, _) in samples() {
        for piece in ["(", "{", "[", "<", "\"", "'", "/*", "a.", "a(", "- ", "a: ", "if x {\n", "#", "\n", " ", "\\", "`${", "=", "\"\"\"", "x\n  ", "<a>", "a,", "é"] {
            let text = piece.repeat(size / piece.len());
            // The time of this thread, as the computer may be busy with something else.
            let now = || rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
            let start = now();
            outline(&path, text.as_bytes());
            let took = (now() - start).tv_nsec / 1_000_000 + (now() - start).tv_sec * 1000;
            if took > 300 + size as i64 / 200 {
                slow.push((path.clone(), piece, took));
            }
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}

#[test]
fn long_names_inside_of_each_other_take_no_more_room_than_their_text() {
    let around = |i: usize| format!("mod {}{i} {{", "m".repeat(180));
    let text = format!("{}{}{}", (0..20).map(around).collect::<String>(), (0..500).map(|i| format!("fn k{i}(){{}}")).collect::<String>(), "}".repeat(20));
    let file = knujia_code::read("a.rs", text.as_bytes());
    assert_eq!(file.outline.len(), 520);
    assert!(file.outline.iter().all(|s| s.name.len() < 700) && file.size() < 60 * text.len(), "{}", file.size());
    assert!(file.outline[519].name.ends_with("::k499"));
}

#[test]
fn trailing_delimiters_in_a_signature_are_stripped() {
    let yaml = format!("a: {}\n", ":".repeat(50_000));
    let now = || rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    let start = now();
    let symbols = outline("a.yaml", yaml.as_bytes());
    let took_ms = (now() - start).tv_sec * 1000 + (now() - start).tv_nsec / 1_000_000;
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "a");
    assert_eq!(symbols[0].signature, "a");
    assert!(took_ms < 250, "50k trailing delimiters took too long ({took_ms}ms)");
}

#[test]
#[ignore]
fn perf_bench_code_outline_meaning() {
    use knujia_code::{forget, read};
    use knujia_core::merge::{Labels, merge_text};
    use std::time::Instant;

    fn median_us(runs: usize, mut setup: impl FnMut(), mut f: impl FnMut()) -> u128 {
        let mut times = Vec::with_capacity(runs);
        for _ in 0..runs {
            setup();
            let t0 = Instant::now();
            f();
            times.push(t0.elapsed().as_micros());
        }
        times.sort_unstable();
        times[times.len() / 2]
    }

    fn report(name: &str, us: u128) {
        let ms = us as f64 / 1000.0;
        println!("{name:<48} {ms:>10.3} ms ({us} us)");
    }

    // 1. 50 KB hostile trailing-delimiter YAML file.
    let hostile_yaml = format!("a: {}\n", ":".repeat(50_000));
    let out = outline("a.yaml", hostile_yaml.as_bytes());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].signature, "a");

    // 2a. ~500 KB Cargo.toml with large tables (fits in READ cache so warm measures outline+uses).
    let mut big_toml = String::with_capacity(520_000);
    big_toml.push_str("[package]\nname = \"big\"\nversion = \"0.1.0\"\n\n[dependencies]\n");
    for i in 0..5_200 {
        big_toml.push_str(&format!(
            "crate_dep_{i:04} = \"1.2.{}_long_version_and_metadata_description_padding_0123456789_0123456789_0123456789\"\n",
            i % 100
        ));
    }
    assert!(big_toml.len() > 480_000 && big_toml.len() < knujia_code::MAX_TEXT, "len={}", big_toml.len());
    let toml_file = read("Cargo.toml", big_toml.as_bytes());
    assert!(!toml_file.outline.is_empty());

    // 2b. ~500 KB Rust file with huge const data table.
    let mut big_const_rs = String::with_capacity(520_000);
    big_const_rs.push_str("pub const BIG_TABLE: &[&str] = &[\n");
    for i in 0..5_600 {
        big_const_rs.push_str(&format!("    \"row_{i:05}_abcdefghijklmnopqrstuvwxyz_0123456789_abcdefghijklmnopqrstuvwxyz_0123456789\",\n"));
    }
    big_const_rs.push_str("];\npub fn use_table(i: usize) -> &'static str { BIG_TABLE[i] }\n");
    assert!(big_const_rs.len() > 480_000 && big_const_rs.len() < knujia_code::MAX_TEXT, "len={}", big_const_rs.len());
    let const_file = read("big.rs", big_const_rs.as_bytes());
    assert_eq!(const_file.outline.len(), 2);

    // 3a. ~2,500-line Rust file with 200 functions, structs, impls, imports.
    let mut big_rs = String::with_capacity(120_000);
    for i in 0..20 {
        big_rs.push_str(&format!("use crate::mod_{i:02}::Item{i:02};\n"));
    }
    big_rs.push('\n');
    for i in 0..200 {
        big_rs.push_str(&format!(
            "/// Function {i}.\npub fn func_{i:03}(a: usize, b: usize) -> usize {{\n    let x = a.wrapping_add({i});\n    let y = b.wrapping_mul({});\n    let z = x ^ y;\n    if z > {i} {{\n        helper_base(z, a)\n    }} else {{\n        let w = z.wrapping_add(1);\n        helper_base(w, b)\n    }}\n}}\n\n",
            i + 3
        ));
    }
    big_rs.push_str("fn helper_base(a: usize, b: usize) -> usize {\n    a.wrapping_add(b)\n}\n\n");
    let helper_del = "fn helper_unused(a: usize) -> usize {\n    let x = a + 1;\n    x * 2\n}\n";
    big_rs.push_str(helper_del);
    assert!(big_rs.lines().count() >= 2_400);

    // 3a-del: yours deletes helper_unused; trunk edits func_150.
    let rs_del_yours = big_rs.replace(helper_del, "");
    let rs_del_trunk = big_rs.replace("let z = x ^ y;\n    if z > 150", "let z = (x ^ y) + 7;\n    if z > 150");
    let rs_del_line_merged = merge_text(big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes(), &Labels::default());
    assert!(rs_del_line_merged.regions.is_empty());
    assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()], &rs_del_line_merged.text, false));
    assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()).is_some());

    // 3a-sig: yours changes func_010 signature; trunk edits func_150 (and collides at end for merge).
    let rs_sig_yours = big_rs.replace("pub fn func_010(a: usize, b: usize) -> usize", "pub fn func_010(a: usize, b: usize, extra: bool) -> usize");
    let rs_sig_trunk = rs_del_trunk.clone();
    let rs_sig_line_merged = merge_text(big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes(), &Labels::default());
    assert!(rs_sig_line_merged.regions.is_empty());
    assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()], &rs_sig_line_merged.text, true));
    assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()).is_some());

    // 3b. ~200 KB nested JSON file (array of ~420 large nested objects) where both sides append.
    let mut json_base = String::with_capacity(220_000);
    json_base.push_str("{\n  \"entries\": [\n");
    for i in 0..420 {
        let comma = if i + 1 < 420 { "," } else { "" };
        json_base.push_str(&format!(
            "    {{\"id\": {i}, \"name\": \"entry_{i:04}\", \"tags\": [\"alpha_{i}_padding_text\", \"beta_{i}_padding_text\", \"gamma_{i}_padding_text\"], \"meta\": {{\"owner\": \"team_{}_engineering_platform\", \"desc\": \"description_payload_for_entry_{i:04}_with_long_extra_padding_bytes_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789\", \"active\": true}}}}{comma}\n",
            i % 10
        ));
    }
    json_base.push_str("  ]\n}\n");
    assert!(json_base.len() > 190_000 && json_base.len() < 240_000, "json len={}", json_base.len());
    let json_yours = json_base.replacen(
        "  ]\n}\n",
        ",\n    {\"id\": 9001, \"name\": \"entry_yours\", \"tags\": [\"y1\", \"y2\"], \"meta\": {\"owner\": \"yours\", \"desc\": \"added_by_yours_with_long_description_padding_bytes_exceeding_128_bytes\", \"active\": true}}\n  ]\n}\n",
        1,
    ).replace("active\": true}}\n,\n", "active\": true}},\n");
    let json_trunk = json_base.replacen(
        "  ]\n}\n",
        ",\n    {\"id\": 9002, \"name\": \"entry_trunk\", \"tags\": [\"t1\", \"t2\"], \"meta\": {\"owner\": \"trunk\", \"desc\": \"added_by_trunk_with_long_description_padding_bytes_exceeding_128_bytes\", \"active\": true}}\n  ]\n}\n",
        1,
    ).replace("active\": true}}\n,\n", "active\": true}},\n");
    assert!(Meaning.merge("data.json", json_base.as_bytes(), json_yours.as_bytes(), json_trunk.as_bytes()).is_some());

    // 3c. ~200 KB deeply nested YAML file with nested block_nodes (Role::Space) and large sequence items.
    let mut yaml_base = String::with_capacity(220_000);
    yaml_base.push_str("l0:\n  l1:\n    l2:\n      l3:\n        l4:\n          l5:\n            l6:\n              l7:\n                items:\n");
    for i in 0..420 {
        yaml_base.push_str(&format!(
            "                  - name: service_{i:04}\n                    image: registry.example.com/org/service_{i:04}:v1.2.{}\n                    notes: description_payload_for_service_{i:04}_with_long_extra_padding_bytes_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789_0123456789\n                    region: us-east-{}\n",
            i % 50,
            i % 4
        ));
    }
    assert!(yaml_base.len() > 190_000 && yaml_base.len() < 240_000, "yaml len={}", yaml_base.len());
    let yaml_yours = format!(
        "{yaml_base}                  - name: service_yours\n                    image: registry.example.com/org/yours:v1\n                    notes: added_by_yours_padding_description_to_exceed_128_bytes_0123456789_0123456789_0123456789\n                    region: us-east-1\n"
    );
    let yaml_trunk = format!(
        "{yaml_base}                  - name: service_trunk\n                    image: registry.example.com/org/trunk:v1\n                    notes: added_by_trunk_padding_description_to_exceed_128_bytes_0123456789_0123456789_0123456789\n                    region: us-east-2\n"
    );
    assert!(Meaning.merge("config.yaml", yaml_base.as_bytes(), yaml_yours.as_bytes(), yaml_trunk.as_bytes()).is_some());

    // Run benchmarks (median of 5 runs).
    let runs = 5;
    let noop = || {};
    let clear = || forget();

    println!("\n=== knujia-code performance benchmarks (median of {runs} runs) ===");

    // 1. Hostile trailing-delimiter outline
    outline("a.yaml", hostile_yaml.as_bytes());
    report("1. outline 50KB hostile trailing-delim (warm)", median_us(runs, noop, || {
        assert_eq!(outline("a.yaml", hostile_yaml.as_bytes()).len(), 1);
    }));
    report("1. outline 50KB hostile trailing-delim (cold)", median_us(runs, clear, || {
        assert_eq!(outline("a.yaml", hostile_yaml.as_bytes()).len(), 1);
    }));

    // 2a. 500 KB Cargo.toml read
    read("Cargo.toml", big_toml.as_bytes());
    report("2a. read 500KB Cargo.toml (warm)", median_us(runs, noop, || {
        assert!(!read("Cargo.toml", big_toml.as_bytes()).outline.is_empty());
    }));
    report("2a. read 500KB Cargo.toml (cold)", median_us(runs, clear, || {
        assert!(!read("Cargo.toml", big_toml.as_bytes()).outline.is_empty());
    }));

    // 2b. 500 KB Rust const table read
    read("big.rs", big_const_rs.as_bytes());
    report("2b. read 500KB Rust const table (warm)", median_us(runs, noop, || {
        assert_eq!(read("big.rs", big_const_rs.as_bytes()).outline.len(), 2);
    }));
    report("2b. read 500KB Rust const table (cold)", median_us(runs, clear, || {
        assert_eq!(read("big.rs", big_const_rs.as_bytes()).outline.len(), 2);
    }));

    // 3a-del. 2500-line Rust file: 1 helper deleted
    Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()], &rs_del_line_merged.text, false);
    report("3a. accepts 2500L Rust delete-fn (warm)", median_us(runs, noop, || {
        assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()], &rs_del_line_merged.text, false));
    }));
    report("3a. accepts 2500L Rust delete-fn (cold)", median_us(runs, clear, || {
        assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()], &rs_del_line_merged.text, false));
    }));
    Meaning.merge("big.rs", big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes());
    report("3a. merge 2500L Rust delete-fn (warm)", median_us(runs, noop, || {
        assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()).is_some());
    }));
    report("3a. merge 2500L Rust delete-fn (cold)", median_us(runs, clear, || {
        assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_del_yours.as_bytes(), rs_del_trunk.as_bytes()).is_some());
    }));

    // 3a-sig. 2500-line Rust file: 1 signature changed
    Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()], &rs_sig_line_merged.text, true);
    report("3b. accepts 2500L Rust sig-change (warm)", median_us(runs, noop, || {
        assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()], &rs_sig_line_merged.text, true));
    }));
    report("3b. accepts 2500L Rust sig-change (cold)", median_us(runs, clear, || {
        assert!(Meaning.accepts("big.rs", [big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()], &rs_sig_line_merged.text, true));
    }));
    Meaning.merge("big.rs", big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes());
    report("3b. merge 2500L Rust sig-change (warm)", median_us(runs, noop, || {
        assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()).is_some());
    }));
    report("3b. merge 2500L Rust sig-change (cold)", median_us(runs, clear, || {
        assert!(Meaning.merge("big.rs", big_rs.as_bytes(), rs_sig_yours.as_bytes(), rs_sig_trunk.as_bytes()).is_some());
    }));

    // 3c. 200 KB nested JSON merge
    Meaning.merge("data.json", json_base.as_bytes(), json_yours.as_bytes(), json_trunk.as_bytes());
    report("3c. merge 200KB nested JSON (warm)", median_us(runs, noop, || {
        assert!(Meaning.merge("data.json", json_base.as_bytes(), json_yours.as_bytes(), json_trunk.as_bytes()).is_some());
    }));
    report("3c. merge 200KB nested JSON (cold)", median_us(runs, clear, || {
        assert!(Meaning.merge("data.json", json_base.as_bytes(), json_yours.as_bytes(), json_trunk.as_bytes()).is_some());
    }));

    // 3d. 200 KB nested YAML merge
    Meaning.merge("config.yaml", yaml_base.as_bytes(), yaml_yours.as_bytes(), yaml_trunk.as_bytes());
    report("3d. merge 200KB nested YAML (warm)", median_us(runs, noop, || {
        assert!(Meaning.merge("config.yaml", yaml_base.as_bytes(), yaml_yours.as_bytes(), yaml_trunk.as_bytes()).is_some());
    }));
    report("3d. merge 200KB nested YAML (cold)", median_us(runs, clear, || {
        assert!(Meaning.merge("config.yaml", yaml_base.as_bytes(), yaml_yours.as_bytes(), yaml_trunk.as_bytes()).is_some());
    }));
}
