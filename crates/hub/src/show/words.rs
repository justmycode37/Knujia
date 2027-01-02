//! Words as the index has them. A name such as `changed_for_you` or `nextJob` is there as a whole
//! and in parts, and a part without its ending, so that "conflicts" finds `settle_conflict`.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasher, Hasher};

/// Marks a word as a name that a file defines. No text has these letters: they mean nothing.
const DEFINES: char = '\u{e000}';
/// Marks a part of such a name.
const IN_NAME: char = '\u{e001}';
/// Marks where a file is.
const PATH: char = '\u{e002}';

/// Bitmask classification for scanning identifiers:
/// 0 = ASCII delimiter, bit 0 (1) = ASCII alnum, bit 1 (2) = ASCII uppercase,
/// bit 2 (4) = '_', bit 3 (8) = non-ASCII byte.
const CHAR_CLASS: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = if i >= 0x80 {
            8
        } else if (i >= b'a' as usize && i <= b'z' as usize) || (i >= b'0' as usize && i <= b'9' as usize) {
            1
        } else if i >= b'A' as usize && i <= b'Z' as usize {
            3
        } else if i == b'_' as usize {
            4
        } else {
            0
        };
        i += 1;
    }
    table
};

/// Fast keyed 64-bit folded-multiply hasher seeded via `RandomState` so hostile inputs cannot
/// force hash collisions into quadratic probing.
#[derive(Clone, Copy)]
struct FastBuildHasher {
    k0: u64,
    k1: u64,
}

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

impl FastBuildHasher {
    fn new() -> Self {
        let state = RandomState::new();
        let k0 = state.hash_one(0x9e37_79b9_7f4a_7c15u64) | 1;
        let k1 = state.hash_one(0xbf58_476d_1ce4_e5b9u64) | 1;
        Self { k0, k1 }
    }

    #[inline(always)]
    fn hash_word(&self, prefix: u64, bytes: &[u8]) -> u64 {
        if bytes.len() <= 8 {
            mix(self.k0 ^ (bytes.len() as u64) ^ prefix, self.k1)
        } else {
            let mut h = FastHasher { acc: self.k0, k1: self.k1 };
            h.write(bytes);
            h.finish()
        }
    }
}

impl Default for FastBuildHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline(always)]
    fn build_hasher(&self) -> FastHasher {
        FastHasher { acc: self.k0, k1: self.k1 }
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
}

/// First 8 bytes as big-endian `u64`, zero-padded: preserves exact lexicographical byte order.
#[inline(always)]
fn prefix_u64(bytes: &[u8]) -> u64 {
    if bytes.len() >= 8 {
        u64::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]])
    } else {
        let mut buf = [0u8; 8];
        buf[..bytes.len()].copy_from_slice(bytes);
        u64::from_be_bytes(buf)
    }
}

pub fn defines(name: &str) -> String {
    format!("{DEFINES}{}", name.to_lowercase())
}

pub fn in_name(word: &str) -> String {
    format!("{IN_NAME}{word}")
}

/// A path from the beginning.
pub fn path(path: &str) -> String {
    path_part(&format!("/{path}"))
}

/// The name of a file, with its ending or without, or of a directory around it.
pub fn path_part(name: &str) -> String {
    let mut out = String::with_capacity(PATH.len_utf8() + name.len());
    out.push(PATH);
    push_path_sanitized(&mut out, name);
    out
}

fn push_path_sanitized(buf: &mut String, name: &str) {
    if name.is_ascii() {
        for &b in name.as_bytes() {
            buf.push(if b.is_ascii_alphanumeric() { b.to_ascii_lowercase() as char } else { '_' });
        }
    } else {
        for c in name.to_lowercase().chars() {
            buf.push(if c.is_alphanumeric() { c } else { '_' });
        }
    }
}

/// What a name is called without the types around it. A whole `impl A for B` has none.
pub fn last_name(name: &str) -> Option<&str> {
    let last = name.rsplit("::").next().unwrap_or(name);
    (!last.is_empty() && is_name(last) && last.chars().all(is_letter)).then_some(last)
}

/// Tests often have a whole sentence as their name. Whatever goes on for longer without a `_` is a
/// key, or a picture written as text.
fn is_name(word: &str) -> bool {
    word.len() <= 200 && word.split('_').all(|part| part.len() <= 60)
}

pub fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The names and words in a text, as they are written.
pub fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_letter(c)).filter(|w| is_name(w) && w.chars().any(char::is_alphanumeric))
}

