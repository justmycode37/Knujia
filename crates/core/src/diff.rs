//! Line diffs. Lines that appear exactly once on both sides anchor the match, which keeps
//! functions whole (a patience diff). Myers' algorithm handles whatever has no anchor.

use std::collections::HashMap;
use std::ops::Range;

/// Lines `a` of the old file became lines `b` of the new one. Either can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub a: Range<usize>,
    pub b: Range<usize>,
}

/// Splits a text into lines that keep their line breaks, so joining them gives the text back.
pub fn lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|c| *c == b'\n').collect()
}

const MAX_TEXT: usize = 4 << 20;

/// Whether something can be compared and merged by lines.
pub fn is_text(data: &[u8]) -> bool {
    data.len() <= MAX_TEXT && !data[..data.len().min(8000)].contains(&0)
}

/// How the lines of `a` became the lines of `b`.
pub fn hunks<T: Eq + std::hash::Hash + Copy>(a: &[T], b: &[T]) -> Vec<Hunk> {
    let (orig_a, orig_b) = (a, b);
    // Most files differ in a few places, so there is no need to look at the rest twice.
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[head..], &b[head..]);
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);
    let mut ids = HashMap::with_capacity(a.len());
    let mut number = |lines: &[T]| -> Vec<u32> {
        lines.iter().map(|line| { let next = ids.len() as u32; *ids.entry(*line).or_insert(next) }).collect()
    };
    let (a, b) = (number(a), number(b));
    let mut differ = Differ { a: &a, b: &b, hunks: vec![], at: (0, 0) };
    differ.walk(0..a.len(), 0..b.len());
    differ.same(a.len(), b.len(), 0);
    let shift = |r: Range<usize>| r.start + head..r.end + head;
    let mut out: Vec<Hunk> = differ.hunks.into_iter().map(|h| Hunk { a: shift(h.a), b: shift(h.b) }).collect();
    compact_hunks(orig_a, orig_b, &mut out);
    out
}

/// Shifts pure insertions and deletions to a canonical rightmost position within their identical-line
/// window across the full file, merging hunks that meet. Without this, an unrelated edit earlier in
/// the file changes whether `head` or `tail` eats shared closing braces or blank lines, putting
/// identical edits at different lines (causing silent duplication!) or sliding an insertion across a
/// closing brace into another function.
fn compact_hunks<T: Eq>(a: &[T], b: &[T], hunks: &mut Vec<Hunk>) {
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < hunks.len() {
            let next_a = hunks.get(i + 1).map_or(a.len(), |h| h.a.start);
            let h = &mut hunks[i];
            if h.a.is_empty() && !h.b.is_empty() {
                while h.a.end < next_a && b[h.b.start] == a[h.a.end] {
                    h.a.start += 1;
                    h.a.end += 1;
                    h.b.start += 1;
                    h.b.end += 1;
                    changed = true;
                }
            } else if h.b.is_empty() && !h.a.is_empty() {
                while h.a.end < next_a && a[h.a.start] == a[h.a.end] {
                    h.a.start += 1;
                    h.a.end += 1;
                    h.b.start += 1;
                    h.b.end += 1;
                    changed = true;
                }
            }
            if i + 1 < hunks.len() && hunks[i].a.end >= hunks[i + 1].a.start {
                let next = hunks.remove(i + 1);
                hunks[i].a.end = hunks[i].a.end.max(next.a.end);
                hunks[i].b.end = hunks[i].b.end.max(next.b.end);
                changed = true;
            } else {
                i += 1;
            }
        }
    }
}

struct Differ<'a> {
    a: &'a [u32],
    b: &'a [u32],
    hunks: Vec<Hunk>,
    /// Everything before this is settled.
    at: (usize, usize),
}

/// Past this many edits Myers gives up, and the range counts as replaced.
const MAX_EDITS: usize = 1500;

