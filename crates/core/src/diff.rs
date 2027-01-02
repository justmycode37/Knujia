//! Line diffs. Lines that appear exactly once on both sides anchor the match, which keeps
//! functions whole (a patience diff). Myers' algorithm handles whatever has no anchor.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;

/// Lines `a` of the old file became lines `b` of the new one. Either can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub a: Range<usize>,
    pub b: Range<usize>,
}

/// Returns a mask with bit `8*k + 7` set iff byte `k` of `word` is `b'\n'`, with no cross-byte
/// borrows/carries for any byte values (including `\n\x0b`).
#[inline(always)]
fn newline_mask(word: u64) -> u64 {
    const NL: u64 = 0x0a0a_0a0a_0a0a_0a0a;
    const MASK7F: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HI: u64 = 0x8080_8080_8080_8080;
    let x = word ^ NL;
    !((x & MASK7F).wrapping_add(MASK7F) | x) & HI
}

/// Splits a text into lines that keep their line breaks, so joining them gives the text back.
pub fn lines(text: &[u8]) -> Vec<&[u8]> {
    if text.is_empty() {
        return vec![];
    }
    // Sample up to 4 KiB to pre-size the output Vec and avoid reallocations on large files.
    let sample_len = text.len().min(4096);
    let (sample_chunks, sample_rem) = text[..sample_len].as_chunks::<8>();
    let mut sample_nl = 0usize;
    for chunk in sample_chunks {
        sample_nl += newline_mask(u64::from_le_bytes(*chunk)).count_ones() as usize;
    }
    for &b in sample_rem {
        sample_nl += usize::from(b == b'\n');
    }
    let cap = if sample_len == text.len() {
        sample_nl + usize::from(text[text.len() - 1] != b'\n')
    } else {
        let est = ((sample_nl + 1) as u64).saturating_mul(text.len() as u64) / (sample_len as u64);
        let est = est as usize;
        est.saturating_add(est >> 3).saturating_add(16).min(text.len())
    };

    let mut out = Vec::with_capacity(cap);
    let (chunks, rem) = text.as_chunks::<8>();
    let mut start = 0usize;
    let mut offset = 0usize;
    for chunk in chunks {
        let mut mask = newline_mask(u64::from_le_bytes(*chunk));
        while mask != 0 {
            let nl = offset.wrapping_add((mask.trailing_zeros() >> 3) as usize);
            let next = nl.wrapping_add(1);
            out.push(&text[start..next]);
            start = next;
            mask &= mask.wrapping_sub(1);
        }
        offset = offset.wrapping_add(8);
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            let next = offset.wrapping_add(i).wrapping_add(1);
            out.push(&text[start..next]);
            start = next;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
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

/// Sentinel ID for lines that appear only in `b` and therefore can never match any line in `a`.
const NO_MATCH: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Meta {
    pos_a: u32,
    pos_b: u32,
    in_a: u32,
    in_b: u32,
}

#[derive(Clone, Copy)]
struct Slot {
    tag: u32,
    /// `0` means empty; otherwise `id + 1`.
    id_plus_1: u32,
}

/// Fast keyed 64-bit folded-multiply hasher seeded per call via `RandomState` so hostile inputs
/// cannot force hash collisions into quadratic probing.
struct FastHasher {
    acc: u64,
    k1: u64,
}

#[inline(always)]
fn mix(a: u64, b: u64) -> u64 {
    let prod = (a as u128).wrapping_mul(b as u128);
    (prod as u64) ^ ((prod >> 64) as u64)
}

#[inline(always)]
fn read_u64(b: &[u8]) -> u64 {
    match *b {
        [b0, b1, b2, b3, b4, b5, b6, b7, ..] => u64::from_ne_bytes([b0, b1, b2, b3, b4, b5, b6, b7]),
        _ => 0,
    }
}

#[inline(always)]
fn read_u32(b: &[u8]) -> u32 {
    match *b {
        [b0, b1, b2, b3, ..] => u32::from_ne_bytes([b0, b1, b2, b3]),
        _ => 0,
    }
}

impl Hasher for FastHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.acc
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let len = bytes.len();
        if len == 0 {
            return;
        }
        let s = self.acc ^ (len as u64);
        if len <= 16 {
            let (lo, hi) = if len >= 8 {
                (read_u64(bytes), read_u64(&bytes[len - 8..]))
            } else if len >= 4 {
                (read_u32(bytes) as u64, read_u32(&bytes[len - 4..]) as u64)
            } else {
                let lo = (bytes[0] as u64) | ((bytes[len >> 1] as u64) << 8) | ((bytes[len - 1] as u64) << 16);
                (lo, 0)
            };
            self.acc = mix(s ^ lo, self.k1 ^ hi);
            return;
        }
        let mut acc = s;
        let mut rest = bytes;
        while rest.len() > 16 {
            let Some((chunk, next)) = rest.split_first_chunk::<16>() else {
                break;
            };
            acc = mix(acc ^ read_u64(chunk), self.k1 ^ read_u64(&chunk[8..]));
            rest = next;
        }
        let tail = &bytes[len - 16..];
        self.acc = mix(acc ^ read_u64(tail), self.k1 ^ read_u64(&tail[8..]));
    }

    #[inline(always)]
    fn write_u8(&mut self, i: u8) {
        self.acc = mix(self.acc ^ (i as u64), self.k1);
    }

    #[inline(always)]
    fn write_u16(&mut self, i: u16) {
        self.acc = mix(self.acc ^ (i as u64), self.k1);
    }

    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.acc = mix(self.acc ^ (i as u64), self.k1);
    }

    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.acc = mix(self.acc ^ i, self.k1);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.acc = mix(self.acc ^ (i as u64), self.k1);
    }
}

fn random_keys() -> (u64, u64) {
    let state = RandomState::new();
    (state.hash_one(0u64) ^ 0xa076_1d64_78bd_642f, state.hash_one(1u64) ^ 0xe703_7ed1_a0b4_28db)
}

#[inline(always)]
fn hash_val<T: Hash>(k0: u64, k1: u64, val: &T) -> u64 {
    let mut h = FastHasher { acc: k0, k1 };
    val.hash(&mut h);
    h.finish()
}

/// Finds the unique Patience match or first Myers match when one side has a single line.
fn single_match<T: Eq>(needle: T, haystack: &[T]) -> Option<usize> {
    let first = haystack.iter().position(|x| *x == needle)?;
    if haystack.len() <= MAX_EDITS + 1 || !haystack[first + 1..].contains(&needle) {
        Some(first)
    } else {
        None
    }
}

