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

/// Whatever is larger is data.
pub const MAX_TEXT: usize = 4 << 20;

/// Whether something can be compared and merged by lines.
pub fn is_text(data: &[u8]) -> bool {
    data.len() <= MAX_TEXT && !data[..data.len().min(8000)].contains(&0)
}

/// The picture or clip that this really is, whatever its name says.
pub fn media(data: &[u8]) -> Option<&'static str> {
    Some(match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "video/mp4",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => "video/webm",
        _ => return None,
    })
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
    differ.walk(0..a.len(), 0..b.len(), DEEPEST);
    differ.same(a.len(), b.len(), 0);
    let shift = |r: Range<usize>| r.start + head..r.end + head;
    compact_hunks(orig_a, orig_b, differ.hunks.into_iter().map(|h| Hunk { a: shift(h.a), b: shift(h.b) }).collect())
}

/// Shifts pure insertions and deletions to a canonical rightmost position within their identical-line
/// window across the full file, merging hunks that meet. Without this, an unrelated edit earlier in
/// the file changes whether `head` or `tail` eats shared closing braces or blank lines, putting
/// identical edits at different lines (causing silent duplication!) or sliding an insertion across a
/// closing brace into another function.
fn compact_hunks<T: Eq>(a: &[T], b: &[T], hunks: Vec<Hunk>) -> Vec<Hunk> {
    let mut out = Vec::with_capacity(hunks.len());
    let mut rest = hunks.into_iter().peekable();
    while let Some(mut h) = rest.next() {
        loop {
            // It stops where another line comes, or at the next one, and then they are one.
            let end = rest.peek().map_or(a.len(), |next| next.a.start);
            let moves = |h: &Hunk| h.a.end < end && match (h.a.is_empty(), h.b.is_empty()) {
                (true, false) => b[h.b.start] == a[h.a.end],
                (false, true) => a[h.a.start] == a[h.a.end],
                _ => false,
            };
            while moves(&h) {
                h = Hunk { a: h.a.start + 1..h.a.end + 1, b: h.b.start + 1..h.b.end + 1 };
            }
            let Some(next) = rest.next_if(|next| h.a.end >= next.a.start) else { break };
            (h.a.end, h.b.end) = (h.a.end.max(next.a.end), h.b.end.max(next.b.end));
        }
        out.push(h);
    }
    out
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

/// How often a range between two anchors is searched for more of them. A text can be written so that every
/// range has just one, and a stack that is full ends the whole process.
const DEEPEST: usize = 50;

impl Differ<'_> {
    /// Notes that `len` lines from here on are the same. Comes in order.
    fn same(&mut self, a: usize, b: usize, len: usize) {
        if a > self.at.0 || b > self.at.1 {
            self.hunks.push(Hunk { a: self.at.0..a, b: self.at.1..b });
        }
        self.at = (a + len, b + len);
    }

    fn walk(&mut self, a: Range<usize>, b: Range<usize>, deeper: usize) {
        let head = self.a[a.clone()].iter().zip(&self.b[b.clone()]).take_while(|(x, y)| x == y).count();
        if head > 0 {
            self.same(a.start, b.start, head);
        }
        let (a, b) = (a.start + head..a.end, b.start + head..b.end);
        let tail = self.a[a.clone()].iter().rev().zip(self.b[b.clone()].iter().rev()).take_while(|(x, y)| x == y).count();
        let (a, b) = (a.start..a.end - tail, b.start..b.end - tail);
        if !a.is_empty() && !b.is_empty() {
            let anchors = if deeper > 0 { self.anchors(a.clone(), b.clone()) } else { vec![] };
            if anchors.is_empty() {
                for (x, y) in self.myers(a.clone(), b.clone()) {
                    self.same(x, y, 1);
                }
            } else {
                let (mut from_a, mut from_b) = (a.start, b.start);
                for (x, y) in anchors.into_iter().chain([(a.end, b.end)]) {
                    self.walk(from_a..x, from_b..y, deeper - 1);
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
    fn a_text_with_one_anchor_inside_the_other_fits_on_a_small_stack() {
        let stairs = |last: &str| (1..=2000).rev().map(|k| format!("{}\n{k}\n{last}\n", k - 1)).collect::<String>() + last;
        let (a, b) = (stairs("a"), stairs("b"));
        let small = std::thread::Builder::new().stack_size(256 << 10);
        let took = small.spawn(move || (check(a.as_bytes(), b.as_bytes()), crate::time::worked()).1).unwrap().join().unwrap();
        assert!(took.as_secs() < 20, "{took:?}");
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
}