/// Scans identifiers in `text`, yielding `(name, flags)` identically to [`names`] in a single pass.
/// `flags`: bit 0 = alnum (always set), bit 1 = ASCII uppercase, bit 2 = '_', bit 3 = non-ASCII.
#[inline]
fn for_each_name<'a>(text: &'a str, mut f: impl FnMut(&'a str, u8)) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        while i < len && CHAR_CLASS[bytes[i] as usize] == 0 {
            i = i.wrapping_add(1);
        }
        if i >= len {
            break;
        }
        if bytes[i] >= 0x80 {
            let Some(c) = text[i..].chars().next() else { break };
            if !c.is_alphanumeric() {
                i = i.wrapping_add(c.len_utf8());
                continue;
            }
        }
        let start = i;
        let mut flags = 0u8;
        while i < len {
            let c = CHAR_CLASS[bytes[i] as usize];
            if c == 0 {
                break;
            }
            if c == 8 {
                let Some(ch) = text[i..].chars().next() else { break };
                if !ch.is_alphanumeric() {
                    break;
                }
                flags |= 9;
                i = i.wrapping_add(ch.len_utf8());
                continue;
            }
            flags |= c;
            i = i.wrapping_add(1);
        }
        let wlen = i.wrapping_sub(start);
        if (flags & 1) != 0 && wlen <= 200 {
            let name = &text[start..i];
            if wlen <= 60 || name.split('_').all(|part| part.len() <= 60) {
                f(name, flags);
            }
        }
    }
}

/// Emits indexed words for a single identifier `name` (with `flags` from [`for_each_name`]).
#[inline]
fn emit_name(name: &str, flags: u8, scratch: &mut String, mut emit: impl FnMut(&str)) {
    let is_ascii = (flags & 8) == 0;
    let has_underscore = (flags & 4) != 0;
    let has_upper = (flags & 2) != 0;
    if is_ascii {
        if !has_upper {
            if !has_underscore {
                emit(stem_str(name));
            } else {
                emit(name);
                for part in name.split('_').filter(|part| !part.is_empty()) {
                    emit(stem_str(part));
                }
            }
            return;
        }
        let mut iter = Parts::new(name, true);
        let first = iter.next();
        let second = iter.next();
        if second.is_some() || has_underscore {
            scratch.clear();
            scratch.push_str(name);
            scratch.make_ascii_lowercase();
            emit(scratch);
        }
        for part in [first, second].into_iter().flatten().chain(iter) {
            if part.bytes().any(|b| b.is_ascii_uppercase()) {
                scratch.clear();
                scratch.push_str(part);
                scratch.make_ascii_lowercase();
                emit(stem_str(scratch));
            } else {
                emit(stem_str(part));
            }
        }
    } else {
        let mut iter = Parts::new(name, false);
        let first = iter.next();
        let second = iter.next();
        if second.is_some() || has_underscore {
            let lower = name.to_lowercase();
            emit(&lower);
        }
        for part in [first, second].into_iter().flatten().chain(iter) {
            if part.is_ascii() {
                if part.bytes().any(|b| b.is_ascii_uppercase()) {
                    scratch.clear();
                    scratch.push_str(part);
                    scratch.make_ascii_lowercase();
                    emit(stem_str(scratch));
                } else {
                    emit(stem_str(part));
                }
            } else {
                let lower = part.to_lowercase();
                emit(stem_str(&lower));
            }
        }
    }
}

/// Streams every indexed word of `text` to `emit`, reusing `scratch` to avoid per-word allocations.
fn scan_words(text: &str, hasher: FastBuildHasher, scratch: &mut String, mut emit: impl FnMut(&str)) {
    let mut first_seen: Option<&str> = None;
    let mut seen: Option<HashSet<&str, FastBuildHasher>> = None;
    for_each_name(text, |name, flags| {
        if let Some(set) = &mut seen {
            if !set.insert(name) {
                return;
            }
        } else if let Some(first) = first_seen {
            if first == name {
                return;
            }
            let mut set = HashSet::with_capacity_and_hasher((text.len() / 128).clamp(16, 4096), hasher);
            set.insert(first);
            set.insert(name);
            seen = Some(set);
        } else {
            first_seen = Some(name);
        }
        emit_name(name, flags, scratch, &mut emit);
    });
}

