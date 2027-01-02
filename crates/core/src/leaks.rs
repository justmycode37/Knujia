//! Finds the values of a `.env` in whatever is about to leave the computer, also if somebody has encoded
//! them: in a file, in what an agent says, in a screenshot's text.
//!
//! It looks for exactly these values, and doesn't guess what a secret looks like. Only those count that
//! look drawn at random: "localhost" is in every project.

use crate::keys::is_random;
use crate::sealed::{is_name, is_open, parts as names, said_of};
use ring::digest::{SHA256, digest};
use std::collections::hash_map::{Entry, RandomState};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

/// Shorter ones are found by chance.
const LEAST: usize = 12;
/// More of one file say nothing new about it.
const MOST: usize = 500;
/// Every sixth place of a text is compared with all places that a value can have there.
const STEP: usize = 6;
/// 32 KB L1-resident register-blocked Bloom filter (4096 × 64-bit words = 262,144 bits).
/// Each 6-byte window sets two bits in one 64-bit word so every pre-filter probe is a single L1 load.
const FILTER_BITS: u32 = 12;
const FILTER_WORDS: usize = 1 << FILTER_BITS;
const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
const MASK48: u64 = (1u64 << 48) - 1;
const MAX_FORMS: usize = 1 << 29;

#[derive(Clone)]
struct FastBuildHasher {
    seed: u64,
}

impl Default for FastBuildHasher {
    fn default() -> Self {
        Self { seed: RandomState::new().hash_one(0u64) }
    }
}

struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for chunk in chunks {
            h = (h ^ u64::from_le_bytes(*chunk)).wrapping_mul(MIX);
        }
        for &b in rem {
            h = (h ^ b as u64).wrapping_mul(MIX);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(MIX);
    }

    #[inline]
    fn finish(&self) -> u64 {
        let h = self.0;
        h ^ (h >> 33)
    }
}

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> FastHasher {
        FastHasher(self.seed)
    }
}

#[derive(Clone, Copy)]
struct Form {
    start: usize,
    len: usize,
    value: u32,
}

/// Either one inline `(form << 3) | before` hit, or the tail index of a circular list in `links`.
#[derive(Clone, Copy)]
enum Slot {
    One(u32),
    Many(u32),
}

#[derive(Clone, Copy)]
struct Link {
    hit: u32,
    next: u32,
}

#[derive(Default)]
pub struct Leaks {
    /// All indexed form bytes packed into one flat buffer.
    bytes: Vec<u8>,
    /// What to look for, and what it is the value of.
    forms: Vec<Form>,
    values: Vec<Value>,
    /// L1-resident pre-filter checked before touching `windows`.
    filter: Option<Box<[u64; FILTER_WORDS]>>,
    /// Maps each 6-byte window (packed into 48 bits) to its inline hit or flat chain in `links`.
    windows: HashMap<u64, Slot, FastBuildHasher>,
    links: Vec<Link>,
    /// Files and secret parts already indexed, so repeated worktrees do no redundant work.
    seen_files: HashSet<[u8; 32], FastBuildHasher>,
    seen_parts: HashMap<u64, u32, FastBuildHasher>,
    seen_collisions: Vec<(u64, u32)>,
}

/// A value that has to stay here.
pub struct Value {
    /// Where it is written.
    pub path: String,
    /// `None` in a file without names, such as a key.
    pub name: Option<String>,
}

impl Leaks {
    /// Adds what is in a file of this computer: a `.env`, or a key, which is a file of lines without names.
    pub fn add(&mut self, path: &str, text: &[u8]) {
        if text.is_empty() {
            return;
        }
        let file_hash: [u8; 32] = digest(&SHA256, text).as_ref().try_into().expect("SHA-256 is 32 bytes");
        if !self.seen_files.insert(file_hash) {
            return;
        }
        let all = names(text);
        let said = said_of(&all);
        let mut open = HashSet::with_hasher(self.seen_parts.hasher().clone());
        let mut hidden = Vec::with_capacity(all.len());
        for (name, value) in all {
            if is_open(name, value, &said) {
                open.extend(parts(value).filter(|part| part.len() >= LEAST));
            } else {
                hidden.push((name, value));
            }
        }
        let mut left = MOST;
        let hidden_len = hidden.len();
        for (name, value) in hidden {
            let mut value_idx = None;
            for part in parts(value) {
                if left == 0 {
                    break;
                }
                if part.len() < LEAST || (!open.is_empty() && open.contains(part)) {
                    continue;
                }
                let part_hash = self.seen_parts.hasher().hash_one(part);
                if self.has_seen_part(part_hash, part) {
                    left -= 1;
                    continue;
                }
                if !is_drawn(part) {
                    continue;
                }
                left -= 1;
                if self.forms.is_empty() {
                    let est = hidden_len.min(MOST);
                    self.windows.reserve(est * 36);
                    self.forms.reserve(est * 8);
                    self.bytes.reserve(est * 384);
                }
                let Ok(idx) = u32::try_from(self.values.len()) else { break };
                let value_idx = *value_idx.get_or_insert_with(|| {
                    let name = is_name(name).then(|| String::from_utf8_lossy(name).into_owned());
                    self.values.push(Value { path: path.into(), name });
                    idx
                });
                let first_form = self.forms.len();
                self.add_part(part, value_idx);
                if self.forms.len() > first_form {
                    self.record_seen_part(part_hash, first_form as u32);
                }
            }
            if left == 0 {
                break;
            }
        }
    }

    fn has_seen_part(&self, hash: u64, part: &[u8]) -> bool {
        let matches = |idx: u32| {
            let form = self.forms[idx as usize];
            &self.bytes[form.start..form.start + form.len] == part
        };
        let Some(&idx) = self.seen_parts.get(&hash) else {
            return false;
        };
        matches(idx) || self.seen_collisions.iter().any(|&(h, idx)| h == hash && matches(idx))
    }