impl Differ<'_> {
    /// Notes that `len` lines from here on are the same. Comes in order.
    fn same(&mut self, a: usize, b: usize, len: usize) {
        if a > self.at.0 || b > self.at.1 {
            self.hunks.push(Hunk { a: self.at.0..a, b: self.at.1..b });
        }
        self.at = (a + len, b + len);
    }

    fn walk(&mut self, a: Range<usize>, b: Range<usize>) {
        let head = self.a[a.clone()].iter().zip(&self.b[b.clone()]).take_while(|(x, y)| x == y).count();
        if head > 0 {
            self.same(a.start, b.start, head);
        }
        let (a, b) = (a.start + head..a.end, b.start + head..b.end);
        let tail = self.a[a.clone()].iter().rev().zip(self.b[b.clone()].iter().rev()).take_while(|(x, y)| x == y).count();
        let (a, b) = (a.start..a.end - tail, b.start..b.end - tail);
        if !a.is_empty() && !b.is_empty() {
            let anchors = self.anchors(a.clone(), b.clone());
            if anchors.is_empty() {
                for (x, y) in self.myers(a.clone(), b.clone()) {
                    self.same(x, y, 1);
                }
            } else {
                let (mut from_a, mut from_b) = (a.start, b.start);
                for (x, y) in anchors.into_iter().chain([(a.end, b.end)]) {
                    self.walk(from_a..x, from_b..y);
                    if x < a.end {
                        self.same(x, y, 1);
                    }
                    (from_a, from_b) = (x + 1, y + 1);
                }
            }
        }
        if tail > 0 {
            self.same(a.end, b.end, tail);
        }
    }

    /// The longest run of lines, in the same order on both sides, that appear exactly once on each.
    fn anchors(&self, a: Range<usize>, b: Range<usize>) -> Vec<(usize, usize)> {
        #[derive(Default)]
        struct Seen {
            a: usize,
            b: usize,
            in_a: u32,
            in_b: u32,
        }
        let mut seen: HashMap<u32, Seen> = HashMap::with_capacity(a.len());
        for i in a {
            let s = seen.entry(self.a[i]).or_default();
            (s.a, s.in_a) = (i, s.in_a + 1);
        }
        for i in b {
            if let Some(s) = seen.get_mut(&self.b[i]) {
                (s.b, s.in_b) = (i, s.in_b + 1);
            }
        }
        let mut pairs: Vec<(usize, usize)> = seen.values().filter(|s| s.in_a == 1 && s.in_b == 1).map(|s| (s.a, s.b)).collect();
        pairs.sort_unstable();
        // The longest run in which the second numbers grow, too: `ends[n]` is the pair with the
        // smallest second number that a run of n + 1 pairs can end with.
        let mut ends: Vec<usize> = vec![];
        let mut before = vec![usize::MAX; pairs.len()];
        for (i, pair) in pairs.iter().enumerate() {
            let len = ends.partition_point(|e| pairs[*e].1 < pair.1);
            if len > 0 {
                before[i] = ends[len - 1];
            }
            if len == ends.len() { ends.push(i) } else { ends[len] = i }
        }
        let mut out = vec![];
        let mut i = ends.last().copied().unwrap_or(usize::MAX);
        while i != usize::MAX {
            out.push(pairs[i]);
            i = before[i];
        }
        out.reverse();
        out
    }

    /// The matching lines of a shortest edit script, or none if the ranges are too different.
    fn myers(&self, a: Range<usize>, b: Range<usize>) -> Vec<(usize, usize)> {
        let (x_len, y_len) = (a.len() as isize, b.len() as isize);
        let max = (a.len() + b.len()).min(MAX_EDITS) as isize;
        // `far[k]` is how far down the old side the diagonal `k` has come. Each step looks at its
        // neighbours, so what it was before the step is kept to find the way back.
        let mid = max + 1;
        let mut far = vec![0i32; 2 * max as usize + 3];
        let mut trace: Vec<Vec<i32>> = vec![];
        for d in 0..=max {
            trace.push(far[(mid - d - 1) as usize..=(mid + d + 1) as usize].to_vec());
            for k in (-d..=d).step_by(2) {
                let at = |k: isize| far[(mid + k) as usize] as isize;
                let down = k == -d || (k != d && at(k - 1) < at(k + 1));
                let mut x = if down { at(k + 1) } else { at(k - 1) + 1 };
                while x < x_len && x - k < y_len && self.a[a.start + x as usize] == self.b[b.start + (x - k) as usize] {
                    x += 1;
                }
                far[(mid + k) as usize] = x as i32;
                if x >= x_len && x - k >= y_len {
                    return way_back(&trace, x, x - k).into_iter().map(|(x, y)| (a.start + x, b.start + y)).collect();
                }
            }
        }
        vec![]
    }
}

fn way_back(trace: &[Vec<i32>], mut x: isize, mut y: isize) -> Vec<(usize, usize)> {
    let mut out = vec![];
    for (d, far) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let k = x - y;
        let at = |k: isize| far[(k + d + 1) as usize] as isize;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let (from_x, from_y) = match (d, down) {
            (0, _) => (0, 0),
            (_, true) => (at(k + 1), at(k + 1) - k - 1),
            (_, false) => (at(k - 1), at(k - 1) - k + 1),
        };
        while x > from_x && y > from_y {
            (x, y) = (x - 1, y - 1);
            out.push((x as usize, y as usize));
        }
        (x, y) = (from_x, from_y);
    }
    out.reverse();
    out
}