/// Every word that a text can be found by, at least once.
pub fn of(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut scratch = String::new();
    scan_words(text, FastBuildHasher::new(), &mut scratch, |word| out.push(word.to_owned()));
    out
}

/// Collects every distinct indexed word of `text` into `out`, reusing a single scratch buffer.
pub fn collect_into(text: &str, out: &mut BTreeSet<String>) {
    let mut scratch = String::new();
    scan_words(text, FastBuildHasher::new(), &mut scratch, |word| {
        if !out.contains(word) {
            out.insert(word.to_owned());
        }
    });
}

struct Entry {
    prefix: u64,
    hash: u64,
    start: u32,
    end: u32,
}

#[derive(Default)]
struct Table {
    buf: String,
    entries: Vec<Entry>,
    /// Open-addressing hash table of indices into `entries` (`0` = empty, `idx + 1` = occupied).
    slots: Vec<u32>,
    hasher: FastBuildHasher,
}

impl Table {
    fn reserve_for_text(&mut self, text_len: usize) {
        if self.slots.is_empty() && text_len >= 1024 {
            let want = (text_len / 32).next_power_of_two().clamp(128, 32_768);
            self.slots.resize(want, 0);
            self.entries.reserve(want / 2);
            self.buf.reserve(text_len.min(256 << 10));
        }
    }

    #[inline]
    fn insert(&mut self, word: &str) {
        let bytes = word.as_bytes();
        let prefix = prefix_u64(bytes);
        let hash = self.hasher.hash_word(prefix, bytes);
        if self.entries.len() >= (self.slots.len() >> 1) {
            self.grow();
        }
        let mask = self.slots.len().wrapping_sub(1);
        let mut slot = (hash as usize) & mask;
        let wlen = bytes.len();
        loop {
            let tag = self.slots[slot];
            if tag == 0 {
                let (Ok(start), Ok(new_tag)) = (u32::try_from(self.buf.len()), u32::try_from(self.entries.len().wrapping_add(1))) else {
                    return;
                };
                self.buf.push_str(word);
                let Ok(end) = u32::try_from(self.buf.len()) else {
                    self.buf.truncate(start as usize);
                    return;
                };
                self.entries.push(Entry { prefix, hash, start, end });
                self.slots[slot] = new_tag;
                return;
            }
            let e = &self.entries[(tag as usize).wrapping_sub(1)];
            if e.prefix == prefix && (e.end.wrapping_sub(e.start) as usize) == wlen && (wlen <= 8 || (e.hash == hash && &self.buf[e.start as usize..e.end as usize] == word)) {
                return;
            }
            slot = slot.wrapping_add(1) & mask;
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_len = (self.slots.len().wrapping_mul(2)).max(128);
        self.slots.clear();
        self.slots.resize(new_len, 0);
        let mask = new_len.wrapping_sub(1);
        for (i, e) in self.entries.iter().enumerate() {
            let Ok(tag) = u32::try_from(i.wrapping_add(1)) else { break };
            let mut slot = (e.hash as usize) & mask;
            while self.slots[slot] != 0 {
                slot = slot.wrapping_add(1) & mask;
            }
            self.slots[slot] = tag;
        }
    }

    fn clear(&mut self) {
        self.buf.clear();
        if self.slots.len() > 2048 && self.entries.len().wrapping_mul(4) < self.slots.len() {
            self.slots.truncate(512);
        }
        self.slots.fill(0);
        self.entries.clear();
    }

    fn finish(&mut self, max: usize) -> String {
        if max == 0 || self.entries.is_empty() {
            self.clear();
            return String::new();
        }
        let buf = &self.buf;
        let cmp = |a: &Entry, b: &Entry| {
            a.prefix.cmp(&b.prefix).then_with(|| buf[a.start as usize..a.end as usize].cmp(&buf[b.start as usize..b.end as usize]))
        };
        if self.entries.len() > max {
            self.entries.select_nth_unstable_by(max, cmp);
            self.entries.truncate(max);
        }
        self.entries.sort_unstable_by(cmp);
        let total_len: usize = self.entries.iter().map(|e| (e.end - e.start) as usize).sum::<usize>() + self.entries.len() - 1;
        let mut out = String::with_capacity(total_len);
        for (i, e) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(&buf[e.start as usize..e.end as usize]);
        }
        self.clear();
        out
    }
}

/// Reusable arena for collecting, deduplicating, and joining indexed words without per-token
/// heap allocations.
#[derive(Default)]
pub struct Words {
    table: Table,
    scratch: String,
    mark: String,
}