/// How the lines of `a` became the lines of `b`.
pub fn hunks<T: Eq + Hash + Copy>(a: &[T], b: &[T]) -> Vec<Hunk> {
    let (orig_a, orig_b) = (a, b);
    // Most files differ in a few places, so there is no need to look at the rest twice.
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[head..], &b[head..]);
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);
    if a.is_empty() && b.is_empty() {
        return vec![];
    }
    if a.is_empty() || b.is_empty() || a.len() >= i32::MAX as usize || b.len() >= i32::MAX as usize {
        return compact_hunks(orig_a, orig_b, vec![Hunk { a: head..head + a.len(), b: head..head + b.len() }]);
    }
    if a.len() == 1 {
        let raw = match single_match(a[0], b) {
            Some(j) => vec![Hunk { a: head..head, b: head..head + j }, Hunk { a: head + 1..head + 1, b: head + j + 1..head + b.len() }],
            None => vec![Hunk { a: head..head + 1, b: head..head + b.len() }],
        };
        return compact_hunks(orig_a, orig_b, raw);
    }
    if b.len() == 1 {
        let raw = match single_match(b[0], a) {
            Some(i) => vec![Hunk { a: head..head + i, b: head..head }, Hunk { a: head + i + 1..head + a.len(), b: head + 1..head + 1 }],
            None => vec![Hunk { a: head..head + a.len(), b: head..head + 1 }],
        };
        return compact_hunks(orig_a, orig_b, raw);
    }

    let (k0, k1) = random_keys();
    let Some(cap) = a
        .len()
        .checked_add(a.len() >> 1)
        .and_then(|n| n.checked_add(4))
        .and_then(usize::checked_next_power_of_two)
    else {
        return compact_hunks(orig_a, orig_b, vec![Hunk { a: head..head + a.len(), b: head..head + b.len() }]);
    };
    let cap = cap.max(16);
    let mask = cap - 1;
    let mut table = vec![Slot { tag: 0, id_plus_1: 0 }; cap];
    let mut meta: Vec<Meta> = Vec::with_capacity(a.len());
    let mut a_ids: Vec<u32> = Vec::with_capacity(a.len());
    for (i, &line) in a.iter().enumerate() {
        let h = hash_val(k0, k1, &line);
        let tag = (h >> 32) as u32;
        let mut idx = (h as usize) & mask;
        let id = loop {
            let slot = table[idx];
            if slot.id_plus_1 == 0 {
                let id = meta.len() as u32;
                table[idx] = Slot { tag, id_plus_1: id.wrapping_add(1) };
                meta.push(Meta { pos_a: i as u32, pos_b: 0, in_a: 1, in_b: 0 });
                break id;
            }
            if slot.tag == tag {
                let id = slot.id_plus_1.wrapping_sub(1);
                let m = &mut meta[id as usize];
                if a[m.pos_a as usize] == line {
                    m.in_a = m.in_a.wrapping_add(1);
                    break id;
                }
            }
            idx = idx.wrapping_add(1) & mask;
        };
        a_ids.push(id);
    }

    let mut b_ids: Vec<u32> = Vec::with_capacity(b.len());
    let mut pred = 0usize;
    for (j, &line) in b.iter().enumerate() {
        if pred < a.len() && line == a[pred] {
            let id = a_ids[pred];
            let m = &mut meta[id as usize];
            m.pos_b = j as u32;
            m.in_b = m.in_b.wrapping_add(1);
            b_ids.push(id);
            pred = pred.wrapping_add(1);
            continue;
        }
        let h = hash_val(k0, k1, &line);
        let tag = (h >> 32) as u32;
        let mut idx = (h as usize) & mask;
        let id = loop {
            let slot = table[idx];
            if slot.id_plus_1 == 0 {
                break NO_MATCH;
            }
            if slot.tag == tag {
                let id = slot.id_plus_1.wrapping_sub(1);
                let m = &mut meta[id as usize];
                if a[m.pos_a as usize] == line {
                    m.pos_b = j as u32;
                    m.in_b = m.in_b.wrapping_add(1);
                    if m.in_a == 1 {
                        pred = (m.pos_a as usize).wrapping_add(1);
                    } else if pred.wrapping_add(1) < a.len() && a_ids[pred.wrapping_add(1)] == id {
                        pred = pred.wrapping_add(2);
                    }
                    break id;
                }
            }
            idx = idx.wrapping_add(1) & mask;
        };
        b_ids.push(id);
    }

    let mut differ = Differ {
        a: &a_ids,
        b: &b_ids,
        meta: &meta,
        seen: vec![],
        epoch: 0,
        myers_vf: vec![],
        myers_vb: vec![],
        myers_trace: vec![],
        myers_out: vec![],
        hunks: vec![],
        at: (0, 0),
    };
    differ.walk(0..a_ids.len(), 0..b_ids.len(), DEEPEST);
    differ.same(a_ids.len(), b_ids.len(), 0);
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

#[derive(Clone, Copy)]
struct Seen {
    epoch: u32,
    pos_b: u32,
    in_a: u32,
    in_b: u32,
}

struct Differ<'a> {
    a: &'a [u32],
    b: &'a [u32],
    meta: &'a [Meta],
    /// Flat per-ID scratch table reused across sub-range anchor searches.
    seen: Vec<Seen>,
    epoch: u32,
    /// Reusable flat scratch buffers for small-d unidirectional and large-d bidirectional Myers.
    myers_vf: Vec<i32>,
    myers_vb: Vec<i32>,
    myers_trace: Vec<i32>,
    myers_out: Vec<(usize, usize)>,
    hunks: Vec<Hunk>,
    /// Everything before this is settled.
    at: (usize, usize),
}

/// Past this many edits Myers gives up, and the range counts as replaced.
const MAX_EDITS: usize = 1500;

/// Up to this many edits Myers uses a single L1-resident flat trace buffer with exact
/// unidirectional tie-breaking; larger ranges up to `MAX_EDITS` use linear-space bidirectional Myers.
const SMALL_D: usize = 64;

/// How often a range between two anchors is searched for more of them. A text can be written so that every
/// range has just one, and a stack that is full ends the whole process.
const DEEPEST: usize = 50;