    fn record_seen_part(&mut self, hash: u64, form_idx: u32) {
        match self.seen_parts.entry(hash) {
            Entry::Vacant(slot) => {
                slot.insert(form_idx);
            }
            Entry::Occupied(_) => {
                self.seen_collisions.push((hash, form_idx));
            }
        }
    }

    /// Encodes all disguises of `part` directly into `self.bytes` and indexes their 6-byte windows.
    fn add_part(&mut self, part: &[u8], value: u32) {
        let first = self.forms.len();
        let start = self.bytes.len();
        self.bytes.extend_from_slice(part);
        self.commit_form(first, start, value);
        if self.forms.len() == first {
            return;
        }
        for shift in 0..3 {
            let start = self.bytes.len();
            encode_base64(part, shift, &mut self.bytes);
            self.commit_form(first, start, value);
        }
        let base_end = self.forms.len();
        // Percent-encoded '+' and '/' for raw and base64 forms.
        for i in first..base_end {
            let Form { start, len, .. } = self.forms[i];
            if has_plus_or_slash(&self.bytes[start..start + len]) {
                let out_start = self.bytes.len();
                self.bytes.reserve(len.saturating_add(8));
                for at in start..start + len {
                    match self.bytes[at] {
                        b'+' => self.bytes.extend_from_slice(b"%2B"),
                        b'/' => self.bytes.extend_from_slice(b"%2F"),
                        c => self.bytes.push(c),
                    }
                }
                self.commit_form(first, out_start, value);
            }
        }
        // URL-safe base64 ('+' -> '-', '/' -> '_') for base64 forms only.
        for i in first + 1..base_end {
            let Form { start, len, .. } = self.forms[i];
            if has_plus_or_slash(&self.bytes[start..start + len]) {
                let out_start = self.bytes.len();
                self.bytes.reserve(len);
                for at in start..start + len {
                    let c = match self.bytes[at] {
                        b'+' => b'-',
                        b'/' => b'_',
                        c => c,
                    };
                    self.bytes.push(c);
                }
                self.commit_form(first, out_start, value);
            }
        }
    }

    fn commit_form(&mut self, first: usize, start: usize, value: u32) {
        let len = self.bytes.len() - start;
        if len < LEAST || self.forms.len() >= MAX_FORMS {
            self.bytes.truncate(start);
            return;
        }
        let candidate = &self.bytes[start..];
        if self.forms[first..].iter().any(|f| f.len == len && &self.bytes[f.start..f.start + f.len] == candidate) {
            self.bytes.truncate(start);
            return;
        }
        let form_idx = self.forms.len() as u32;
        self.forms.push(Form { start, len, value });
        let filter = self.filter.get_or_insert_with(|| Box::new([0u64; FILTER_WORDS]));
        for at in 0..STEP {
            let window: &[u8; STEP] = self.bytes[start + at..start + at + STEP].try_into().expect("every form is longer than two of them");
            let key = pack(window);
            let (word, b1, b2) = filter_pos(key);
            filter[word] |= 1u64.wrapping_shl(b1) | 1u64.wrapping_shl(b2);
            let hit = (form_idx << 3) | (at as u32);
            match self.windows.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert(Slot::One(hit));
                }
                Entry::Occupied(mut slot) => match *slot.get() {
                    Slot::One(prev) => {
                        let Ok(head) = u32::try_from(self.links.len()) else { return };
                        let Some(tail) = head.checked_add(1) else { return };
                        self.links.push(Link { hit: prev, next: tail });
                        self.links.push(Link { hit, next: head });
                        slot.insert(Slot::Many(tail));
                    }
                    Slot::Many(tail) => {
                        let Ok(new_tail) = u32::try_from(self.links.len()) else { return };
                        let head = self.links[tail as usize].next;
                        self.links.push(Link { hit, next: head });
                        self.links[tail as usize].next = new_tail;
                        slot.insert(Slot::Many(new_tail));
                    }
                },
            }
        }
    }

    #[inline]
    fn check_hit<'a>(&'a self, text: &'a [u8], at: usize, hit: u32) -> Option<(&'a Value, usize, &'a [u8])> {
        let before = (hit & 7) as usize;
        let start = at.checked_sub(before)?;
        let form = self.forms[(hit >> 3) as usize];
        let needle = &self.bytes[form.start..form.start + form.len];
        text[start..].starts_with(needle).then(|| (&self.values[form.value as usize], start, &text[start..start + form.len]))
    }

    /// The same text with names instead of values, for what nobody can be asked about.
    pub fn cover(&self, text: &[u8]) -> Vec<u8> {
        let mut found: Vec<_> = self.find(text).map(|(value, at, there)| (at, at + there.len(), value)).collect();
        if found.is_empty() {
            return text.to_vec();
        }
        found.sort_unstable_by_key(|(at, ..)| *at);
        let (mut out, mut done) = (Vec::with_capacity(text.len()), 0);
        for (at, end, value) in found {
            if at >= done {
                out.extend_from_slice(&text[done..at]);
                out.push(b'[');
                out.extend_from_slice(value.name.as_deref().unwrap_or("secret").as_bytes());
                out.push(b']');
            }
            done = done.max(end);
        }
        out.extend_from_slice(&text[done..]);
        out
    }

    /// The values in a text, each with where it begins and what stands there.
    pub fn find<'a>(&'a self, text: &'a [u8]) -> impl Iterator<Item = (&'a Value, usize, &'a [u8])> {
        let filter = (text.len() >= LEAST).then_some(self.filter.as_deref()).flatten();
        let chunks = if filter.is_some() { text.as_chunks::<STEP>().0 } else { &[] };
        Matches { leaks: self, text, filter, chunks, pos: 0, pending: None }
    }
}