impl Words {
    pub fn push_text(&mut self, text: &str) {
        self.table.reserve_for_text(text.len());
        let table = &mut self.table;
        let hasher = table.hasher;
        let scratch = &mut self.scratch;
        let mut first_seen: Option<&str> = None;
        let mut seen: Option<HashSet<&str, FastBuildHasher>> = None;
        for_each_name(text, |name, flags| {
            // Plain lowercase ASCII words emit a single stem directly into `table`, skipping `seen`.
            if flags == 1 {
                table.insert(stem_str(name));
                return;
            }
            if let Some(set) = &mut seen {
                if !set.insert(name) {
                    return;
                }
            } else if let Some(first) = first_seen {
                if first == name {
                    return;
                }
                let mut set = HashSet::with_capacity_and_hasher((text.len() / 256).clamp(16, 4096), hasher);
                set.insert(first);
                set.insert(name);
                seen = Some(set);
            } else {
                first_seen = Some(name);
            }
            emit_name(name, flags, scratch, |word| table.insert(word));
        });
    }

    pub fn push_in_name(&mut self, text: &str) {
        let table = &mut self.table;
        let hasher = table.hasher;
        let mark = &mut self.mark;
        scan_words(text, hasher, &mut self.scratch, |word| {
            mark.clear();
            mark.push(IN_NAME);
            mark.push_str(word);
            table.insert(mark);
        });
    }

    pub fn push_defines(&mut self, name: &str) {
        self.mark.clear();
        self.mark.push(DEFINES);
        if name.is_ascii() {
            self.scratch.clear();
            self.scratch.push_str(name);
            self.scratch.make_ascii_lowercase();
            self.mark.push_str(&self.scratch);
        } else {
            self.mark.push_str(&name.to_lowercase());
        }
        self.table.insert(&self.mark);
    }

    pub fn push_path_part(&mut self, name: &str) {
        self.mark.clear();
        self.mark.push(PATH);
        push_path_sanitized(&mut self.mark, name);
        self.table.insert(&self.mark);
    }

    pub fn push_path(&mut self, path: &str) {
        self.mark.clear();
        self.mark.push(PATH);
        self.mark.push('_');
        push_path_sanitized(&mut self.mark, path);
        self.table.insert(&self.mark);
    }

    /// Sorts and deduplicates collected words, keeps at most `max` in lexicographical order, and
    /// joins them with spaces into one pre-sized string. Clears the arena for reuse.
    pub fn finish(&mut self, max: usize) -> String {
        self.table.finish(max)
    }
}

/// Distinct indexed words of `text`, up to `max` in lexicographical order, joined with spaces.
pub fn distinct_joined(text: &str, max: usize) -> String {
    let mut words = Words::default();
    words.push_text(text);
    words.finish(max)
}

/// What to look for if somebody writes this word.
pub fn wanted(word: &str) -> String {
    let mut iter = Parts::new(word, word.is_ascii());
    let multi = iter.next().is_some() && iter.next().is_some();
    if multi || word.contains('_') {
        word.to_lowercase()
    } else {
        let lower = word.to_lowercase();
        let len = stem_str(&lower).len();
        let mut lower = lower;
        lower.truncate(len);
        lower
    }
}

/// Zero-allocation iterator yielding the parts of a camelCase or snake_case name.
struct Parts<'a> {
    name: &'a str,
    pos: usize,
    ascii: bool,
}

impl<'a> Parts<'a> {
    fn new(name: &'a str, ascii: bool) -> Self {
        Self { name, pos: 0, ascii }
    }
}