struct MiddleSnake {
    left_a: Range<usize>,
    left_b: Range<usize>,
    left_d: usize,
    snake_a: usize,
    snake_b: usize,
    snake_len: usize,
    right_a: Range<usize>,
    right_b: Range<usize>,
    right_d: usize,
}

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
        if !a.is_empty() && !b.is_empty() && !(a.len() == 1 && b.len() == 1) {
            let anchors = if deeper == DEEPEST {
                self.anchors_root()
            } else if deeper > 0 {
                self.anchors_sub(a.clone(), b.clone())
            } else {
                vec![]
            };
            if anchors.is_empty() {
                self.myers(a.clone(), b.clone());
            } else {
                let (mut from_a, mut from_b) = (a.start, b.start);
                let mut idx = 0;
                while idx < anchors.len() {
                    let (x, y) = (anchors[idx].0 as usize, anchors[idx].1 as usize);
                    if from_a < x && from_b < y {
                        self.walk(from_a..x, from_b..y, deeper - 1);
                    }
                    // Coalesce consecutive anchors and any matching non-anchor lines immediately
                    // following them up to the next anchor into a single `same` call.
                    let mut len = 1;
                    idx += 1;
                    loop {
                        while idx < anchors.len()
                            && anchors[idx].0 as usize == x + len
                            && anchors[idx].1 as usize == y + len
                        {
                            len += 1;
                            idx += 1;
                        }
                        let (nx, ny) = anchors.get(idx).map_or((a.end, b.end), |&(ax, ay)| (ax as usize, ay as usize));
                        let limit = (nx - (x + len)).min(ny - (y + len));
                        if limit == 0 {
                            break;
                        }
                        let extra = self.a[x + len..x + len + limit]
                            .iter()
                            .zip(&self.b[y + len..y + len + limit])
                            .take_while(|(p, q)| p == q)
                            .count();
                        len += extra;
                        if idx < anchors.len() && x + len == nx && y + len == ny {
                            len += 1;
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                    self.same(x, y, len);
                    from_a = x + len;
                    from_b = y + len;
                }
                if from_a < a.end && from_b < b.end {
                    self.walk(from_a..a.end, from_b..b.end, deeper - 1);
                }
            }
        }
        if tail > 0 {
            self.same(a.end, b.end, tail);
        }
    }

    /// Root-level unique anchors directly from interned `meta` (already ordered by `a`).
    fn anchors_root(&self) -> Vec<(u32, u32)> {
        let mut pairs = Vec::with_capacity(self.meta.len().min(self.b.len()));
        let mut prev_b = 0u32;
        let mut monotonic = true;
        for m in self.meta {
            if m.in_a == 1 && m.in_b == 1 {
                if !pairs.is_empty() && m.pos_b <= prev_b {
                    monotonic = false;
                }
                prev_b = m.pos_b;
                pairs.push((m.pos_a, m.pos_b));
            }
        }
        if monotonic { pairs } else { lis(pairs) }
    }

    /// The longest run of lines, in the same order on both sides, that appear exactly once on each.
    fn anchors_sub(&mut self, a: Range<usize>, b: Range<usize>) -> Vec<(u32, u32)> {
        if self.seen.is_empty() {
            self.seen.resize(self.meta.len(), Seen { epoch: 0, pos_b: 0, in_a: 0, in_b: 0 });
        }
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen.fill(Seen { epoch: 0, pos_b: 0, in_a: 0, in_b: 0 });
            self.epoch = 1;
        }
        let epoch = self.epoch;
        for &id in &self.a[a.clone()] {
            let s = &mut self.seen[id as usize];
            if s.epoch != epoch {
                *s = Seen { epoch, pos_b: 0, in_a: 1, in_b: 0 };
            } else {
                s.in_a = s.in_a.wrapping_add(1);
            }
        }
        let max_pairs = a.len().min(b.len());
        for j in b {
            let id = self.b[j];
            if id != NO_MATCH {
                let s = &mut self.seen[id as usize];
                if s.epoch == epoch {
                    s.pos_b = j as u32;
                    s.in_b = s.in_b.wrapping_add(1);
                }
            }
        }
        let mut pairs = Vec::with_capacity(max_pairs);
        for i in a {
            let s = self.seen[self.a[i] as usize];
            if s.in_a == 1 && s.in_b == 1 {
                pairs.push((i as u32, s.pos_b));
            }
        }
        lis(pairs)
    }

    /// Emits the matching lines of a shortest edit script, or none if the ranges are too different.
    fn myers(&mut self, a: Range<usize>, b: Range<usize>) {
        if a.is_empty() || b.is_empty() || (a.len() == 1 && b.len() == 1) {
            return;
        }
        let max_d = (a.len() + b.len()).min(MAX_EDITS);
        if a.len() == 1 {
            if b.len() - 1 <= max_d {
                let id = self.a[a.start];
                if self.meta[id as usize].in_b > 0
                    && let Some(off) = self.b[b.clone()].iter().position(|&x| x == id)
                {
                    self.same(a.start, b.start + off, 1);
                }
            }
            return;
        }
        if b.len() == 1 {
            if a.len() - 1 <= max_d {
                let id = self.b[b.start];
                if id != NO_MATCH
                    && let Some(off) = self.a[a.clone()].iter().position(|&x| x == id)
                {
                    self.same(a.start + off, b.start, 1);
                }
            }
            return;
        }
        if a.len().abs_diff(b.len()) > max_d {
            return;
        }
        // Fast O(N) lower bound on edits using global presence from interning: lines with no
        // counterpart on the other side can never match.
        if a.len() + b.len() >= 32 {
            let matchable_a = self.a[a.clone()].iter().filter(|&&id| self.meta[id as usize].in_b > 0).count();
            let matchable_b = self.b[b.clone()].iter().filter(|&&id| id != NO_MATCH).count();
            let m_max = matchable_a.min(matchable_b);
            if m_max == 0 || a.len() + b.len() - 2 * m_max > max_d {
                return;
            }
        }
        if a.len().abs_diff(b.len()) <= SMALL_D && self.myers_small(a.clone(), b.clone(), max_d.min(SMALL_D)) {
            self.emit_myers_out();
            return;
        }
        if max_d <= SMALL_D {
            return;
        }
        if let Some(split) = self.find_middle_snake(a, b, max_d) {
            self.emit_split(split);
        }
    }

    /// Recursively solves a sub-problem produced by `find_middle_snake`, whose exact edit distance
    /// is `exact_d` (guaranteed `<= max_d / 2` at each level, so recursion depth is at most 6).
    fn myers_rec(&mut self, a: Range<usize>, b: Range<usize>, exact_d: usize) {
        let head = self.a[a.clone()].iter().zip(&self.b[b.clone()]).take_while(|(x, y)| x == y).count();
        if head > 0 {
            self.same(a.start, b.start, head);
        }
        let (a, b) = (a.start + head..a.end, b.start + head..b.end);
        let tail = self.a[a.clone()].iter().rev().zip(self.b[b.clone()].iter().rev()).take_while(|(x, y)| x == y).count();
        let (a, b) = (a.start..a.end - tail, b.start..b.end - tail);
        if !a.is_empty() && !b.is_empty() && !(a.len() == 1 && b.len() == 1) {
            if a.len() == 1 {
                if b.len() - 1 <= exact_d {
                    let id = self.a[a.start];
                    if let Some(off) = self.b[b.clone()].iter().position(|&x| x == id) {
                        self.same(a.start, b.start + off, 1);
                    }
                }
            } else if b.len() == 1 {
                if a.len() - 1 <= exact_d {
                    let id = self.b[b.start];
                    if id != NO_MATCH
                        && let Some(off) = self.a[a.clone()].iter().position(|&x| x == id)
                    {
                        self.same(a.start + off, b.start, 1);
                    }
                }
            } else if exact_d <= SMALL_D {
                if self.myers_small(a.clone(), b.clone(), exact_d) {
                    self.emit_myers_out();
                }
            } else if let Some(split) = self.find_middle_snake(a.clone(), b.clone(), exact_d) {
                self.emit_split(split);
            }
        }
        if tail > 0 {
            self.same(a.end, b.end, tail);
        }
    }

    fn emit_split(&mut self, split: MiddleSnake) {
        if !split.left_a.is_empty() && !split.left_b.is_empty() {
            self.myers_rec(split.left_a, split.left_b, split.left_d);
        }
        if split.snake_len > 0 {
            self.same(split.snake_a, split.snake_b, split.snake_len);
        }
        if !split.right_a.is_empty() && !split.right_b.is_empty() {
            self.myers_rec(split.right_a, split.right_b, split.right_d);
        }
    }

    fn emit_myers_out(&mut self) {
        while let Some((x, y)) = self.myers_out.pop() {
            let mut len = 1;
            while self.myers_out.last().is_some_and(|&(nx, ny)| nx == x + len && ny == y + len) {
                self.myers_out.pop();
                len += 1;
            }
            self.same(x, y, len);
        }
    }

    /// Flat L1-resident unidirectional Myers for `d <= max_d <= SMALL_D`, preserving exact
    /// unidirectional tie-breaking. Populates `self.myers_out` in reverse order on success.
    fn myers_small(&mut self, a: Range<usize>, b: Range<usize>, max_d: usize) -> bool {
        let max = max_d as isize;
        let mid = max + 1;
        let far_len = (2 * mid + 2) as usize;
        if self.myers_vf.len() < far_len {
            self.myers_vf.resize(far_len, 0);
        }
        let trace_len = max_d * (max_d + 1) / 2;
        if self.myers_trace.len() < trace_len {
            self.myers_trace.resize(trace_len, 0);
        }
        let far = &mut self.myers_vf[..far_len];
        let trace = &mut self.myers_trace[..trace_len];
        let a_slice = &self.a[a.clone()];
        let b_slice = &self.b[b.clone()];
        let (a_len, b_len) = (a_slice.len(), b_slice.len());

        far[(mid + 1) as usize] = 0;
        let mut row_base = 0usize;
        for d in 0..=max {
            let start_i = (mid - d) as usize;
            let end_i = (mid + d) as usize;
            // Sentinel `-1` outside `-d..=d` forces `down` at `k = -d` and `right` at `k = d`
            // without extra branches inside the inner loop.
            far[start_i - 1] = -1;
            if d > 0 {
                far[end_i + 1] = -1;
            }
            let mut k = -d;
            let mut slot = row_base;
            let save_trace = d < max;
            for i in (start_i..=end_i).step_by(2) {
                let left = far[i - 1];
                let up = far[i + 1];
                let x = if left < up { up } else { left.wrapping_add(1) };
                let mut ux = x as usize;
                let mut uy = (x as isize).wrapping_sub(k) as usize;
                while ux < a_len && uy < b_len && a_slice[ux] == b_slice[uy] {
                    ux = ux.wrapping_add(1);
                    uy = uy.wrapping_add(1);
                }
                far[i] = ux as i32;
                if save_trace {
                    trace[slot] = ux as i32;
                    slot = slot.wrapping_add(1);
                }
                if ux == a_len && uy == b_len {
                    self.myers_out.clear();
                    let (mut cx, mut cy) = (a_len as isize, b_len as isize);
                    for step in (1..=d).rev() {
                        let base = (step * (step - 1) / 2) as usize;
                        let ck = cx - cy;
                        let at = |q: isize| trace[base + ((q + step - 1) >> 1) as usize] as isize;
                        let step_down = ck == -step || (ck != step && at(ck - 1) < at(ck + 1));
                        let (from_x, from_y) = if step_down {
                            let fx = at(ck + 1);
                            (fx, fx - ck - 1)
                        } else {
                            let fx = at(ck - 1);
                            (fx, fx - ck + 1)
                        };
                        while cx > from_x && cy > from_y {
                            cx -= 1;
                            cy -= 1;
                            self.myers_out.push((a.start + cx as usize, b.start + cy as usize));
                        }
                        (cx, cy) = (from_x, from_y);
                    }
                    while cx > 0 && cy > 0 {
                        cx -= 1;
                        cy -= 1;
                        self.myers_out.push((a.start + cx as usize, b.start + cy as usize));
                    }
                    return true;
                }
                k = k.wrapping_add(2);
            }
            row_base = row_base.wrapping_add((d + 1) as usize);
        }
        false
    }

    /// Linear-space bidirectional Myers (Myers 1986 §4b): finds the middle snake of a shortest
    /// edit script within `max_d` edits using only two `O(max_d)` frontier arrays.
    fn find_middle_snake(&mut self, a: Range<usize>, b: Range<usize>, max_d: usize) -> Option<MiddleSnake> {
        let a_slice = &self.a[a.clone()];
        let b_slice = &self.b[b.clone()];
        let (a_len, b_len) = (a_slice.len(), b_slice.len());
        let (a_last, b_last) = (a_len - 1, b_len - 1);
        let delta = a_len as isize - b_len as isize;
        let odd = (delta & 1) != 0;
        let max_half = max_d.div_ceil(2) as isize;
        let mid = max_half + 1;
        let need = (2 * mid + 2) as usize;
        if self.myers_vf.len() < need {
            self.myers_vf.resize(need, -1);
        }
        if self.myers_vb.len() < need {
            self.myers_vb.resize(need, -1);
        }
        let vf = &mut self.myers_vf[..need];
        let vb = &mut self.myers_vb[..need];

        // `head` and `tail` were already stripped, so at `d = 0` both frontiers sit at `(0, 0)`.
        vf[mid as usize] = 0;
        vb[mid as usize] = 0;

        for d in 1..=max_half {
            let start_i = (mid - d) as usize;
            let end_i = (mid + d) as usize;
            vf[start_i - 1] = -1;
            vf[end_i + 1] = -1;

            if odd {
                let ov_lo = delta - (d - 1);
                let ov_hi = delta + (d - 1);
                let mut k = -d;
                for i in (start_i..=end_i).step_by(2) {
                    let left = vf[i - 1];
                    let up = vf[i + 1];
                    let u = if left < up { up } else { left.wrapping_add(1) };
                    let mut ux = u as usize;
                    let mut uy = (u as isize).wrapping_sub(k) as usize;
                    while ux < a_len && uy < b_len && a_slice[ux] == b_slice[uy] {
                        ux = ux.wrapping_add(1);
                        uy = uy.wrapping_add(1);
                    }
                    let x = ux as i32;
                    vf[i] = x;
                    if k >= ov_lo && k <= ov_hi {
                        let rk = delta - k;
                        let rx = vb[(mid + rk) as usize];
                        if rx >= 0
                            && ux.wrapping_add(rx as usize) >= a_len
                            && ux <= a_len
                            && uy <= b_len
                            && (rx as usize) <= a_len
                            && ((rx as isize).wrapping_sub(rk) as usize) <= b_len
                        {
                            let down = left < up;
                            let u_us = u as usize;
                            let v_us = (u as isize - k) as usize;
                            let (prev_x, prev_y) = if down { (u_us, v_us - 1) } else { (u_us - 1, v_us) };
                            return Some(MiddleSnake {
                                left_a: a.start..a.start + prev_x,
                                left_b: b.start..b.start + prev_y,
                                left_d: (d - 1) as usize,
                                snake_a: a.start + u_us,
                                snake_b: b.start + v_us,
                                snake_len: ux - u_us,
                                right_a: a.start + ux..a.end,
                                right_b: b.start + uy..b.end,
                                right_d: (d - 1) as usize,
                            });
                        }
                    }
                    k = k.wrapping_add(2);
                }
            } else {
                let mut k = -d;
                for i in (start_i..=end_i).step_by(2) {
                    let left = vf[i - 1];
                    let up = vf[i + 1];
                    let u = if left < up { up } else { left.wrapping_add(1) };
                    let mut ux = u as usize;
                    let mut uy = (u as isize).wrapping_sub(k) as usize;
                    while ux < a_len && uy < b_len && a_slice[ux] == b_slice[uy] {
                        ux = ux.wrapping_add(1);
                        uy = uy.wrapping_add(1);
                    }
                    vf[i] = ux as i32;
                    k = k.wrapping_add(2);
                }
            }

            if (2 * d) as usize > max_d {
                break;
            }

            vb[start_i - 1] = -1;
            vb[end_i + 1] = -1;

            if !odd {
                let ov_lo = delta - d;
                let ov_hi = delta + d;
                let mut rk = -d;
                for i in (start_i..=end_i).step_by(2) {
                    let left = vb[i - 1];
                    let up = vb[i + 1];
                    let ru = if left < up { up } else { left.wrapping_add(1) };
                    let mut ux = ru as usize;
                    let mut uy = (ru as isize).wrapping_sub(rk) as usize;
                    while ux < a_len
                        && uy < b_len
                        && a_slice[a_last.wrapping_sub(ux)] == b_slice[b_last.wrapping_sub(uy)]
                    {
                        ux = ux.wrapping_add(1);
                        uy = uy.wrapping_add(1);
                    }
                    let rx = ux as i32;
                    vb[i] = rx;
                    if rk >= ov_lo && rk <= ov_hi {
                        let k = delta - rk;
                        let fx = vf[(mid + k) as usize];
                        if fx >= 0
                            && (fx as usize).wrapping_add(ux) >= a_len
                            && ux <= a_len
                            && uy <= b_len
                            && (fx as usize) <= a_len
                            && ((fx as isize).wrapping_sub(k) as usize) <= b_len
                        {
                            let down = left < up;
                            let ru_us = ru as usize;
                            let rv_us = (ru as isize - rk) as usize;
                            let (prev_rx, prev_ry) = if down { (ru_us, rv_us - 1) } else { (ru_us - 1, rv_us) };
                            let start_x = a_len - ux;
                            let start_y = b_len - uy;
                            let end_x = a_len - ru_us;
                            let after_x = a_len - prev_rx;
                            let after_y = b_len - prev_ry;
                            return Some(MiddleSnake {
                                left_a: a.start..a.start + start_x,
                                left_b: b.start..b.start + start_y,
                                left_d: d as usize,
                                snake_a: a.start + start_x,
                                snake_b: b.start + start_y,
                                snake_len: end_x - start_x,
                                right_a: a.start + after_x..a.end,
                                right_b: b.start + after_y..b.end,
                                right_d: (d - 1) as usize,
                            });
                        }
                    }
                    rk = rk.wrapping_add(2);
                }
            } else {
                let mut rk = -d;
                for i in (start_i..=end_i).step_by(2) {
                    let left = vb[i - 1];
                    let up = vb[i + 1];
                    let ru = if left < up { up } else { left.wrapping_add(1) };
                    let mut ux = ru as usize;
                    let mut uy = (ru as isize).wrapping_sub(rk) as usize;
                    while ux < a_len
                        && uy < b_len
                        && a_slice[a_last.wrapping_sub(ux)] == b_slice[b_last.wrapping_sub(uy)]
                    {
                        ux = ux.wrapping_add(1);
                        uy = uy.wrapping_add(1);
                    }
                    vb[i] = ux as i32;
                    rk = rk.wrapping_add(2);
                }
            }
        }
        None
    }
}