struct Matches<'a> {
    leaks: &'a Leaks,
    text: &'a [u8],
    filter: Option<&'a [u64; FILTER_WORDS]>,
    chunks: &'a [[u8; STEP]],
    pos: usize,
    pending: Option<(usize, u32, u32)>,
}

impl<'a> Matches<'a> {
    #[cold]
    #[inline(never)]
    fn next_pending(&mut self) -> Option<(&'a Value, usize, &'a [u8])> {
        while let Some((at, cur, tail)) = self.pending {
            let link = self.leaks.links[cur as usize];
            self.pending = (cur != tail).then_some((at, link.next, tail));
            if let Some(found) = self.leaks.check_hit(self.text, at, link.hit) {
                return Some(found);
            }
        }
        None
    }

    #[cold]
    #[inline(never)]
    fn check_key(&mut self, at: usize, key: u64) -> Option<(&'a Value, usize, &'a [u8])> {
        match *self.leaks.windows.get(&key)? {
            Slot::One(hit) => self.leaks.check_hit(self.text, at, hit),
            Slot::Many(tail) => {
                let head = self.leaks.links[tail as usize].next;
                self.pending = Some((at, head, tail));
                self.next_pending()
            }
        }
    }
}

impl<'a> Iterator for Matches<'a> {
    type Item = (&'a Value, usize, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.pending.is_some()
            && let Some(found) = self.next_pending()
        {
            return Some(found);
        }
        let filter = self.filter?;
        let start_pos = self.pos;
        let (blocks, _) = self.text[start_pos * STEP..].as_chunks::<24>();
        for (bi, block) in blocks.iter().enumerate() {
            let [k0, k1, k2, k3] = unpack4(block);
            let h0 = filter_bit(filter, k0);
            let h1 = filter_bit(filter, k1);
            let h2 = filter_bit(filter, k2);
            let h3 = filter_bit(filter, k3);
            if ((h0 | h1 | h2 | h3) & 1) == 0 {
                continue;
            }
            let block_pos = start_pos + bi * 4;
            let base = block_pos * STEP;
            for (off, (key, bit)) in [(k0, h0), (k1, h1), (k2, h2), (k3, h3)].into_iter().enumerate() {
                if (bit & 1) != 0
                    && let Some(found) = self.check_key(base + off * STEP, key)
                {
                    self.pos = block_pos + off + 1;
                    return Some(found);
                }
            }
        }
        let mut pos = start_pos + blocks.len() * 4;
        while pos < self.chunks.len() {
            let key = pack(&self.chunks[pos]);
            let at = pos * STEP;
            pos += 1;
            if (filter_bit(filter, key) & 1) != 0
                && let Some(found) = self.check_key(at, key)
            {
                self.pos = pos;
                return Some(found);
            }
        }
        self.pos = pos;
        None
    }
}

#[inline(always)]
fn pack(w: &[u8; STEP]) -> u64 {
    u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], 0, 0])
}

#[inline(always)]
fn unpack4(block: &[u8; 24]) -> [u64; 4] {
    [
        u64::from_le_bytes([block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7]]) & MASK48,
        u64::from_le_bytes([block[6], block[7], block[8], block[9], block[10], block[11], block[12], block[13]]) & MASK48,
        u64::from_le_bytes([block[12], block[13], block[14], block[15], block[16], block[17], block[18], block[19]]) & MASK48,
        u64::from_le_bytes([block[16], block[17], block[18], block[19], block[20], block[21], block[22], block[23]]) >> 16,
    ]
}

#[inline(always)]
fn filter_pos(key: u64) -> (usize, u32, u32) {
    let h = key.wrapping_mul(MIX);
    let word = (h >> (64 - FILTER_BITS)) as usize;
    let b1 = (h >> 46) as u32;
    let b2 = (h >> 40) as u32;
    (word, b1, b2)
}

#[inline(always)]
fn filter_bit(filter: &[u64; FILTER_WORDS], key: u64) -> u64 {
    let (word, b1, b2) = filter_pos(key);
    let w = filter[word];
    w.wrapping_shr(b1) & w.wrapping_shr(b2)
}

/// The parts of a value that are the same in JSON and in most addresses, such as the password in one. What
/// is in base64 has two more letters, and counts as a whole and between those.
fn parts(value: &[u8]) -> impl Iterator<Item = &[u8]> {
    let wholes = value.split(|c| !c.is_ascii_alphanumeric() && !b"_-+/".contains(c));
    wholes.flat_map(|whole| {
        let more = whole.iter().any(|c| b"+/".contains(c)).then(|| whole.split(|c| b"+/".contains(c)));
        [whole].into_iter().chain(more.into_iter().flatten())
    })
}

fn has_plus_or_slash(bytes: &[u8]) -> bool {
    bytes.iter().any(|&c| c == b'+' || c == b'/')
}

/// The letters that only depend on `value`, if `shift` bytes of something else stand before it.
#[cfg(test)]
fn base64(value: &[u8], shift: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + value.len() / 3 + 2);
    encode_base64(value, shift, &mut out);
    out
}

