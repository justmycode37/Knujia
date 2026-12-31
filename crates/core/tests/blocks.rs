//! Two people work in one file of functions that look alike: the same `return`, the same braces, the
//! same blank lines. Only the first line of each function is there once. So it's known for every
//! function what has to become of it, and a merge that says nothing has to say exactly that.

use knujia_core::merge::{Labels, merge_text};
use std::collections::BTreeMap;

/// The number of a function, and the lines in it.
type Functions = Vec<(usize, Vec<String>)>;

const COMMON: [&str; 7] = ["  log();\n", "  return 1;\n", "  if a {\n", "  }\n", "\n", "  x += 1;\n", "  check(x);\n"];

fn lines(next: &mut impl FnMut(usize) -> usize, max: usize) -> Vec<String> {
    (0..next(max)).map(|_| if next(5) == 0 { format!("  own {};\n", next(1000)) } else { COMMON[next(COMMON.len())].into() }).collect()
}

fn work(next: &mut impl FnMut(usize) -> usize, all: &mut Functions, new: usize) {
    for i in 0..1 + next(3) {
        let at = next(all.len() + 1);
        match next(6) {
            0 => {
                let body = if next(2) == 0 && at < all.len() { all[at].1.clone() } else { lines(next, 7) };
                all.insert(at, (new + i, body));
            }
            1 if at < all.len() => drop(all.remove(at)),
            2 if at < all.len() => {
                let one = all.remove(at);
                all.insert(next(all.len() + 1), one);
            }
            _ if at < all.len() => {
                let body = &mut all[at].1;
                let from = next(body.len() + 1);
                let to = (from + next(3)).min(body.len());
                body.splice(from..to, lines(next, 4));
            }
            _ => {}
        }
    }
}

fn text(all: &Functions) -> String {
    all.iter().map(|(name, body)| format!("fn f{name}() {{\n{}}}\n\n", body.concat())).collect()
}

/// What stands between the first line of each function and the next one. Nothing is before the first.
fn read(text: &str) -> Option<BTreeMap<usize, String>> {
    let mut all = BTreeMap::new();
    let mut now = None;
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix("fn f").and_then(|line| line.split('(').next()?.parse().ok()) {
            now = Some(name);
            all.insert(name, String::new()).is_none().then_some(())?;
        } else {
            all.get_mut(&now?)?.push_str(line);
        }
    }
    Some(all)
}

fn wrong(seed: u64) -> Option<String> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut next = |max: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % max
    };
    let base: Functions = (0..1 + next(7)).map(|name| (name, lines(&mut next, 8))).collect();
    let (mut yours, mut trunk) = (base.clone(), base.clone());
    work(&mut next, &mut yours, 100);
    work(&mut next, &mut trunk, 200);
    let [base, yours, trunk] = [base, yours, trunk].map(|all| text(&all));
    let merged = merge_text(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &Labels::default());
    if !merged.regions.is_empty() {
        return None;
    }
    let merged = String::from_utf8(merged.text).unwrap();
    let tell = |what: String| Some(format!("seed {seed}: {what}\n=== base\n{base}=== yours\n{yours}=== trunk\n{trunk}=== merged\n{merged}"));
    let [b_all, y_all, t_all] = [&base, &yours, &trunk].map(|text| read(text).unwrap());
    let Some(m_all) = read(&merged) else { return tell("a function is there twice".into()) };
    let mut names: Vec<_> = b_all.keys().chain(y_all.keys()).chain(t_all.keys()).chain(m_all.keys()).collect();
    names.dedup();
    // Blank lines are nobody's work.
    let says = |text: &str| text.lines().filter(|line| !line.is_empty()).map(String::from).collect::<Vec<_>>();
    names.into_iter().find_map(|name| {
        let [b, y, t, m] = [&b_all, &y_all, &t_all, &m_all].map(|all| all.get(name).map(|body| says(body)));
        // One side may have given an old one this name, and the other changed that.
        let renamed = |here: &BTreeMap<_, String>, there: &BTreeMap<_, String>| b.is_none() && b_all.keys().any(|old| !here.contains_key(old) && there.get(old) != b_all.get(old));
        let both = [&y_all, &t_all].iter().all(|all| all.contains_key(name) && all.get(name) != b_all.get(name));
        let right = if both {
            // Both edits are in it, and which lines those are nobody knows for sure.
            true
        } else if t == b {
            m == y || renamed(&y_all, &t_all)
        } else if y == b {
            m == t || renamed(&t_all, &y_all)
        } else if let (Some(b), Some(now), gone) = (&b, y.as_ref().xor(t.as_ref()), if y.is_none() { &y_all } else { &t_all }) {
            // Somebody has to hear that it's gone, unless it may have another name now, or nothing is lost.
            gone.keys().any(|name| !b_all.contains_key(name)) || now.iter().all(|line| b.contains(line))
        } else {
            m.is_none()
        };
        if right { None } else { tell(format!("f{name} is wrong")) }
    })
}

/// `SEEDS=1000000 cargo test -p knujia-core --release --test blocks` tries more.
#[test]
fn a_clean_merge_has_every_edit_in_the_function_it_was_made_in() {
    let seeds = std::env::var("SEEDS").map_or(4000, |seeds| seeds.parse().unwrap());
    let all: Vec<String> = (1..seeds).filter_map(wrong).collect();
    assert!(all.is_empty(), "{} of {seeds} went wrong, the shortest:\n{}", all.len(), all.iter().min_by_key(|one| one.len()).unwrap());
}