/// The longest run in which the second numbers grow, too, with a zero-allocation fast path when
/// pairs are already strictly monotonic in `b`.
fn lis(pairs: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    if pairs.len() <= 1 {
        return pairs;
    }
    let mut mono_end = 1;
    while mono_end < pairs.len() && pairs[mono_end - 1].1 < pairs[mono_end].1 {
        mono_end += 1;
    }
    if mono_end == pairs.len() {
        return pairs;
    }
    // `ends[n]` is the pair with the smallest second number that a run of `n + 1` pairs can end with.
    let mut ends: Vec<usize> = (0..mono_end).collect();
    let mut before = vec![usize::MAX; pairs.len()];
    for (i, slot) in before.iter_mut().enumerate().take(mono_end).skip(1) {
        *slot = i - 1;
    }
    for (i, pair) in pairs.iter().enumerate().skip(mono_end) {
        let len = if ends.last().is_some_and(|&last| pairs[last].1 < pair.1) {
            ends.len()
        } else {
            ends.partition_point(|&e| pairs[e].1 < pair.1)
        };
        if len > 0 {
            before[i] = ends[len - 1];
        }
        if len == ends.len() {
            ends.push(i);
        } else {
            ends[len] = i;
        }
    }
    let mut out = Vec::with_capacity(ends.len());
    let mut i = ends.last().copied().unwrap_or(usize::MAX);
    while i != usize::MAX {
        out.push(pairs[i]);
        i = before[i];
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

    /// Baseline unoptimized Patience + Myers implementation used for differential testing.
    mod reference {
        use super::{DEEPEST, Hunk, MAX_EDITS};
        use std::collections::HashMap;
        use std::ops::Range;

        pub fn lines(text: &[u8]) -> Vec<&[u8]> {
            text.split_inclusive(|c| *c == b'\n').collect()
        }

        pub fn myers_only(a: &[u32], b: &[u32]) -> Vec<Hunk> {
            let mut differ = Differ { a, b, hunks: vec![], at: (0, 0) };
            for (x, y) in differ.myers(0..a.len(), 0..b.len()) {
                differ.same(x, y, 1);
            }
            differ.same(a.len(), b.len(), 0);
            compact_hunks(a, b, differ.hunks)
        }

        pub fn hunks<T: Eq + std::hash::Hash + Copy>(a: &[T], b: &[T]) -> Vec<Hunk> {
            let (orig_a, orig_b) = (a, b);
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

        fn compact_hunks<T: Eq>(a: &[T], b: &[T], hunks: Vec<Hunk>) -> Vec<Hunk> {
            let mut out = Vec::with_capacity(hunks.len());
            let mut rest = hunks.into_iter().peekable();
            while let Some(mut h) = rest.next() {
                loop {
                    let end = rest.peek().map_or(a.len(), |next| next.a.start);
                    let moves = |h: &Hunk| {
                        h.a.end < end
                            && match (h.a.is_empty(), h.b.is_empty()) {
                                (true, false) => b[h.b.start] == a[h.a.end],
                                (false, true) => a[h.a.start] == a[h.a.end],
                                _ => false,
                            }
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
            at: (usize, usize),
        }

        impl Differ<'_> {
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

            fn myers(&self, a: Range<usize>, b: Range<usize>) -> Vec<(usize, usize)> {
                let (x_len, y_len) = (a.len() as isize, b.len() as isize);
                let max = (a.len() + b.len()).min(MAX_EDITS) as isize;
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
    }

    fn verify_hunks<T: Eq + std::fmt::Debug>(a: &[T], b: &[T], list: &[Hunk], label: &str) {
        let (mut x, mut y) = (0, 0);
        for (idx, h) in list.iter().enumerate() {
            assert!(h.a.start <= h.a.end && h.a.end <= a.len(), "{label}: invalid a range {h:?}");
            assert!(h.b.start <= h.b.end && h.b.end <= b.len(), "{label}: invalid b range {h:?}");
            assert!(!h.a.is_empty() || !h.b.is_empty(), "{label}: empty hunk {h:?}");
            assert!(h.a.start >= x && h.b.start >= y, "{label}: overlapping hunk {h:?}");
            if idx > 0 {
                assert!(h.a.start > x && h.b.start > y, "{label}: adjacent hunks not merged {h:?}");
            }
            assert_eq!(a[x..h.a.start], b[y..h.b.start], "{label}: gap mismatch before hunk {idx}");
            (x, y) = (h.a.end, h.b.end);
        }
        assert_eq!(a[x..], b[y..], "{label}: trailing mismatch");
        // Verify canonical compact_hunks fixed point.
        assert_eq!(compact_hunks(a, b, list.to_vec()), list, "{label}: hunks not canonically compacted");
    }

    fn total_edits(list: &[Hunk]) -> usize {
        list.iter().map(|h| h.a.len() + h.b.len()).sum()
    }

    #[test]
    fn lines_matches_reference_on_random_and_edge_inputs() {
        let edges: &[&[u8]] = &[
            b"",
            b"\n",
            b"\n\n",
            b"\n\n\n",
            b"a",
            b"a\n",
            b"\na",
            b"a\nb",
            b"a\nb\n",
            b"\x00\xff\n\xfe\x80",
            b"\n\x0b\n\x0b\n\x0b\n\x0b",
            b"no newline at all across more than 64 bytes of content to exercise chunk scanning",
        ];
        for (i, &buf) in edges.iter().enumerate() {
            assert_eq!(lines(buf), reference::lines(buf), "edge case {i}");
        }
        // Every byte value 0..=255 immediately after `\n` across all 8-byte alignment offsets
        // (guards borrow-free SWAR newline detection).
        let mut all_after_nl = Vec::with_capacity(512);
        for b in 0..=255u8 {
            all_after_nl.push(b'\n');
            all_after_nl.push(b);
        }
        assert_eq!(lines(&all_after_nl), reference::lines(&all_after_nl), "all bytes after nl");
        assert_eq!(lines(&all_after_nl[1..]), reference::lines(&all_after_nl[1..]), "all bytes after nl shifted");
        // Every length 0..=140 with single newline placed at each boundary offset.
        for len in 0..=140 {
            let mut buf = vec![b'x'; len];
            assert_eq!(lines(&buf), reference::lines(&buf), "no-newline len {len}");
            if len > 0 {
                for pos in [0, len / 2, len - 1] {
                    buf[pos] = b'\n';
                    assert_eq!(lines(&buf), reference::lines(&buf), "len {len} nl at {pos}");
                    buf[pos] = b'x';
                }
            }
        }
        // 500 random buffers with varying newline densities.
        for seed in 1..=500u64 {
            let mut next = random(seed + 10_000);
            let len = next(2048);
            let density = [1, 2, 5, 20, 80, 300][next(6)];
            let buf: Vec<u8> = (0..len)
                .map(|_| if next(density) == 0 { b'\n' } else { (next(255) as u8).wrapping_add(11) })
                .collect();
            assert_eq!(lines(&buf), reference::lines(&buf), "lines seed {seed}");
        }
    }

    #[test]
    fn hunks_matches_reference_on_random_inputs() {
        // 1) 2,500 randomized diffs across small/large alphabets, pure insert/delete, identical,
        //    anchor-rich code-like inputs, and repeated tokens hitting Myers (exact match).
        for seed in 1..=2500u64 {
            let mut next = random(seed + 50_000);
            let mode = next(6);
            let (a, b): (Vec<String>, Vec<String>) = match mode {
                // Small alphabet (Myers heavy, d <= 64).
                0 | 1 => {
                    let kinds = 1 + next(6);
                    let (la, lb) = (next(32), next(32));
                    let mut mk = |n: usize| (0..n).map(|_| format!("t{}\n", next(kinds))).collect::<Vec<_>>();
                    (mk(la), mk(lb))
                }
                // Larger alphabet with unique anchors + repeated braces/blank lines (Patience + compact_hunks).
                2 | 3 => {
                    let n = next(50);
                    let mut base: Vec<String> = (0..n)
                        .map(|i| match next(5) {
                            0 => "}\n".to_string(),
                            1 => "\n".to_string(),
                            2 => format!("common_{}\n", next(4)),
                            _ => format!("unique_{i}\n"),
                        })
                        .collect();
                    let mut edited = base.clone();
                    for _ in 0..next(8) {
                        let at = next(edited.len() + 1);
                        match next(4) {
                            0 => edited.insert(at, format!("ins_{}\n", next(12))),
                            1 if at < edited.len() => _ = edited.remove(at),
                            2 if at < edited.len() => edited[at] = format!("mod_{}\n", next(12)),
                            3 if edited.len() >= 2 => {
                                let from = next(edited.len());
                                let item = edited.remove(from);
                                let to = next(edited.len() + 1);
                                edited.insert(to, item);
                            }
                            _ => {}
                        }
                    }
                    if next(8) == 0 {
                        std::mem::swap(&mut base, &mut edited);
                    }
                    (base, edited)
                }
                // Pure insert / pure delete / identical.
                4 => {
                    let n = next(40);
                    let base: Vec<String> = (0..n).map(|i| if next(3) == 0 { "}\n".into() } else { format!("l{i}\n") }).collect();
                    let mut edited = base.clone();
                    match next(3) {
                        0 => {} // identical
                        1 => {
                            let at = next(edited.len() + 1);
                            let ins: Vec<String> = (0..1 + next(10)).map(|k| if next(3) == 0 { "}\n".into() } else { format!("new_{k}\n") }).collect();
                            edited.splice(at..at, ins);
                        }
                        _ => {
                            if !edited.is_empty() {
                                let at = next(edited.len());
                                let del = (1 + next(10)).min(edited.len() - at);
                                edited.drain(at..at + del);
                            }
                        }
                    }
                    (base, edited)
                }
                // 1-vs-N and N-vs-1 unbalanced.
                _ => {
                    let n = 1 + next(40);
                    let kinds = 1 + next(6);
                    let many: Vec<String> = (0..n).map(|_| format!("u{}\n", next(kinds))).collect();
                    let one = vec![format!("u{}\n", next(kinds + 1))];
                    if next(2) == 0 { (one, many) } else { (many, one) }
                }
            };
            let a_ref: Vec<&[u8]> = a.iter().map(|s| s.as_bytes()).collect();
            let b_ref: Vec<&[u8]> = b.iter().map(|s| s.as_bytes()).collect();
            let got = hunks(&a_ref, &b_ref);
            let want = reference::hunks(&a_ref, &b_ref);
            verify_hunks(&a_ref, &b_ref, &got, &format!("seed {seed} mode {mode}"));
            assert_eq!(got, want, "seed {seed} mode {mode} exact mismatch");
        }

        // 2) 100 larger anchorless Myers seeds (d > 64) checking validity, canonical compaction,
        //    and exact minimal edit distance equality with reference Myers.
        for seed in 1..=100u64 {
            let mut next = random(seed + 90_000);
            let kinds = 2 + next(5);
            let la = 120 + next(80);
            let lb = 120 + next(80);
            let a: Vec<u8> = (0..la).map(|_| next(kinds) as u8).collect();
            let b: Vec<u8> = (0..lb).map(|_| next(kinds) as u8).collect();
            let got = hunks(&a, &b);
            let want = reference::hunks(&a, &b);
            verify_hunks(&a, &b, &got, &format!("large myers seed {seed}"));
            assert_eq!(total_edits(&got), total_edits(&want), "large myers seed {seed}: edit distance mismatch");
        }
    }

    #[test]
    fn hunks_boundary_generic_and_determinism_cases() {
        // Generic types: &str and (bool, &[u8]) as used by knujia-code.
        let s_a = ["fn a()", "x", "fn c()"];
        let s_b = ["fn a()", "y", "fn b()", "fn c()"];
        assert_eq!(hunks(&s_a, &s_b), reference::hunks(&s_a, &s_b));

        let t_a: Vec<(bool, &[u8])> = vec![(true, b"foo"), (false, b"x"), (true, b"bar")];
        let t_b: Vec<(bool, &[u8])> = vec![(true, b"foo"), (false, b"y"), (true, b"baz"), (true, b"bar")];
        assert_eq!(hunks(&t_a, &t_b), reference::hunks(&t_a, &t_b));

        // 1-vs-N and N-vs-1 around MAX_EDITS boundary.
        for n in [1, 2, 10, MAX_EDITS, MAX_EDITS + 1, MAX_EDITS + 2] {
            let mut many = vec![1u32; n];
            if n >= 3 {
                many[n / 3] = 2;
                many[(2 * n) / 3] = 2;
            }
            for target in [2u32, 3u32] {
                let one = [target];
                assert_eq!(hunks(&one, &many), reference::hunks(&one, &many), "1-vs-{n} target={target}");
                assert_eq!(hunks(&many, &one), reference::hunks(&many, &one), "{n}-vs-1 target={target}");
            }
        }

        // Exact MAX_EDITS boundary on anchorless Myers (even & odd edit distances: 1499, 1500, 1501).
        for (a_zeros, a_ones, b_ones, b_zeros, edits) in [
            (749, 750, 750, 750, MAX_EDITS - 1),
            (750, 750, 750, 750, MAX_EDITS),
            (750, 751, 750, 750, MAX_EDITS + 1),
            (751, 751, 751, 751, MAX_EDITS + 2),
        ] {
            let a: Vec<u32> = std::iter::repeat_n(0, a_zeros).chain(std::iter::repeat_n(1, a_ones)).collect();
            let b: Vec<u32> = std::iter::repeat_n(1, b_ones).chain(std::iter::repeat_n(0, b_zeros)).collect();
            let got = hunks(&a, &b);
            verify_hunks(&a, &b, &got, &format!("max_edits={edits}"));
            if edits <= MAX_EDITS {
                assert_eq!(total_edits(&got), edits, "should find shortest edit script at d={edits}");
            } else {
                assert_eq!(got, vec![Hunk { a: 0..a.len(), b: 0..b.len() }], "should give up past MAX_EDITS at d={edits}");
            }
        }

        // Direct test of bidirectional Myers (`find_middle_snake`) on small/unbalanced/odd/even inputs.
        for seed in 1..=500u64 {
            let mut next = random(seed + 150_000);
            let kinds = 2 + next(5);
            let la = 2 + next(28);
            let lb = 2 + next(28);
            let mut a: Vec<u32> = (0..la).map(|_| next(kinds) as u32).collect();
            let mut b: Vec<u32> = (0..lb).map(|_| next(kinds) as u32).collect();
            // Force differing endpoints so `find_middle_snake` precondition holds directly.
            a.insert(0, 99);
            b.insert(0, 98);
            a.push(97);
            b.push(96);
            let meta = vec![Meta { pos_a: 0, pos_b: 0, in_a: 2, in_b: 2 }; 100];
            let max_d = a.len() + b.len();
            let mut differ = Differ {
                a: &a,
                b: &b,
                meta: &meta,
                seen: vec![],
                epoch: 0,
                myers_vf: vec![],
                myers_vb: vec![],
                myers_trace: vec![],
                myers_out: vec![],
                hunks: vec![],
                at: (0, 0),
            };
            if let Some(split) = differ.find_middle_snake(0..a.len(), 0..b.len(), max_d) {
                differ.emit_split(split);
            }
            differ.same(a.len(), b.len(), 0);
            let got = compact_hunks(&a, &b, differ.hunks);
            let want = reference::myers_only(&a, &b);
            verify_hunks(&a, &b, &got, &format!("bidir seed {seed}"));
            assert_eq!(total_edits(&got), total_edits(&want), "bidir seed {seed}: non-optimal edit distance");
        }

        // Determinism across repeated invocations (hash seed randomization must not alter output).
        let a: Vec<String> = (0..200).map(|i| format!("line_{}\n", i % 60)).collect();
        let b: Vec<String> = (0..210).map(|i| format!("line_{}\n", (i * 7 + 3) % 65)).collect();
        let a_ref: Vec<&[u8]> = a.iter().map(|s| s.as_bytes()).collect();
        let b_ref: Vec<&[u8]> = b.iter().map(|s| s.as_bytes()).collect();
        let first = hunks(&a_ref, &b_ref);
        for run in 0..10 {
            assert_eq!(hunks(&a_ref, &b_ref), first, "non-deterministic result on run {run}");
        }
    }

    #[test]
    #[ignore]
    fn bench_diff_engine() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn bench<R>(name: &str, mut f: impl FnMut() -> R) {
            // Warm-up
            black_box(f());
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                let res = f();
                black_box(&res);
                times.push(start.elapsed());
            }
            times.sort();
            let median = times[2];
            let fmt = |d: Duration| format!("{:.3} ms", d.as_secs_f64() * 1000.0);
            println!(
                "BENCH {name:<36} median={:>10}  runs=[{}]",
                fmt(median),
                times.iter().map(|d| fmt(*d)).collect::<Vec<_>>().join(", ")
            );
        }

        // 1) 50k-line Rust-like file, 5 spread edits
        let mut rs_a = String::with_capacity(1_800_000);
        let mut rs_b = String::with_capacity(1_800_000);
        let edit_fns = [500usize, 1500, 2500, 3500, 4500];
        for f in 0..5000usize {
            let header = format!("fn func_{f}(input: usize) -> usize {{\n    let a = input + {f};\n    let b = a * 2;\n");
            let mid = format!("    let c = compute_{f}(b);\n    let d = combine_{f}(c, a);\n");
            let tail = format!("    let e = adjust_{f}(d);\n    let f_val = finalize_{f}(e);\n    f_val + 1\n}}\n\n");
            rs_a.push_str(&header);
            rs_a.push_str(&mid);
            rs_a.push_str(&tail);
            rs_b.push_str(&header);
            if edit_fns.contains(&f) {
                rs_b.push_str(&format!("    let c = compute_{f}_edited(b);\n    let d = combine_{f}(c, a);\n"));
            } else {
                rs_b.push_str(&mid);
            }
            rs_b.push_str(&tail);
        }
        let rs_a_lines = lines(rs_a.as_bytes());
        let rs_b_lines = lines(rs_b.as_bytes());
        assert_eq!(hunks(&rs_a_lines, &rs_b_lines).len(), 5);
        bench("hunks_50k_sparse_edits", || hunks(black_box(&rs_a_lines), black_box(&rs_b_lines)));

        // 2) 30k-line Markdown changelog with 100 spread edits
        let mut cl_a = String::with_capacity(1_500_000);
        let mut cl_b = String::with_capacity(1_510_000);
        let mut ref_id = 1usize;
        for sec in 0..100usize {
            let heading = format!("## Release {sec}\n\n");
            cl_a.push_str(&heading);
            cl_b.push_str(&heading);
            cl_b.push_str(&format!("- Added changelog update for section {sec} (#{}).\n", 91_000 + sec));
            for item in 0..297usize {
                let r = ((ref_id - 1) % 10_000) + 1;
                ref_id += 1;
                let line = format!("- Entry {sec}.{item} fixing issue #{r}.\n");
                cl_a.push_str(&line);
                cl_b.push_str(&line);
            }
            cl_a.push('\n');
            cl_b.push('\n');
        }
        let cl_a_lines = lines(cl_a.as_bytes());
        let cl_b_lines = lines(cl_b.as_bytes());
        assert_eq!(hunks(&cl_a_lines, &cl_b_lines).len(), 100);
        bench("hunks_30k_changelog_100_edits", || hunks(black_box(&cl_a_lines), black_box(&cl_b_lines)));

        // 3) 50k lines + 5k inserted lines in the middle (pure insert)
        let mut pi_b = String::with_capacity(2_000_000);
        for (i, line) in rs_a_lines.iter().enumerate() {
            if i == 25_000 {
                for k in 0..5_000usize {
                    pi_b.push_str(&format!("    // inserted middle line {k}\n"));
                }
            }
            pi_b.push_str(std::str::from_utf8(line).unwrap());
        }
        let pi_b_lines = lines(pi_b.as_bytes());
        let pi_h = hunks(&rs_a_lines, &pi_b_lines);
        assert!(pi_h.len() == 1 && pi_h[0].a.is_empty() && pi_h[0].b.len() == 5_000);
        bench("hunks_50k_pure_insert", || hunks(black_box(&rs_a_lines), black_box(&pi_b_lines)));

        // 4) Unbalanced Myers: 1 line vs 1,000 lines with no anchors
        let unb_a: Vec<&[u8]> = vec![b"target_token\n"];
        let unb_b: Vec<&[u8]> = (0..1_000)
            .map(|i| match i {
                600 | 800 => &b"target_token\n"[..],
                _ if i % 2 == 0 => &b"noise_even\n"[..],
                _ => &b"noise_odd\n"[..],
            })
            .collect();
        let unb_h = hunks(&unb_a, &unb_b);
        assert_eq!(unb_h, [Hunk { a: 0..0, b: 0..600 }, Hunk { a: 1..1, b: 601..1000 }]);
        bench("hunks_myers_unbalanced_1_vs_1000", || hunks(black_box(&unb_a), black_box(&unb_b)));

        // 5) 800 vs 800 repeated-token lines hitting Myers, d ~ 400
        let tokens: [&[u8]; 8] = [
            b"tok_0\n", b"tok_1\n", b"tok_2\n", b"tok_3\n", b"tok_4\n", b"tok_5\n", b"tok_6\n", b"tok_7\n",
        ];
        let mut next = random(12345);
        let my_a: Vec<&[u8]> = (0..800).map(|_| tokens[next(tokens.len())]).collect();
        let mut my_b = my_a.clone();
        for i in (0..800).step_by(3) {
            my_b[i] = tokens[(i + next(tokens.len() - 1) + 1) % tokens.len()];
        }
        let my_h = hunks(&my_a, &my_b);
        let my_d = total_edits(&my_h);
        assert!((300..=550).contains(&my_d), "expected d ~ 400, got {my_d}");
        bench("hunks_myers_no_anchors_800", || hunks(black_box(&my_a), black_box(&my_b)));

        // 6) 2,000 disjoint repeated lines exceeding MAX_EDITS
        let ov_a: Vec<&[u8]> = (0..2_000).map(|i| if i % 2 == 0 { &b"left_a\n"[..] } else { &b"left_b\n"[..] }).collect();
        let ov_b: Vec<&[u8]> = (0..2_000).map(|i| if i % 2 == 0 { &b"right_a\n"[..] } else { &b"right_b\n"[..] }).collect();
        assert_eq!(hunks(&ov_a, &ov_b), [Hunk { a: 0..2_000, b: 0..2_000 }]);
        bench("hunks_myers_over_limit_2000", || hunks(black_box(&ov_a), black_box(&ov_b)));

        // 6b) 2,000 shared-alphabet repeated lines exceeding MAX_EDITS (d = 2000 > MAX_EDITS)
        let ovs_a: Vec<&[u8]> = (0..2_000).map(|i| if i < 1_000 { &b"blk_a\n"[..] } else { &b"blk_b\n"[..] }).collect();
        let ovs_b: Vec<&[u8]> = (0..2_000).map(|i| if i < 1_000 { &b"blk_b\n"[..] } else { &b"blk_a\n"[..] }).collect();
        assert_eq!(hunks(&ovs_a, &ovs_b), [Hunk { a: 0..2_000, b: 0..2_000 }]);
        bench("hunks_myers_over_limit_2000_shared", || hunks(black_box(&ovs_a), black_box(&ovs_b)));

        // 7) diff::lines on a 50k-line ~2 MB buffer
        assert_eq!(rs_a_lines.len(), 50_000);
        bench("lines_50k", || lines(black_box(rs_a.as_bytes())));
    }
}