fn encode_base64(value: &[u8], shift: usize, out: &mut Vec<u8>) {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(value.len() + value.len() / 3 + 2);
    let rest = match shift {
        0 => value,
        1 => {
            let Some((&[a, b], rest)) = value.split_first_chunk::<2>() else { return };
            out.push(LETTERS[(((a & 0x0f) << 2) | (b >> 6)) as usize]);
            out.push(LETTERS[(b & 0x3f) as usize]);
            rest
        }
        2 => {
            let Some((&a, rest)) = value.split_first() else { return };
            out.push(LETTERS[(a & 0x3f) as usize]);
            rest
        }
        _ => return,
    };
    let (chunks, rem) = rest.as_chunks::<3>();
    for &[a, b, c] in chunks {
        out.extend_from_slice(&[
            LETTERS[(a >> 2) as usize],
            LETTERS[(((a & 0x03) << 4) | (b >> 4)) as usize],
            LETTERS[(((b & 0x0f) << 2) | (c >> 6)) as usize],
            LETTERS[(c & 0x3f) as usize],
        ]);
    }
    match *rem {
        [a] => out.push(LETTERS[(a >> 2) as usize]),
        [a, b] => out.extend_from_slice(&[
            LETTERS[(a >> 2) as usize],
            LETTERS[(((a & 0x03) << 4) | (b >> 4)) as usize],
        ]),
        _ => {}
    }
}