impl<'a> Iterator for Parts<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.ascii {
            let b = self.name.as_bytes();
            while self.pos < b.len() && b[self.pos] == b'_' {
                self.pos += 1;
            }
            if self.pos >= b.len() {
                return None;
            }
            let start = self.pos;
            let mut before = b[self.pos];
            self.pos += 1;
            while self.pos < b.len() {
                let c = b[self.pos];
                let next = b.get(self.pos + 1).copied().unwrap_or(b'_');
                // "HTTPServer" is HTTP and Server.
                if c == b'_' || c.is_ascii_uppercase() && (before.is_ascii_lowercase() || before.is_ascii_digit() || before.is_ascii_uppercase() && next.is_ascii_lowercase()) {
                    let part = &self.name[start..self.pos];
                    if c == b'_' {
                        self.pos += 1;
                    }
                    return Some(part);
                }
                before = c;
                self.pos += 1;
            }
            return Some(&self.name[start..]);
        }
        loop {
            if self.pos >= self.name.len() {
                return None;
            }
            let rest = &self.name[self.pos..];
            let mut chars = rest.char_indices().peekable();
            let (_, first) = chars.next()?;
            if first == '_' {
                self.pos += 1;
                continue;
            }
            let start = self.pos;
            let mut before = first;
            while let Some((off, c)) = chars.next() {
                let next = chars.peek().map_or('_', |&(_, nc)| nc);
                if c == '_' || c.is_uppercase() && (before.is_lowercase() || before.is_numeric() || before.is_uppercase() && next.is_lowercase()) {
                    let end = start + off;
                    let part = &self.name[start..end];
                    self.pos = end + usize::from(c == '_');
                    return Some(part);
                }
                before = c;
            }
            self.pos = self.name.len();
            return Some(&self.name[start..]);
        }
    }
}

/// `changed`, `For` and `You` of `changedForYou`.
pub fn parts(name: &str) -> Vec<&str> {
    Parts::new(name, name.is_ascii()).collect()
}

/// A word without its ending: always a prefix slice of `word`, with zero allocations. Rough, but
/// the same for everyone.
pub fn stem_str(word: &str) -> &str {
    if word.len() < 4 || !word.is_ascii() {
        return word;
    }
    let b = word.as_bytes();
    let n = b.len();
    if b[n - 1] == b's' && matches!(b[n - 2], b's' | b'u' | b'i') {
        return word;
    }
    let stem = match b[n - 1] {
        b's' => {
            if n >= 6 && &b[n - 3..] == b"ies" {
                &word[..n - 3]
            } else if n >= 7 && &b[n - 4..] == b"ings" {
                &word[..n - 4]
            } else if n >= 5 && b[n - 2] == b'e' {
                &word[..n - 2]
            } else {
                &word[..n - 1]
            }
        }
        b'g' if n >= 6 && &b[n - 3..] == b"ing" => &word[..n - 3],
        b'd' if n >= 5 && b[n - 2] == b'e' => &word[..n - 2],
        b'e' | b'y' => &word[..n - 1],
        _ => return word,
    };
    // "stopped" is "stop", but "called" is "call".
    match stem.as_bytes() {
        [.., _, a, last] if a == last && !b"lsz".contains(last) && matches!(b[n - 1], b'g' | b'd') => &stem[..stem.len() - 1],
        _ => stem,
    }
}

/// A word without its ending: always its beginning, so that it can be found in a text. Rough, but
/// the same for everyone.
pub fn stem(word: &str) -> String {
    stem_str(word).to_owned()
}

/// These are in every text and say nothing.
const EMPTY: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "has", "have", "how", "i", "if", "in", "is", "it", "its", "no", "not", "of", "on", "or", "so", "that",
    "the", "there", "this", "to", "us", "was", "we", "what", "when", "where", "which", "who", "why", "will", "with", "you",
];

