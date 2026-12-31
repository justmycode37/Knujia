//! Random edits of real files. What two versions of the merger make of them is compared with `diff`:
//! `bench-merges edits <corpus_dir> <from> <count>` prints a line per seed, and one seed alone all of it.

use super::{Case, merge};
use rayon::prelude::*;
use std::hash::{DefaultHasher, Hash, Hasher};

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
}

/// One edit close to a line, as both sides have to meet for anything to happen.
fn edit(text: &mut Vec<String>, near: usize, r: &mut Random) {
    let at = (near + r.below(7)).saturating_sub(3).min(text.len().saturating_sub(1));
    let to = (at + 1 + r.below(5)).min(text.len());
    let elsewhere = r.below(text.len() + 1);
    let word = text.get(at).and_then(|line| line.split(|c: char| !c.is_alphanumeric()).max_by_key(|word| word.len())).unwrap_or("").to_string();
    match r.below(8) {
        0 => drop(text.drain(at..to)),
        1 => {
            let block: Vec<_> = text.drain(at..to).collect();
            let elsewhere = elsewhere.min(text.len());
            drop(text.splice(elsewhere..elsewhere, block));
        }
        2 => drop(text.splice(elsewhere..elsewhere, text[at..to].to_vec())),
        3 => drop(text.splice(at..at, text[elsewhere..(elsewhere + to - at).min(text.len())].to_vec())),
        4 if !word.is_empty() => text.iter_mut().for_each(|line| *line = line.replace(&word, "renamed")),
        5 if !word.is_empty() => text.insert(at, text[at].replace(&word, ["added", "another"][r.below(2)])),
        6 if !word.is_empty() => text[at] = text[at].replacen(&word, ["one", "two"][r.below(2)], 1),
        _ if at < to => text[at].push_str([" /* x */", ", more", " {", " }", "(a)", " // why"][r.below(6)]),
        _ => {}
    }
}

pub fn run(cases: &[Case], blobs: &[u8], from: u64, count: u64) {
    let lines: Vec<String> = (from..from + count).into_par_iter().map(|seed| {
        let r = &mut Random(seed);
        let case = &cases[r.below(cases.len())];
        let file = String::from_utf8_lossy(&blobs[case.human.offset as usize..][..case.human.len as usize]);
        let start = r.below(file.lines().count());
        let base: Vec<String> = file.lines().skip_while(|line| !line.is_empty()).skip(start).take(20 + r.below(100)).map(str::to_string).collect();
        let near = r.below(base.len());
        let [mut yours, mut trunk] = [base.clone(), base.clone()];
        for side in [&mut yours, &mut trunk] {
            (0..1 + r.below(2)).for_each(|_| edit(side, near, r));
        }
        let [base, yours, trunk] = [base, yours, trunk].map(|text| text.join("\n") + "\n");
        let (conflict, merged, _) = merge(&case.path, base.as_bytes(), yours.as_bytes(), trunk.as_bytes());
        let mut hash = DefaultHasher::new();
        merged.hash(&mut hash);
        let result = if conflict { "conflict".to_string() } else { format!("{:016x}", hash.finish()) };
        if count > 1 { format!("{seed} {} {result}", case.path) } else { format!("=== base\n{base}=== yours\n{yours}=== trunk\n{trunk}=== {result}\n{}", String::from_utf8_lossy(&merged)) }
    }).collect();
    println!("{}", lines.join("\n"));
}