/// Letters and digits change all the time in what a program has drawn, and not in "gpt-4o-mini-2024-07-18".
fn is_drawn(part: &[u8]) -> bool {
    // Every token of this kind begins with the same.
    if part.len() < LEAST || part.starts_with(b"eyJ") || !is_random(part) {
        return false;
    }
    let (mut count, mut changes, mut prev) = (0usize, 0usize, None);
    for &c in part {
        if c.is_ascii_alphanumeric() {
            let kind = (c.is_ascii_digit(), c.is_ascii_uppercase());
            if prev.is_some_and(|last| last != kind) {
                changes += 1;
            }
            prev = Some(kind);
            count += 1;
        }
    }
    changes.saturating_mul(5) >= count
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drawn here, so that nobody takes this file for a leak.
    fn draw(seed: u64, size: usize) -> String {
        let mut state = seed;
        let mut letter = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHijklmnopqrSTUVWXyz012345678+/ABCDEFGHijklmnopqrSTUVWXyz901"[(state >> 58) as usize] as char
        };
        (0..size).map(|_| letter()).collect()
    }

    fn found(env: &str, text: &[u8]) -> Vec<String> {
        let mut leaks = Leaks::default();
        leaks.add(".env", env.as_bytes());
        let mut names: Vec<_> = leaks.find(text).map(|(value, ..)| value.name.clone().unwrap_or_default()).collect();
        names.dedup();
        names
    }

    fn plain_base64(text: &[u8]) -> String {
        let mut out = String::from_utf8(base64(text, 0)).unwrap();
        out.truncate(text.len() * 8 / 6);
        out
    }

    #[test]
    fn a_value_is_found_in_every_disguise() {
        for seed in 1..200 {
            let value = draw(seed, 20 + seed as usize % 45);
            let env = format!("A=1\nKEY=\"{value}\"\n");
            if !is_drawn(value.as_bytes()) {
                continue;
            }
            let before = "x".repeat(seed as usize % 17);
            let in_address = value.replace('+', "%2B").replace('/', "%2F");
            let encoded = plain_base64(format!("{before}{value} and more").as_bytes());
            for text in [
                format!("{before}{value}"),
                format!("{before} https://a.b/?key={in_address}&x"),
                serde_json::json!({ "text": format!("{before}\n\"{value}\"") }).to_string(),
                encoded.clone(),
                encoded.replace('+', "-").replace('/', "_"),
                encoded.replace('+', "%2B").replace('/', "%2F"),
            ] {
                assert_eq!(found(&env, text.as_bytes()), ["KEY"], "seed {seed}: {text}");
            }
            assert_eq!(found(&env, &value.as_bytes()[1..]).len(), value.split(['+', '/']).skip(1).filter(|part| is_drawn(part.as_bytes())).count().min(1), "seed {seed}");
        }
    }

    #[test]
    fn a_part_of_an_address_is_found_and_the_rest_is_not() {
        let password = draw(3, 24).replace(['+', '/'], "a");
        let env = format!("DB=postgres://postgres:{password}@db.example.com:5432/app\n");
        assert_eq!(found(&env, format!("password: {password}\n").as_bytes()), ["DB"]);
        assert_eq!(found(&env, b"postgres://postgres:hunter2@db.example.com:5432/app"), [""; 0]);
    }

    #[test]
    fn what_anybody_would_write_is_no_leak() {
        let public = draw(5, 40).replace(['+', '/'], "b");
        for value in ["gpt-4o-mini-2024-07-18", "claude-haiku-4-5-20251001", "http://localhost:3000/api/callback", "production-database-name", "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9", "123456789012345678", "--max-old-space-size=4096"] {
            assert_eq!(found(&format!("A={value}\n"), value.as_bytes()), [""; 0], "{value}");
        }
        for env in [format!("NEXT_PUBLIC_A={public}\n"), format!("# public: A={public}\nA={public}\n"), format!("A={public}\nVITE_A={public}\n")] {
            assert_eq!(found(&env, public.as_bytes()), [""; 0], "{env}");
        }
        assert_eq!(found(&format!("# public: A\nA={public}\n"), public.as_bytes()), ["A"]);
    }

    #[test]
    fn a_key_without_names_is_found_too() {
        let line = draw(9, 64);
        let mut leaks = Leaks::default();
        leaks.add("id_rsa", format!("-----BEGIN\n{line}\n{}\n", draw(10, 64)).as_bytes());
        let text = format!("const k = `{line}`;");
        let (value, at, there) = leaks.find(text.as_bytes()).next().unwrap();
        assert_eq!((&*value.path, value.name.is_none(), at, there), ("id_rsa", true, 11, line.as_bytes()));
    }

    #[test]
    fn what_a_check_has_printed_gets_the_name_instead() {
        let (key, line) = (draw(21, 40), draw(22, 64));
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("KEY={key}\n").as_bytes());
        leaks.add("a.pem", format!("-----BEGIN\n{line}\n").as_bytes());
        let said = |key: &str, line: &str| serde_json::json!({ "output": format!("no \"{key}\",\n{key}{line}") }).to_string();
        assert_eq!(String::from_utf8(leaks.cover(said(&key, &line).as_bytes())).unwrap(), said("[KEY]", "[secret]"));
    }

    #[test]
    fn hostile_files_stay_cheap() {
        let mut leaks = Leaks::default();
        let env: String = (1..4000).map(|n| format!("A{n}={}\n", draw(n, 40))).collect();
        leaks.add(".env", env.as_bytes());
        assert!(leaks.values.len() <= MOST);
        assert_eq!(leaks.find(&vec![b'x'; 1 << 20]).count(), 0);
    }

    fn ref_base64(value: &[u8], shift: usize) -> Vec<u8> {
        const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bit = |at: usize| value[at / 8 - shift] >> (7 - at % 8) & 1;
        let letters = (shift * 8).div_ceil(6)..(shift + value.len()) * 8 / 6;
        letters.map(|n| LETTERS[(n * 6..n * 6 + 6).fold(0, |all, at| all << 1 | bit(at)) as usize]).collect()
    }

    fn ref_forms(value: &[u8]) -> Vec<Vec<u8>> {
        let mut forms = vec![value.to_vec()];
        forms.extend((0..3).map(|shift| ref_base64(value, shift)));
        let in_address = forms
            .iter()
            .map(|form| form.iter().flat_map(|c| if b"+/".contains(c) { format!("%{c:02X}").into_bytes() } else { vec![*c] }).collect());
        let for_address = forms[1..].iter().map(|form| form.iter().map(|c| match c { b'+' => b'-', b'/' => b'_', c => *c }).collect());
        let more: Vec<Vec<u8>> = in_address.chain(for_address).collect();
        forms.extend(more);
        forms.sort_unstable();
        forms.dedup();
        forms
    }

    fn ref_is_drawn(part: &[u8]) -> bool {
        let kind = |c: &u8| (c.is_ascii_digit(), c.is_ascii_uppercase());
        let kinds: Vec<_> = part.iter().filter(|c| c.is_ascii_alphanumeric()).map(kind).collect();
        let is_head = part.starts_with(b"eyJ");
        part.len() >= LEAST && !is_head && is_random(part) && kinds.windows(2).filter(|two| two[0] != two[1]).count() * 5 >= kinds.len()
    }

    fn sample_env(secrets: usize, seed_offset: u64) -> (String, Vec<(String, String)>) {
        let mut env = String::from(
            "# Application configuration\nPORT=3000\nNODE_ENV=production\nNEXT_PUBLIC_APP_URL=https://app.example.com\nVITE_VERSION=1.4.2\nEMPTY=\nPLACEHOLDER=your-api-key-here\n",
        );
        let mut added = Vec::with_capacity(secrets);
        let mut seed = 100 + seed_offset;
        while added.len() < secrets {
            seed += 1;
            let len = 28 + (seed as usize % 37);
            let secret = draw(seed, len);
            if !is_drawn(secret.as_bytes()) {
                continue;
            }
            let idx = added.len();
            let name = format!("SECRET_{idx}");
            match idx % 4 {
                0 => env.push_str(&format!("{name}={secret}\n")),
                1 => env.push_str(&format!("{name}=\"{secret}\"\n")),
                2 => {
                    let clean = secret.replace(['+', '/'], "a");
                    if !is_drawn(clean.as_bytes()) {
                        continue;
                    }
                    env.push_str(&format!("{name}=postgres://app:{clean}@db.example.com:5432/prod\n"));
                    added.push((name, clean));
                    continue;
                }
                _ => env.push_str(&format!("export {name}={secret}\n")),
            }
            added.push((name, secret));
        }
        (env, added)
    }

    fn realistic_buffer(size: usize) -> Vec<u8> {
        let mut buf = Vec::with_capacity(size + 256);
        let mut line = 0usize;
        while buf.len() < size {
            match line % 4 {
                0 => buf.extend_from_slice(
                    format!("{{\"ts\":\"2027-01-02T09:00:{:02}Z\",\"level\":\"info\",\"req\":{line},\"route\":\"/api/v1/projects/knujia/changes\",\"ms\":{}}}\n", line % 60, (line * 17) % 250)
                        .as_bytes(),
                ),
                1 => buf.extend_from_slice(
                    format!("fn process_item_{line}(input: &[u8], limit: usize) -> usize {{ input.iter().take(limit).filter(|b| **b != b'\\n').count() }}\n").as_bytes(),
                ),
                2 => buf.extend_from_slice(
                    format!("export const record_{line} = {{ id: \"item-{line}\", status: \"ready\", retries: {}, checksum: \"{:016x}\" }};\n", line % 5, line.wrapping_mul(0x9E37_79B9_7F4A_7C15))
                        .as_bytes(),
                ),
                _ => buf.extend_from_slice(
                    format!("    // step {line}: verified workspace snapshot without unexpected modifications across {0} entries\n", (line * 13) % 997).as_bytes(),
                ),
            }
            line += 1;
        }
        buf.truncate(size);
        buf
    }

    #[test]
    fn empty_leaks_finds_nothing_and_leaves_text_unchanged() {
        let leaks = Leaks::default();
        for text in [&b""[..], b"a", b"12345", b"123456", b"12345678901", b"123456789012", b"hello world with some longer content"] {
            assert_eq!(leaks.find(text).count(), 0);
            assert_eq!(leaks.cover(text), text);
        }
    }

    #[test]
    fn every_reference_form_and_alignment_is_found_and_covered() {
        for seed in 1..120u64 {
            let len = LEAST + (seed as usize % 53);
            let secret = draw(seed + 500, len);
            if !ref_is_drawn(secret.as_bytes()) {
                continue;
            }
            assert_eq!(is_drawn(secret.as_bytes()), ref_is_drawn(secret.as_bytes()), "seed {seed}");
            let mut leaks = Leaks::default();
            leaks.add(".env", format!("K_{seed}={secret}\n").as_bytes());
            for form in ref_forms(secret.as_bytes()) {
                for pad in 0..STEP {
                    let mut text = vec![b'~'; pad];
                    text.extend_from_slice(&form);
                    text.extend_from_slice(b"~~~");
                    let hit = leaks.find(&text).find(|(_, at, there)| *at == pad && *there == form.as_slice());
                    assert!(hit.is_some(), "seed {seed} pad {pad} missed form {:?}", String::from_utf8_lossy(&form));
                    let covered = leaks.cover(&text);
                    assert!(!covered.windows(form.len()).any(|w| w == form.as_slice()), "seed {seed} pad {pad} did not cover form");
                    assert!(covered.windows(format!("[K_{seed}]").len()).any(|w| w == format!("[K_{seed}]").as_bytes()), "seed {seed}");
                }
            }
        }
    }

    #[test]
    fn base64_and_forms_match_reference_for_all_lengths_and_shifts() {
        let indexed_forms = |value: &[u8]| {
            let mut leaks = Leaks::default();
            leaks.add_part(value, 0);
            let mut got: Vec<Vec<u8>> = leaks.forms.iter().map(|f| leaks.bytes[f.start..f.start + f.len].to_vec()).collect();
            got.sort_unstable();
            got
        };
        let mut state = 0x1234_5678_9abc_def0u64;
        for len in 0..=64 {
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (state >> 56) as u8
                })
                .collect();
            for shift in 0..3 {
                assert_eq!(base64(&bytes, shift), ref_base64(&bytes, shift), "len {len} shift {shift}");
            }
            if len >= LEAST {
                assert_eq!(indexed_forms(&bytes), ref_forms(&bytes), "forms len {len}");
            }
        }
        for fixed in [vec![0u8; 32], vec![0xffu8; 32], vec![b'+'; 20], vec![b'/'; 20], b"a+b/c+d/e+f/g+h/".to_vec()] {
            for shift in 0..3 {
                assert_eq!(base64(&fixed, shift), ref_base64(&fixed, shift));
            }
            assert_eq!(indexed_forms(&fixed), ref_forms(&fixed));
        }
        // Verify 24-byte batch unpack matches 6-byte pack across all 4 slots, and matches across block/tail boundaries.
        let block: [u8; 24] = std::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(11));
        assert_eq!(
            unpack4(&block),
            [
                pack(block[0..6].try_into().unwrap()),
                pack(block[6..12].try_into().unwrap()),
                pack(block[12..18].try_into().unwrap()),
                pack(block[18..24].try_into().unwrap()),
            ]
        );
        let secret = draw_plain(2027, 12);
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("EDGE={secret}\n").as_bytes());
        for pad in 0..48 {
            let mut text = vec![b'.'; pad];
            text.extend_from_slice(secret.as_bytes());
            let mut it = leaks.find(&text);
            let (_, at, there) = it.next().unwrap();
            assert_eq!((at, there), (pad, secret.as_bytes()), "pad {pad}");
            assert!(it.next().is_none(), "extra match at pad {pad}");
            assert!(it.next().is_none(), "not fused at pad {pad}");
        }
    }

    #[test]
    fn is_drawn_matches_reference_across_random_and_edge_inputs() {
        let edges: &[&[u8]] = &[
            b"",
            b"aB1cD2eF3gH",
            b"aB1cD2eF3gH4",
            b"eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            b"123456789012345678",
            b"abcdefghijklmnop",
            b"ABCDEFGHIJKLMNOP",
            b"+++++++++++++++",
            b"a1_b2-c3+d4/e5F6G7",
            b"\xff\xfe\x00aB1cD2eF3gH4iJ5",
        ];
        for &edge in edges {
            assert_eq!(is_drawn(edge), ref_is_drawn(edge), "{edge:?}");
        }
        let mut state = 42u64;
        for seed in 0..500u64 {
            let len = seed as usize % 64;
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (state >> 56) as u8
                })
                .collect();
            assert_eq!(is_drawn(&bytes), ref_is_drawn(&bytes), "seed {seed}");
        }
    }

    #[test]
    fn multiple_secrets_sharing_a_six_byte_window_are_all_found() {
        let prefix = "Ab1Cd2";
        let mut env = String::new();
        let mut secrets = Vec::new();
        for i in 0..12u64 {
            let suffix = draw(800 + i, 24).replace(['+', '/'], "x");
            let secret = format!("{prefix}{suffix}");
            assert!(is_drawn(secret.as_bytes()), "seed {i}");
            env.push_str(&format!("S{i}={secret}\n"));
            secrets.push((format!("S{i}"), secret));
        }
        let mut leaks = Leaks::default();
        leaks.add(".env", env.as_bytes());
        for (name, secret) in &secrets {
            for pad in 0..STEP {
                let text = format!("{}{secret}!", ".".repeat(pad));
                let found: Vec<_> = leaks.find(text.as_bytes()).map(|(v, at, s)| (v.name.as_deref(), at, s)).collect();
                assert!(found.contains(&(Some(name.as_str()), pad, secret.as_bytes())), "missed {name} at pad {pad}: {found:?}");
            }
        }
        // Only the shared 6-byte window without the full secret must not trigger a match.
        let decoy = format!("before {prefix}000000000000000000000000 after");
        assert_eq!(leaks.find(decoy.as_bytes()).count(), 0);
    }

    fn draw_plain(mut seed: u64, size: usize) -> String {
        loop {
            let s = draw(seed, size).replace(['+', '/'], "x");
            if is_drawn(s.as_bytes()) {
                return s;
            }
            seed += 1;
        }
    }

    #[test]
    fn overlapping_matches_are_all_reported_and_covered_completely() {
        let p1 = draw_plain(901, 18);
        let p2 = draw_plain(950, 18);
        let composite = format!("{p1}+{p2}");
        let extended = format!("{p1}Zz9Yy8Xx7Ww6");
        assert!(is_drawn(p1.as_bytes()) && is_drawn(p2.as_bytes()) && is_drawn(composite.as_bytes()) && is_drawn(extended.as_bytes()));
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("COMP={composite}\nEXT={extended}\n").as_bytes());
        let text = format!("a={composite} b={extended} c={p1}{p2}");
        let found: Vec<_> = leaks.find(text.as_bytes()).map(|(_, at, s)| (at, s.to_vec())).collect();
        for expected in [composite.as_bytes(), p1.as_bytes(), p2.as_bytes(), extended.as_bytes()] {
            assert!(found.iter().any(|(_, s)| s.as_slice() == expected), "missed {:?}", String::from_utf8_lossy(expected));
        }
        let covered = leaks.cover(text.as_bytes());
        for expected in [composite.as_bytes(), p1.as_bytes(), p2.as_bytes(), extended.as_bytes()] {
            assert!(!covered.windows(expected.len()).any(|w| w == expected), "left uncovered {:?}", String::from_utf8_lossy(expected));
        }
    }

    #[test]
    fn duplicate_env_across_worktrees_keeps_the_first_value_and_finds_new_ones() {
        let s1 = draw(1001, 32).replace(['+', '/'], "a");
        let s2 = draw(1002, 32).replace(['+', '/'], "b");
        let s3 = draw(1003, 32).replace(['+', '/'], "c");
        let env1 = format!("KEY1={s1}\n# public: PUB={s3}\nPUB={s3}\n");
        let env2 = format!("KEY1={s1}\nKEY2={s2}\nPRIV={s3}\n");
        let mut leaks = Leaks::default();
        leaks.add(".env", env1.as_bytes());
        for i in 0..10 {
            leaks.add(&format!("/worktree-{i}/.env"), env1.as_bytes());
        }
        leaks.add("/other/.env", env2.as_bytes());

        // s1 keeps the first Value (from own `.env`), never overwritten by other worktrees.
        let t1 = format!("hit {s1}");
        let (v1, _, there1) = leaks.find(t1.as_bytes()).next().unwrap();
        assert_eq!((v1.path.as_str(), v1.name.as_deref(), there1), (".env", Some("KEY1"), s1.as_bytes()));
        // s2 (new in /other/.env) is found under /other/.env.
        let t2 = format!("hit {s2}");
        let (v2, _, there2) = leaks.find(t2.as_bytes()).next().unwrap();
        assert_eq!((v2.path.as_str(), v2.name.as_deref(), there2), ("/other/.env", Some("KEY2"), s2.as_bytes()));
        // s3 was public in env1, but hidden in env2 -> MUST STILL BE CAUGHT!
        let t3 = format!("hit {s3}");
        let (v3, _, there3) = leaks.find(t3.as_bytes()).next().unwrap();
        assert_eq!((v3.path.as_str(), v3.name.as_deref(), there3), ("/other/.env", Some("PRIV"), s3.as_bytes()));
        // Covering all three produces the expected redactions.
        let covered = String::from_utf8(leaks.cover(format!("{s1} {s2} {s3}").as_bytes())).unwrap();
        assert_eq!(covered, "[KEY1] [KEY2] [PRIV]");
    }

    #[test]
    fn non_utf8_binary_data_is_scanned_without_panicking() {
        let secret = draw(1101, 28).replace(['+', '/'], "q");
        assert!(is_drawn(secret.as_bytes()));
        let mut env = b"\xff\xfeBIN=\x80\x81\nREAL=".to_vec();
        env.extend_from_slice(secret.as_bytes());
        env.extend_from_slice(b"\n\x00\xff\xfe\x80\n");
        let mut leaks = Leaks::default();
        leaks.add(".env", &env);

        for pad in 0..STEP {
            let mut bin: Vec<u8> = (0u8..=255).collect();
            bin.extend(std::iter::repeat_n(0xFFu8, pad));
            let expected_at = bin.len();
            bin.extend_from_slice(secret.as_bytes());
            // Secret at the very end of the binary slice (no trailing bytes).
            let hit = leaks.find(&bin).find(|(_, at, s)| *at == expected_at && *s == secret.as_bytes());
            assert!(hit.is_some(), "missed secret at end with pad {pad}");
            let covered = leaks.cover(&bin);
            assert!(!covered.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
        // Binary buffer without secrets.
        let noise: Vec<u8> = (0..4096).map(|i| (i * 37) as u8).collect();
        assert_eq!(leaks.find(&noise).count(), 0);
    }

    #[test]
    fn hostile_duplicate_and_wide_lines_respect_most_cap() {
        let s = draw(1201, 36).replace(['+', '/'], "z");
        let repeated: String = (0..4000).map(|i| format!("K{i}={s}\n")).collect();
        let mut leaks = Leaks::default();
        leaks.add(".env", repeated.as_bytes());
        assert!(leaks.values.len() <= MOST);
        assert!(leaks.find(s.as_bytes()).next().is_some());

        // Single line with 1,000 '+'-separated drawn parts must also respect MOST.
        let wide: String = (0..1000).map(|i| draw(1300 + i, 18).replace(['+', '/'], "k")).collect::<Vec<_>>().join("+");
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("WIDE={wide}\n").as_bytes());
        assert!(leaks.values.len() <= MOST);
        let first_part = wide.split('+').next().unwrap();
        assert!(leaks.find(first_part.as_bytes()).next().is_some());
    }

    #[test]
    #[ignore]
    fn bench_leaks() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn measure(runs: usize, mut f: impl FnMut()) -> (Duration, Vec<Duration>) {
            f(); // warmup
            let mut times = Vec::with_capacity(runs);
            for _ in 0..runs {
                let t0 = Instant::now();
                f();
                times.push(t0.elapsed());
            }
            let mut sorted = times.clone();
            sorted.sort();
            (sorted[runs / 2], times)
        }

        let (env50, secrets50) = sample_env(50, 0);
        let (env500, secrets500) = sample_env(500, 1000);
        let worktree_paths: Vec<String> = (0..50).map(|i| if i == 0 { ".env".into() } else { format!("/worktrees/agent-{i}/.env") }).collect();

        // 1a. Leaks::add: 50-secret .env across 50 worktrees
        let (med_add_50x50, runs_add_50x50) = measure(5, || {
            let mut leaks = Leaks::default();
            for path in &worktree_paths {
                leaks.add(black_box(path), black_box(env50.as_bytes()));
            }
            black_box(&leaks);
        });

        // 1b. Leaks::add: single 500-secret .env
        let (med_add_500, runs_add_500) = measure(5, || {
            let mut leaks = Leaks::default();
            leaks.add(black_box(".env"), black_box(env500.as_bytes()));
            black_box(&leaks);
        });

        // Build Leaks instances for find/cover benchmarks.
        let mut leaks50 = Leaks::default();
        for path in &worktree_paths {
            leaks50.add(path, env50.as_bytes());
        }
        let mut leaks500 = Leaks::default();
        leaks500.add(".env", env500.as_bytes());

        // 2. 16 MB realistic buffer (0 leaks, and 1 leak near end)
        let size_16m = 16 * 1024 * 1024;
        let buf_clean = realistic_buffer(size_16m);
        let mut buf_end_50 = buf_clean.clone();
        let needle50 = secrets50.last().unwrap().1.as_bytes();
        let pos50 = size_16m - 200;
        buf_end_50[pos50..pos50 + needle50.len()].copy_from_slice(needle50);
        let mut buf_end_500 = buf_clean.clone();
        let needle500 = secrets500.iter().rev().find(|(_, s)| leaks500.find(s.as_bytes()).next().is_some()).unwrap().1.as_bytes();
        let pos500 = size_16m - 200;
        buf_end_500[pos500..pos500 + needle500.len()].copy_from_slice(needle500);

        assert_eq!(leaks50.find(&buf_clean).count(), 0);
        assert!(leaks50.find(&buf_end_50).next().is_some());
        assert_eq!(leaks500.find(&buf_clean).count(), 0);
        assert!(leaks500.find(&buf_end_500).next().is_some());

        let (med_find_50_clean, runs_find_50_clean) = measure(5, || {
            let count = leaks50.find(black_box(&buf_clean)).count();
            assert_eq!(black_box(count), 0);
        });
        let (med_find_50_end, runs_find_50_end) = measure(5, || {
            let hit = leaks50.find(black_box(&buf_end_50)).next();
            assert!(black_box(hit).is_some());
        });
        let (med_find_500_clean, runs_find_500_clean) = measure(5, || {
            let count = leaks500.find(black_box(&buf_clean)).count();
            assert_eq!(black_box(count), 0);
        });
        let (med_find_500_end, runs_find_500_end) = measure(5, || {
            let hit = leaks500.find(black_box(&buf_end_500)).next();
            assert!(black_box(hit).is_some());
        });

        // 3. Leaks::cover: 1 MB check output containing 20 leaked secrets
        let size_1m = 1024 * 1024;
        let mut buf_cover = realistic_buffer(size_1m);
        let stride = size_1m / 21;
        for (i, (_, secret)) in secrets50.iter().take(20).enumerate() {
            let form = match i % 3 {
                0 => secret.as_bytes().to_vec(),
                1 => secret.replace('+', "%2B").replace('/', "%2F").into_bytes(),
                _ => ref_base64(secret.as_bytes(), 0),
            };
            let at = (i + 1) * stride;
            buf_cover[at..at + form.len()].copy_from_slice(&form);
        }
        let check_covered = leaks50.cover(&buf_cover);
        for (_, secret) in secrets50.iter().take(20) {
            assert!(!check_covered.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
        let (med_cover, runs_cover) = measure(5, || {
            let out = leaks50.cover(black_box(&buf_cover));
            black_box(out);
        });

        let mb = |bytes: usize, d: Duration| (bytes as f64 / (1024.0 * 1024.0)) / d.as_secs_f64();
        let ms = |d: Duration| d.as_secs_f64() * 1_000.0;
        let fmt_runs = |runs: &[Duration]| runs.iter().map(|d| format!("{:.3}ms", ms(*d))).collect::<Vec<_>>().join(", ");

        println!("\n=== Leaks Benchmark (median of 5, --release) ===");
        println!("add  50x50-secret .env : {:8.3} ms  [{}]", ms(med_add_50x50), fmt_runs(&runs_add_50x50));
        println!("add  1x500-secret .env : {:8.3} ms  [{}]", ms(med_add_500), fmt_runs(&runs_add_500));
        println!("find 16MB 0-leak (50w) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_50_clean), mb(size_16m, med_find_50_clean), fmt_runs(&runs_find_50_clean));
        println!("find 16MB 1-leak (50w) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_50_end), mb(size_16m, med_find_50_end), fmt_runs(&runs_find_50_end));
        println!("find 16MB 0-leak (500) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_500_clean), mb(size_16m, med_find_500_clean), fmt_runs(&runs_find_500_clean));
        println!("find 16MB 1-leak (500) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_500_end), mb(size_16m, med_find_500_end), fmt_runs(&runs_find_500_end));
        println!("cover 1MB 20-leaks     : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_cover), mb(size_1m, med_cover), fmt_runs(&runs_cover));
    }
}