pub fn says_nothing(word: &str) -> bool {
    if word.len() > 5 || !word.is_ascii() {
        return false;
    }
    let mut lower = [0u8; 5];
    for (dst, &src) in lower.iter_mut().zip(word.as_bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    let Ok(s) = std::str::from_utf8(&lower[..word.len()]) else { return false };
    EMPTY.binary_search(&s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_by_its_parts() {
        assert_eq!(of("changed_for_you nextJob HTTPServer2 x"), ["changed_for_you", "chang", "for", "you", "nextjob", "next", "job", "httpserver2", "http", "server2", "x"]);
        assert_eq!(of("_ -- 5.6"), ["5", "6"]);
        let (sentence, key) = ("somebody_who_comes_back_after_a_week_hears_only_of_what_is_still_open", "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
        assert_eq!(of(&format!("{sentence} {key}"))[..3], [sentence, "somebod", "who"]);
        assert_eq!(of(key), Vec::<String>::new());
    }

    #[test]
    fn a_word_is_found_in_its_other_forms() {
        for same in [&["land", "lands", "landing", "landed"][..], &["merge", "merges", "merged", "merging"], &["policy", "policies"], &["stop", "stopped", "stopping"], &["settle", "settled"], &["call", "calls", "called"], &["pass", "passed", "passing"]] {
            let stems: Vec<String> = same.iter().map(|word| stem(word)).collect();
            assert!(stems.iter().all(|s| *s == stems[0]), "{stems:?}");
            assert!(same.iter().all(|word| word.starts_with(&stems[0])));
        }
        assert_eq!(["status", "this", "class", "is", "über"].map(stem), ["status", "this", "class", "is", "über"]);
    }

    #[test]
    fn stem_handles_suffix_priority_double_consonants_and_boundaries() {
        let cases = [
            ("", ""),
            ("a", "a"),
            ("ab", "ab"),
            ("abc", "abc"),
            ("abcd", "abcd"),
            ("aies", "aie"),
            ("abies", "abi"),
            ("abcies", "abc"),
            ("dings", "ding"),
            ("abings", "abing"),
            ("abcings", "abc"),
            ("aied", "aied"),
            ("abced", "abc"),
            ("abing", "abing"),
            ("abbing", "ab"),
            ("stopped", "stop"),
            ("stopping", "stop"),
            ("running", "run"),
            ("pinned", "pin"),
            ("planned", "plan"),
            ("called", "call"),
            ("calling", "call"),
            ("passed", "pass"),
            ("passing", "pass"),
            ("buzzing", "buzz"),
            ("buzzed", "buzz"),
            ("classes", "class"),
            ("boxes", "box"),
            ("make", "mak"),
            ("city", "cit"),
            ("status", "status"),
            ("this", "this"),
            ("class", "class"),
            ("is", "is"),
            ("über", "über"),
            ("straße", "straße"),
        ];
        for (input, expected) in cases {
            assert_eq!(stem_str(input), expected, "stem_str({input:?})");
            assert_eq!(stem(input), expected, "stem({input:?})");
        }
    }

    #[test]
    fn collect_into_and_distinct_joined_and_says_nothing_match_reference() {
        let sample = "changed_for_you nextJob HTTPServer2 stopping called ΟΣ İ _foo foo_ 5.6";
        let expected: String = of(sample).into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(" ");
        assert_eq!(distinct_joined(sample, 100), expected);
        assert_eq!(distinct_joined(sample, 3), expected.split(' ').take(3).collect::<Vec<_>>().join(" "));
        assert_eq!(distinct_joined(sample, 0), "");
        let mut set = BTreeSet::new();
        collect_into(sample, &mut set);
        assert_eq!(set.into_iter().collect::<Vec<_>>().join(" "), expected);

        for word in EMPTY {
            assert!(says_nothing(word));
            assert!(says_nothing(&word.to_uppercase()));
        }
        assert!(!says_nothing("index"));
        assert!(!says_nothing(""));
        assert!(!says_nothing("über"));
        assert_eq!(wanted("HTTPServer2"), "httpserver2");
        assert_eq!(wanted("stopping"), "stop");
        assert_eq!(wanted("_foo"), "_foo");
    }

    #[test]
    fn parts_and_of_handle_acronyms_digits_underscores_and_unicode() {
        assert_eq!(parts(""), Vec::<&str>::new());
        assert_eq!(parts("___"), Vec::<&str>::new());
        assert_eq!(parts("_a_"), ["a"]);
        assert_eq!(parts("a__b"), ["a", "b"]);
        assert_eq!(parts("aBCd"), ["a", "B", "Cd"]);
        assert_eq!(parts("ABCd"), ["AB", "Cd"]);
        assert_eq!(parts("1A2B"), ["1", "A2", "B"]);
        assert_eq!(parts("XMLHttpRequest"), ["XML", "Http", "Request"]);
        assert_eq!(parts("getURLForID"), ["get", "URL", "For", "ID"]);
        assert_eq!(parts("überStraße"), ["über", "Straße"]);
        assert_eq!(parts("ÄÖÜä"), ["ÄÖ", "Üä"]);
        assert_eq!(parts("²Foo"), ["²", "Foo"]);

        // Greek final sigma and Turkish dotted capital I.
        assert_eq!(of("ΟΣ"), ["ος"]);
        assert_eq!(of("İ"), ["i\u{307}"]);
        assert_eq!(of("_foo foo_"), ["_foo", "foo", "foo_", "foo"]);
        assert_eq!(of("___"), Vec::<String>::new());
        assert_eq!(path_part("İ"), format!("{PATH}i_"));
        assert_eq!(path("src/a-b.rs"), format!("{PATH}_src_a_b_rs"));
    }
}