/// The hunks of a unified diff, without a file header. Empty when nothing changed.
pub fn unified(before: &[u8], after: &[u8], context: usize) -> String {
    let (a, b) = (lines(before), lines(after));
    let mut groups: Vec<Vec<Hunk>> = vec![];
    for hunk in hunks(&a, &b) {
        match groups.last_mut() {
            Some(group) if hunk.a.start - group[group.len() - 1].a.end <= 2 * context => group.push(hunk),
            _ => groups.push(vec![hunk]),
        }
    }
    let mut out = String::new();
    let mut write = |sign: &str, line: &[u8]| {
        out.push_str(sign);
        out.push_str(&String::from_utf8_lossy(line));
        if !line.ends_with(b"\n") {
            out.push_str("\n\\ No newline at end of file\n");
        }
    };
    for group in groups {
        let (first, last) = (&group[0], &group[group.len() - 1]);
        let from = first.a.start.saturating_sub(context);
        let to = (last.a.end + context).min(a.len());
        let range = |start: usize, len: usize| match len {
            1 => format!("{}", start + 1),
            0 => format!("{start},0"),
            _ => format!("{},{len}", start + 1),
        };
        let (b_from, b_to) = (first.b.start - (first.a.start - from), last.b.end + (to - last.a.end));
        write("", format!("@@ -{} +{} @@\n", range(from, to - from), range(b_from, b_to - b_from)).as_bytes());
        let mut at = from;
        for hunk in &group {
            a[at..hunk.a.start].iter().for_each(|line| write(" ", line));
            a[hunk.a.clone()].iter().for_each(|line| write("-", line));
            b[hunk.b.clone()].iter().for_each(|line| write("+", line));
            at = hunk.a.end;
        }
        a[at..to].iter().for_each(|line| write(" ", line));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Small random numbers, the same in every run.
    pub fn random(seed: u64) -> impl FnMut(usize) -> usize {
        let mut state = seed.wrapping_mul(0x9e3779b97f4a7c15) | 1;
        move |max| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % max
        }
    }

    fn check(a: &[u8], b: &[u8]) -> Vec<Hunk> {
        let (a, b) = (lines(a), lines(b));
        let list = hunks(&a, &b);
        let (mut x, mut y) = (0, 0);
        for h in list.iter().chain([&Hunk { a: a.len()..a.len(), b: b.len()..b.len() }]) {
            assert_eq!(a[x..h.a.start], b[y..h.b.start], "what is between two hunks is the same");
            (x, y) = (h.a.end, h.b.end);
        }
        list
    }

    #[test]
    fn hunks_turn_one_text_into_the_other() {
        for seed in 0..3000 {
            let mut next = random(seed + 1);
            let kinds = 1 + next(8);
            let mut text = |max: usize| -> Vec<u8> { (0..next(max)).flat_map(|_| [b'a' + next(kinds) as u8, b'\n']).collect() };
            let (a, b) = (text(30), text(30));
            check(&a, &b);
        }
    }

    #[test]
    fn functions_stay_whole() {
        let a = b"fn a() {\n  1\n}\n\nfn c() {\n  3\n}\n";
        let b = b"fn a() {\n  1\n}\n\nfn b() {\n  2\n}\n\nfn c() {\n  3\n}\n";
        assert_eq!(check(a, b), [Hunk { a: 4..4, b: 4..8 }]);
    }

    #[test]
    fn identical_insertions_stay_canonical_regardless_of_earlier_edits() {
        let base = b"hdr1\nhdr2\nfn a() {\n  1\n}\n\nfn c() {\n  3\n}\n";
        // Only inserts fn b() after fn a().
        let p1 = b"hdr1\nhdr2\nfn a() {\n  1\n}\n\nfn b() {\n  2\n}\n\nfn c() {\n  3\n}\n";
        // Also edits hdr1 earlier in the file AND inserts the exact same fn b().
        let p2 = b"hdr1\nhdr2_new\nfn a() {\n  1\n}\n\nfn b() {\n  2\n}\n\nfn c() {\n  3\n}\n";
        let h1 = check(base, p1);
        let h2 = check(base, p2);
        assert_eq!(h1.last().unwrap().a, h2.last().unwrap().a, "hunk position must not shift across closing braces");
    }

    #[test]
    fn long_files_are_no_problem() {
        let a: Vec<u8> = (0..200_000).flat_map(|i| format!("line {i}\n").into_bytes()).collect();
        let b: Vec<u8> = (0..200_000).flat_map(|i| format!("line {}\n", if i % 1000 == 7 { i * 3 } else { i }).into_bytes()).collect();
        assert_eq!(check(&a, &b).len(), 200);
        let same: Vec<u8> = b"x\n".repeat(200_000);
        check(&same, &[&same[..100_000], b"y\n", &same].concat());
        check(&a, &same);
    }

    #[test]
    fn a_unified_diff_reads_as_usual() {
        assert_eq!(unified(b"a\nb\nc\n", b"a\nB\nc", 1), "@@ -1,3 +1,3 @@\n a\n-b\n-c\n+B\n+c\n\\ No newline at end of file\n");
        assert_eq!(unified(b"", b"a\n", 3), "@@ -0,0 +1 @@\n+a\n");
        assert_eq!(unified(b"a\n", b"a\n", 3), "");
        let text = |n: usize| (0..40).map(|i| format!("{}\n", if i == n || i == n + 20 { 100 + i } else { i })).collect::<String>();
        assert_eq!(unified(text(99).as_bytes(), text(5).as_bytes(), 3).matches("@@ -").count(), 2);
    }
}
