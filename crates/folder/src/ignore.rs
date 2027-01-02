//! What `.gitignore` files say, exactly as Git understands them.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Arc, OnceLock};

/// Never worth keeping, or dangerous to share. A project's own file can say otherwise.
const DEFAULTS: &str = ".DS_Store\nnode_modules/\n__pycache__/\n.venv/\n.env\n.env.*\n!.env.example\n";

/// As many rules as count for one path. Nobody has that many on purpose, and with 100,000 of them a
/// look at 10,000 new files would take minutes.
pub const MOST_RULES: usize = 5000;

/// Path segments kept on the stack before falling back to a heap `Vec`.
const STACK_SEGS: usize = 128;

/// Sentinel bucket length marking an empty slot in [`ByteMap`].
const EMPTY_LEN: u32 = u32::MAX;

#[inline]
fn mix(a: u64, b: u64) -> u64 {
    let wide = (a as u128).wrapping_mul(b as u128);
    (wide as u64) ^ ((wide >> 64) as u64)
}

/// Per-process random hash secrets shared by every layer so basename and extension hashes are
/// computed once per lookup while staying immune to HashDoS on hostile `.gitignore` files.
#[inline]
fn hash_secrets() -> (u64, u64) {
    static SECRETS: OnceLock<(u64, u64)> = OnceLock::new();
    *SECRETS.get_or_init(|| {
        let state = RandomState::new();
        let s1 = state.hash_one(0xa076_1d64_78bd_642f_u64) | 1;
        let s2 = state.hash_one(0xe703_7ed1_a0b4_28db_u64) | 1;
        (s1, s2)
    })
}

#[inline]
fn read_u32(b: &[u8]) -> u64 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
}

#[inline]
fn read_u64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[inline]
fn fast_hash(bytes: &[u8], s1: u64, s2: u64) -> u64 {
    let len = bytes.len();
    let mut acc = s1 ^ (len as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    if len <= 16 {
        let (a, b) = if len >= 8 {
            (read_u64(&bytes[..8]), read_u64(&bytes[len - 8..]))
        } else if len >= 4 {
            (read_u32(&bytes[..4]), read_u32(&bytes[len - 4..]))
        } else if len > 0 {
            (((bytes[0] as u64) << 16) | ((bytes[len >> 1] as u64) << 8) | (bytes[len - 1] as u64), 0)
        } else {
            (0, 0)
        };
        return mix(a ^ acc, b ^ s2);
    }
    let mut rem = bytes;
    while rem.len() > 16 {
        acc = mix(read_u64(&rem[..8]) ^ acc, read_u64(&rem[8..16]) ^ s2);
        rem = &rem[16..];
    }
    mix(read_u64(&bytes[len - 16..len - 8]) ^ acc, read_u64(&bytes[len - 8..]) ^ s2)
}

#[derive(Clone, Copy)]
struct Bucket<V> {
    hash: u64,
    start: u32,
    len: u32,
    val: V,
}

/// Flat open-addressed byte-slice map backed by the layer's shared byte arena, avoiding per-key
/// heap allocations during `Ignore::with` and enabling cross-layer hash reuse during `ignores`.
struct ByteMap<V> {
    buckets: Vec<Bucket<V>>,
    len: usize,
    /// 256-bit presence filter for the first byte of non-empty keys, skipping probes on quick misses.
    first_byte: [u64; 4],
}

impl<V> Default for ByteMap<V> {
    fn default() -> Self {
        Self { buckets: Vec::new(), len: 0, first_byte: [0; 4] }
    }
}

impl<V: Copy + Default> ByteMap<V> {
    #[inline]
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn may_contain(&self, key: &[u8]) -> bool {
        !self.buckets.is_empty() && (key.is_empty() || class_has(&self.first_byte, key[0]))
    }

    #[inline]
    fn get(&self, arena: &[u8], key: &[u8], hash: u64) -> Option<V> {
        let cap = self.buckets.len();
        if cap == 0 {
            return None;
        }
        let mask = cap - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let b = &self.buckets[idx];
            if b.len == EMPTY_LEN {
                return None;
            }
            if b.hash == hash && b.len as usize == key.len() {
                let start = b.start as usize;
                if &arena[start..start + key.len()] == key {
                    return Some(b.val);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    /// Returns a mutable reference to the value for `key`, inserting `V::default()` if absent, or
    /// `None` if appending `key` to `arena` would overflow `u32`.
    fn entry_mut(&mut self, arena: &mut Vec<u8>, key: &[u8], hash: u64) -> Option<&mut V> {
        if self.buckets.is_empty() {
            self.grow(8);
        } else if (self.len + 1) * 10 >= self.buckets.len() * 6 {
            self.grow(self.buckets.len() * 2);
        }
        let mask = self.buckets.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let b = &self.buckets[idx];
            if b.len == EMPTY_LEN {
                if arena.len().checked_add(key.len())? >= EMPTY_LEN as usize {
                    return None;
                }
                let start = arena.len() as u32;
                arena.extend_from_slice(key);
                if let Some(&first) = key.first() {
                    self.first_byte[(first >> 6) as usize] |= 1u64 << (first & 63);
                }
                self.buckets[idx] = Bucket { hash, start, len: key.len() as u32, val: V::default() };
                self.len += 1;
                return Some(&mut self.buckets[idx].val);
            }
            if b.hash == hash && b.len as usize == key.len() {
                let start = b.start as usize;
                if &arena[start..start + key.len()] == key {
                    return Some(&mut self.buckets[idx].val);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn grow(&mut self, new_cap: usize) {
        let mut next = vec![Bucket { hash: 0, start: 0, len: EMPTY_LEN, val: V::default() }; new_cap];
        let mask = new_cap - 1;
        for b in &self.buckets {
            if b.len == EMPTY_LEN {
                continue;
            }
            let mut idx = (b.hash as usize) & mask;
            while next[idx].len != EMPTY_LEN {
                idx = (idx + 1) & mask;
            }
            next[idx] = *b;
        }
        self.buckets = next;
    }
}

/// Highest matching rule in a bucket, separated by whether the target is a directory.
/// Each field packs `(rule_index_1_based << 1) | negated`, with `0` meaning no match, so integer
/// `max` preserves exact last-match-wins precedence and carries the negation flag in bit 0.
#[derive(Clone, Copy, Default)]
struct Match {
    /// Highest matching rule that applies to both files and directories (`!only_dirs`).
    any: u32,
    /// Highest matching rule that applies to directories (always `>= any`).
    dir: u32,
}

impl Match {
    fn record(&mut self, code: u32, only_dirs: bool) {
        self.dir = self.dir.max(code);
        if !only_dirs {
            self.any = self.any.max(code);
        }
    }

    #[inline]
    fn get(self, is_dir: bool) -> u32 {
        if is_dir { self.dir } else { self.any }
    }
}

/// What sits at an indexed basename/extension/trie entry: the highest direct match plus the head of
/// a descending-rank linked list of complex fallback rules that require this anchor (`0` = none).
#[derive(Clone, Copy, Default)]
struct Slot {
    direct: Match,
    fallback: u32,
}

impl Slot {
    #[inline]
    fn is_set(self) -> bool {
        self.direct.dir != 0 || self.fallback != 0
    }
}

/// One compressed edge in a [`RadixTrie`]. Storing all edges in a flat arena avoids per-node heap
/// allocations and keeps node count `<= 2 * rules` even for hostile long patterns.
struct TrieNode {
    /// Dispatch byte: first byte of the edge for prefix tries, last byte for suffix tries.
    key: u8,
    /// Forward-ordered edge bytes in `RadixTrie::bytes[start..start + len]`.
    start: u32,
    len: u32,
    slot: Slot,
    /// 1-based node index of the first child (`0` = none).
    first_child: u32,
    /// 1-based node index of the next sibling (`0` = none).
    next_sibling: u32,
}

impl TrieNode {
    fn empty() -> Self {
        Self { key: 0, start: 0, len: 0, slot: Slot::default(), first_child: 0, next_sibling: 0 }
    }
}

/// Compact radix trie supporting both prefix (left-to-right) and suffix (right-to-left) matching
/// with an O(1) root jump table and zero per-node heap allocations.
#[derive(Default)]
struct RadixTrie {
    nodes: Vec<TrieNode>,
    bytes: Vec<u8>,
    root: Option<Box<[u32; 256]>>,
}

impl RadixTrie {
    #[inline]
    fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Inserts `key` and returns its mutable [`Slot`], or `None` if the byte pool would overflow `u32`.
    fn entry(&mut self, mut rem: &[u8], is_suffix: bool) -> Option<&mut Slot> {
        if self.bytes.len().checked_add(rem.len())? > u32::MAX as usize {
            return None;
        }
        if self.nodes.is_empty() {
            self.nodes.push(TrieNode::empty());
            self.root = Some(Box::new([0; 256]));
        }
        let mut cur = 0usize;
        while !rem.is_empty() {
            let dispatch = if is_suffix { rem[rem.len() - 1] } else { rem[0] };
            let child = if cur == 0 {
                self.root.as_ref().expect("root allocated above")[dispatch as usize] as usize
            } else {
                let mut c = self.nodes[cur].first_child as usize;
                while c != 0 && self.nodes[c].key != dispatch {
                    c = self.nodes[c].next_sibling as usize;
                }
                c
            };
            if child == 0 {
                let start = self.bytes.len() as u32;
                let len = rem.len() as u32;
                self.bytes.extend_from_slice(rem);
                let new_idx = self.nodes.len() as u32;
                let next_sibling = if cur == 0 { 0 } else { self.nodes[cur].first_child };
                self.nodes.push(TrieNode { key: dispatch, start, len, slot: Slot::default(), first_child: 0, next_sibling });
                if cur == 0 {
                    self.root.as_mut().expect("root allocated above")[dispatch as usize] = new_idx;
                } else {
                    self.nodes[cur].first_child = new_idx;
                }
                return Some(&mut self.nodes[new_idx as usize].slot);
            }

            let c_start = self.nodes[child].start as usize;
            let c_len = self.nodes[child].len as usize;
            let edge = &self.bytes[c_start..c_start + c_len];
            let common = if is_suffix {
                rem.iter().rev().zip(edge.iter().rev()).take_while(|(a, b)| a == b).count()
            } else {
                rem.iter().zip(edge.iter()).take_while(|(a, b)| a == b).count()
            };

            if common == c_len {
                rem = if is_suffix { &rem[..rem.len() - common] } else { &rem[common..] };
                cur = child;
                continue;
            }

            // Split `child` in place so its parent link and `next_sibling` stay untouched.
            let (shared_start, old_tail_start, old_tail_len, old_tail_key, rem_tail) = if is_suffix {
                let old_len = c_len - common;
                (c_start + old_len, c_start, old_len, self.bytes[c_start + old_len - 1], &rem[..rem.len() - common])
            } else {
                let old_start = c_start + common;
                (c_start, old_start, c_len - common, self.bytes[old_start], &rem[common..])
            };

            let split_idx = self.nodes.len() as u32;
            let old_slot = self.nodes[child].slot;
            let old_first = self.nodes[child].first_child;
            self.nodes.push(TrieNode {
                key: old_tail_key,
                start: old_tail_start as u32,
                len: old_tail_len as u32,
                slot: old_slot,
                first_child: old_first,
                next_sibling: 0,
            });
            self.nodes[child].start = shared_start as u32;
            self.nodes[child].len = common as u32;
            self.nodes[child].slot = Slot::default();
            self.nodes[child].first_child = split_idx;

            if rem_tail.is_empty() {
                return Some(&mut self.nodes[child].slot);
            }
            let new_start = self.bytes.len() as u32;
            let new_len = rem_tail.len() as u32;
            let new_key = if is_suffix { rem_tail[rem_tail.len() - 1] } else { rem_tail[0] };
            self.bytes.extend_from_slice(rem_tail);
            let new_idx = self.nodes.len() as u32;
            self.nodes.push(TrieNode {
                key: new_key,
                start: new_start,
                len: new_len,
                slot: Slot::default(),
                first_child: 0,
                next_sibling: split_idx,
            });
            self.nodes[child].first_child = new_idx;
            return Some(&mut self.nodes[new_idx as usize].slot);
        }
        Some(&mut self.nodes[cur].slot)
    }

    /// Visits every populated [`Slot`] along the prefix or suffix path matching `rem`.
    #[inline]
    fn visit(&self, mut rem: &[u8], is_suffix: bool, mut on_slot: impl FnMut(Slot)) {
        let Some(root) = self.root.as_deref() else { return };
        if self.nodes[0].slot.is_set() {
            on_slot(self.nodes[0].slot);
        }
        if rem.is_empty() {
            return;
        }
        let dispatch = if is_suffix { rem[rem.len() - 1] } else { rem[0] };
        let mut cur = root[dispatch as usize] as usize;
        while cur != 0 {
            let node = &self.nodes[cur];
            let edge = &self.bytes[node.start as usize..node.start as usize + node.len as usize];
            rem = if is_suffix {
                let Some(rest) = rem.strip_suffix(edge) else { return };
                rest
            } else {
                let Some(rest) = rem.strip_prefix(edge) else { return };
                rest
            };
            if node.slot.is_set() {
                on_slot(node.slot);
            }
            if rem.is_empty() {
                return;
            }
            let next_byte = if is_suffix { rem[rem.len() - 1] } else { rem[0] };
            let mut child = node.first_child as usize;
            cur = 0;
            while child != 0 {
                let c = &self.nodes[child];
                if c.key == next_byte {
                    cur = child;
                    break;
                }
                child = c.next_sibling as usize;
            }
        }
    }
}

/// The rules of one file, indexed by pattern shape, on top of those from the directories above it.
pub struct Ignore {
    above: Option<Arc<Ignore>>,
    /// How much of a path belongs to the directory that the file lies in.
    prefix: usize,
    /// How many rules there still can be further down.
    room: usize,
    /// Some were left out.
    pub is_cut: bool,
    /// Rules that fit every path (`*`, `**`, `/**`, `**/`, `/**/`).
    match_all: Match,
    /// Shared byte arena storing all keys for this layer's `ByteMap`s in one contiguous buffer.
    arena: Vec<u8>,
    /// Exact unanchored basenames (`node_modules`, `**/dist`), plus complex rules anchored to an
    /// exact final segment (`a/**/b`).
    exact_name: ByteMap<Slot>,
    /// Unanchored single-dot extensions (`*.log`, `**/*.pyc`), keyed by bytes after the dot, plus
    /// complex rules ending in `.ext`.
    exact_ext: ByteMap<Slot>,
    /// Unanchored `*literal` suffixes with internal dots or no leading dot (`*.min.js`, `*~`),
    /// plus complex rules anchored on a literal suffix.
    suffix_trie: RadixTrie,
    /// Unanchored `literal*` prefixes (`.env.*`, `tmp_*`), plus complex rules anchored on a
    /// literal prefix.
    prefix_trie: RadixTrie,
    /// Anchored exact paths (`/foo`, `a/b/c`, `a//b`).
    exact_path: ByteMap<Match>,
    /// Whether `exact_path` contains any multi-segment path (so nested paths can skip it if false).
    has_multi_exact_path: bool,
    /// Anchored literal subtrees (`a/**`, `vendor/cache/**`), stored with a trailing `/`.
    subtree_trie: RadixTrie,
    /// Multi-segment fallback rules with no literal basename anchor, keyed by exact first segment.
    fallback_first_seg: ByteMap<u32>,
    /// Remaining unindexed fallback rules, linked in descending `code` order (`0` = none).
    fallback_unindexed: u32,
    /// Arena of complex fallback rules referenced by 1-based linked-list indices.
    fallbacks: Vec<Fallback>,
}

struct Fallback {
    /// Packed `(rule_index_1_based << 1) | negated`.
    code: u32,
    only_dirs: bool,
    /// Next 1-based fallback index in the same anchor bucket (`0` = end), always with smaller `code`.
    next: u32,
    kind: FallbackKind,
}

enum FallbackKind {
    Single { anchored: bool, pieces: Box<[Piece]> },
    Multi(Box<[Part]>),
}

enum Part {
    /// `**`: any number of directories.
    Any,
    Name(Box<[Piece]>),
}

/// One step of a file-name glob. Merging consecutive literal bytes and boxing the 256-bit class
/// table keeps every piece compact instead of paying 32 bytes per literal character.
#[derive(PartialEq)]
enum Piece {
    Lit(Box<[u8]>),
    /// `?`
    One,
    /// `*`
    Many,
    /// `[...]` compiled into a 256-bit byte membership bitmap.
    Class(Box<[u64; 4]>),
}

/// Splits `rel` on `/` into a stack buffer for paths up to 128 segments, spilling to a `Vec` only
/// for deeper paths, and passes the slice to `run`.
fn with_segments<'a, R>(rel: &'a [u8], run: impl FnOnce(&[&'a [u8]]) -> R) -> R {
    let mut stack = [&b""[..]; STACK_SEGS];
    let mut len = 0;
    let mut iter = rel.split(|&c| c == b'/');
    for seg in iter.by_ref() {
        if len < STACK_SEGS {
            stack[len] = seg;
            len += 1;
        } else {
            let mut heap = Vec::with_capacity(STACK_SEGS + 16);
            heap.extend_from_slice(&stack);
            heap.push(seg);
            heap.extend(iter);
            return run(&heap);
        }
    }
    run(&stack[..len])
}

impl Ignore {
    pub fn defaults() -> Arc<Ignore> {
        static BASE: OnceLock<Arc<Ignore>> = OnceLock::new();
        BASE.get_or_init(|| Arc::new(Ignore::build(None, 0, MOST_RULES, DEFAULTS.as_bytes(), false))).clone()
    }

    /// Adds the rules of a file in the directory `dir`, which is "" or ends with a slash.
    pub fn with(self: &Arc<Ignore>, dir: &str, text: &[u8]) -> Arc<Ignore> {
        Arc::new(Ignore::build(Some(self.clone()), dir.len(), self.room, text, true))
    }

    fn build(above: Option<Arc<Ignore>>, prefix: usize, room: usize, text: &[u8], count_room: bool) -> Ignore {
        let (s1, s2) = hash_secrets();
        let mut layer = Ignore {
            above,
            prefix,
            room,
            is_cut: false,
            match_all: Match::default(),
            arena: Vec::with_capacity(text.len().min(64 * 1024)),
            exact_name: ByteMap::default(),
            exact_ext: ByteMap::default(),
            suffix_trie: RadixTrie::default(),
            prefix_trie: RadixTrie::default(),
            exact_path: ByteMap::default(),
            has_multi_exact_path: false,
            subtree_trie: RadixTrie::default(),
            fallback_first_seg: ByteMap::default(),
            fallback_unindexed: 0,
            fallbacks: Vec::new(),
        };
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
        let mut count = 0usize;
        for line in text.split(|c| *c == b'\n') {
            let Some(parsed) = parse_line(line) else { continue };
            if count == room {
                layer.is_cut = true;
                break;
            }
            let code = ((count as u32 + 1) << 1) | (parsed.negated as u32);
            layer.insert_parsed(parsed, code, s1, s2);
            count += 1;
        }
        if count_room {
            layer.room = room - count;
        }
        layer
    }

    fn insert_parsed(&mut self, parsed: Parsed<'_>, code: u32, s1: u64, s2: u64) {
        let only_dirs = parsed.only_dirs;
        match parsed.shape {
            ParsedShape::ExactName(name) => self.record_exact_name(name, code, only_dirs, s1, s2),
            ParsedShape::ExactPath { path, multi } => self.record_exact_path(path, multi, code, only_dirs, s1, s2),
            ParsedShape::Suffix(suf) => self.insert_suffix_direct(suf, code, only_dirs, s1, s2),
            ParsedShape::Prefix(pre) => self.insert_prefix_direct(pre, code, only_dirs),
            ParsedShape::Subtree(pre_slash) => {
                if let Some(slot) = self.subtree_trie.entry(pre_slash, false) {
                    slot.direct.record(code, only_dirs);
                } else {
                    let mut parts: Vec<Part> = pre_slash[..pre_slash.len() - 1]
                        .split(|&c| c == b'/')
                        .map(|s| Part::Name(if s.is_empty() { Box::new([]) } else { Box::new([Piece::Lit(s.into())]) }))
                        .collect();
                    parts.push(Part::Any);
                    self.push_unindexed(code, only_dirs, FallbackKind::Multi(parts.into_boxed_slice()));
                }
            }
            ParsedShape::General { mut parts, mut anchored } => {
                // `**/pattern` matches any path whose final segment fits `pattern`.
                if parts.len() == 2 && matches!(parts[0], Part::Any) && matches!(parts[1], Part::Name(_)) {
                    let tail = parts.pop().expect("len == 2");
                    parts.clear();
                    parts.push(tail);
                    anchored = false;
                }

                // Match-all rules (`/**`, `/**/`, `*`, `**`, `**/`).
                if matches!(parts.as_slice(), [Part::Any])
                    || (!anchored && matches!(parts.as_slice(), [Part::Name(p)] if matches!(&**p, [Piece::Many])))
                {
                    self.match_all.record(code, only_dirs);
                    return;
                }

                // Unanchored single-segment rules.
                if !anchored && parts.len() == 1 {
                    let Part::Name(pieces) = parts.pop().expect("len == 1") else { return };
                    match &*pieces {
                        [] => self.record_exact_name(b"", code, only_dirs, s1, s2),
                        [Piece::Lit(lit)] => self.record_exact_name(lit, code, only_dirs, s1, s2),
                        [Piece::Many, Piece::Lit(suf)] => self.insert_suffix_direct(suf, code, only_dirs, s1, s2),
                        [Piece::Lit(pre), Piece::Many] => self.insert_prefix_direct(pre, code, only_dirs),
                        _ => self.insert_fallback(code, only_dirs, FallbackKind::Single { anchored: false, pieces }, s1, s2),
                    }
                    return;
                }

                // Anchored exact paths (every segment is literal, possibly empty).
                if anchored && let Some(joined) = all_literal_path(&parts, false) {
                    self.record_exact_path(&joined, parts.len() > 1, code, only_dirs, s1, s2);
                    return;
                }

                // Anchored literal subtrees (`a/b/**`).
                if anchored
                    && parts.len() >= 2
                    && matches!(parts.last(), Some(Part::Any))
                    && let Some(joined) = all_literal_path(&parts[..parts.len() - 1], true)
                    && let Some(slot) = self.subtree_trie.entry(&joined, false)
                {
                    slot.direct.record(code, only_dirs);
                    return;
                }

                // Complex fallback rule (single-segment anchored or multi-segment).
                let kind = if parts.len() == 1 {
                    let Part::Name(pieces) = parts.pop().expect("len == 1") else { return };
                    FallbackKind::Single { anchored, pieces }
                } else {
                    FallbackKind::Multi(parts.into_boxed_slice())
                };
                self.insert_fallback(code, only_dirs, kind, s1, s2);
            }
        }
    }

    fn record_exact_name(&mut self, name: &[u8], code: u32, only_dirs: bool, s1: u64, s2: u64) {
        let hash = fast_hash(name, s1, s2);
        if let Some(slot) = self.exact_name.entry_mut(&mut self.arena, name, hash) {
            slot.direct.record(code, only_dirs);
        } else {
            let pieces: Box<[Piece]> = if name.is_empty() { Box::new([]) } else { Box::new([Piece::Lit(name.into())]) };
            self.push_unindexed(code, only_dirs, FallbackKind::Single { anchored: false, pieces });
        }
    }

    fn record_exact_path(&mut self, path: &[u8], multi: bool, code: u32, only_dirs: bool, s1: u64, s2: u64) {
        let hash = fast_hash(path, s1, s2);
        if let Some(hit) = self.exact_path.entry_mut(&mut self.arena, path, hash) {
            self.has_multi_exact_path |= multi;
            hit.record(code, only_dirs);
        } else if multi {
            let parts: Vec<Part> = path
                .split(|&c| c == b'/')
                .map(|s| Part::Name(if s.is_empty() { Box::new([]) } else { Box::new([Piece::Lit(s.into())]) }))
                .collect();
            self.push_unindexed(code, only_dirs, FallbackKind::Multi(parts.into_boxed_slice()));
        } else {
            let pieces: Box<[Piece]> = if path.is_empty() { Box::new([]) } else { Box::new([Piece::Lit(path.into())]) };
            self.push_unindexed(code, only_dirs, FallbackKind::Single { anchored: true, pieces });
        }
    }

    fn insert_suffix_direct(&mut self, suf: &[u8], code: u32, only_dirs: bool, s1: u64, s2: u64) {
        if let Some(ext) = simple_extension(suf) {
            let hash = fast_hash(ext, s1, s2);
            if let Some(slot) = self.exact_ext.entry_mut(&mut self.arena, ext, hash) {
                slot.direct.record(code, only_dirs);
                return;
            }
        } else if let Some(slot) = self.suffix_trie.entry(suf, true) {
            slot.direct.record(code, only_dirs);
            return;
        }
        let pieces = Box::new([Piece::Many, Piece::Lit(suf.into())]);
        self.push_unindexed(code, only_dirs, FallbackKind::Single { anchored: false, pieces });
    }

    fn insert_prefix_direct(&mut self, pre: &[u8], code: u32, only_dirs: bool) {
        if let Some(slot) = self.prefix_trie.entry(pre, false) {
            slot.direct.record(code, only_dirs);
        } else {
            let pieces = Box::new([Piece::Lit(pre.into()), Piece::Many]);
            self.push_unindexed(code, only_dirs, FallbackKind::Single { anchored: false, pieces });
        }
    }

    fn insert_fallback(&mut self, code: u32, only_dirs: bool, kind: FallbackKind, s1: u64, s2: u64) {
        let id = self.push_fallback(code, only_dirs, 0, kind);
        let fb_idx = id as usize - 1;
        let prev = match &self.fallbacks[fb_idx].kind {
            FallbackKind::Single { pieces, .. } => {
                attach_anchor(choose_name_anchor(pieces), id, s1, s2, &mut self.arena, &mut self.exact_name, &mut self.exact_ext, &mut self.prefix_trie, &mut self.suffix_trie, &mut self.fallback_unindexed)
            }
            FallbackKind::Multi(parts) => {
                let anchor = match parts.last() {
                    Some(Part::Name(pieces)) => choose_name_anchor(pieces),
                    _ => NameAnchor::None,
                };
                if !matches!(anchor, NameAnchor::None) {
                    attach_anchor(anchor, id, s1, s2, &mut self.arena, &mut self.exact_name, &mut self.exact_ext, &mut self.prefix_trie, &mut self.suffix_trie, &mut self.fallback_unindexed)
                } else if let Some(Part::Name(first_pieces)) = parts.first()
                    && let Some(first_lit) = exact_literal(first_pieces)
                    && let Some(head) = self.fallback_first_seg.entry_mut(&mut self.arena, first_lit, fast_hash(first_lit, s1, s2))
                {
                    std::mem::replace(head, id)
                } else {
                    std::mem::replace(&mut self.fallback_unindexed, id)
                }
            }
        };
        self.fallbacks[fb_idx].next = prev;
    }

    fn push_unindexed(&mut self, code: u32, only_dirs: bool, kind: FallbackKind) {
        let next = self.fallback_unindexed;
        let id = self.push_fallback(code, only_dirs, next, kind);
        self.fallback_unindexed = id;
    }

    fn push_fallback(&mut self, code: u32, only_dirs: bool, next: u32, kind: FallbackKind) -> u32 {
        self.fallbacks.push(Fallback { code, only_dirs, next, kind });
        self.fallbacks.len() as u32
    }

    /// The last rule that fits decides, and a file further down comes before one further up.
    pub fn ignores(&self, path: &str, is_dir: bool) -> bool {
        let (s1, s2) = hash_secrets();
        let bytes = path.as_bytes();
        let last_slash = bytes.iter().rposition(|&b| b == b'/');
        let name = match last_slash {
            Some(i) => &bytes[i + 1..],
            None => bytes,
        };
        let name_hash = fast_hash(name, s1, s2);
        let ext = name.iter().rposition(|&b| b == b'.').map(|i| {
            let ext = &name[i + 1..];
            (ext, fast_hash(ext, s1, s2))
        });
        let mut layer = Some(self);
        while let Some(l) = layer {
            if let Some(code) = l.best_match(bytes, last_slash, name, name_hash, ext, is_dir, s1, s2) {
                return code & 1 == 0;
            }
            layer = l.above.as_deref();
        }
        false
    }

    fn best_match(
        &self,
        bytes: &[u8],
        last_slash: Option<usize>,
        name: &[u8],
        name_hash: u64,
        ext: Option<(&[u8], u64)>,
        is_dir: bool,
        s1: u64,
        s2: u64,
    ) -> Option<u32> {
        let mut best = self.match_all.get(is_dir);
        let is_single = last_slash.is_none_or(|i| i < self.prefix);
        let rel = bytes.get(self.prefix..).unwrap_or_default();

        let mut pending = [0u32; 8];
        let mut pending_len = 0usize;
        let mut pending_extra: Vec<u32> = Vec::new();
        let mut push_pending = |head: u32| {
            if head != 0 {
                if pending_len < pending.len() {
                    pending[pending_len] = head;
                    pending_len += 1;
                } else {
                    pending_extra.push(head);
                }
            }
        };

        if self.exact_name.may_contain(name)
            && let Some(slot) = self.exact_name.get(&self.arena, name, name_hash)
        {
            best = best.max(slot.direct.get(is_dir));
            push_pending(slot.fallback);
        }
        if let Some((ext, ext_hash)) = ext
            && self.exact_ext.may_contain(ext)
            && let Some(slot) = self.exact_ext.get(&self.arena, ext, ext_hash)
        {
            best = best.max(slot.direct.get(is_dir));
            push_pending(slot.fallback);
        }
        if !self.prefix_trie.is_empty() {
            self.prefix_trie.visit(name, false, |slot| {
                best = best.max(slot.direct.get(is_dir));
                push_pending(slot.fallback);
            });
        }
        if !self.suffix_trie.is_empty() {
            self.suffix_trie.visit(name, true, |slot| {
                best = best.max(slot.direct.get(is_dir));
                push_pending(slot.fallback);
            });
        }
        if (is_single || self.has_multi_exact_path)
            && self.exact_path.may_contain(rel)
            && let Some(hit) = self.exact_path.get(&self.arena, rel, if is_single && rel.len() == name.len() { name_hash } else { fast_hash(rel, s1, s2) })
        {
            best = best.max(hit.get(is_dir));
        }
        if !is_single && !self.subtree_trie.is_empty() {
            self.subtree_trie.visit(rel, false, |slot| {
                best = best.max(slot.direct.get(is_dir));
            });
        }
        if !self.fallback_first_seg.is_empty() {
            let first = match rel.iter().position(|&b| b == b'/') {
                Some(i) => &rel[..i],
                None => rel,
            };
            if self.fallback_first_seg.may_contain(first)
                && let Some(head) = self.fallback_first_seg.get(&self.arena, first, fast_hash(first, s1, s2))
            {
                push_pending(head);
            }
        }
        if self.fallback_unindexed != 0 {
            push_pending(self.fallback_unindexed);
        }

        if pending_len > 0 {
            best = self.eval_fallbacks(&pending[..pending_len], &pending_extra, best, rel, is_single, name, is_dir);
        }
        (best != 0).then_some(best)
    }

    /// Walks candidate fallback lists in descending `code` order, splitting `rel` on the stack at
    /// most once and only when a multi-part rule can actually beat `best`.
    fn eval_fallbacks(&self, heads: &[u32], extra: &[u32], mut best: u32, rel: &[u8], is_single: bool, name: &[u8], is_dir: bool) -> u32 {
        let mut need_multi: Option<(usize, u32)> = None;
        for (list_idx, &head) in heads.iter().chain(extra.iter()).enumerate() {
            let mut id = head;
            while id != 0 {
                let fb = &self.fallbacks[id as usize - 1];
                if fb.code <= best {
                    break;
                }
                if !is_dir && fb.only_dirs {
                    id = fb.next;
                    continue;
                }
                match &fb.kind {
                    FallbackKind::Single { anchored, pieces } => {
                        if (!*anchored || is_single) && name_fits(pieces, name) {
                            best = fb.code;
                            break;
                        }
                    }
                    FallbackKind::Multi(parts) => {
                        // Filter on the final segment before paying for segment splitting.
                        if matches!(parts.last(), Some(Part::Name(pieces)) if !name_fits(pieces, name)) {
                            id = fb.next;
                            continue;
                        }
                        need_multi = Some((list_idx, id));
                        break;
                    }
                }
                id = fb.next;
            }
            if need_multi.is_some() {
                break;
            }
        }

        let Some((start_list, start_id)) = need_multi else { return best };
        with_segments(rel, |inside| {
            for (list_idx, &head) in heads.iter().chain(extra.iter()).enumerate().skip(start_list) {
                let mut id = if list_idx == start_list { start_id } else { head };
                while id != 0 {
                    let fb = &self.fallbacks[id as usize - 1];
                    if fb.code <= best {
                        break;
                    }
                    if !is_dir && fb.only_dirs {
                        id = fb.next;
                        continue;
                    }
                    let fits = match &fb.kind {
                        FallbackKind::Single { anchored, pieces } => (!*anchored || is_single) && name_fits(pieces, name),
                        FallbackKind::Multi(parts) => fits_multi(parts, inside),
                    };
                    if fits {
                        best = fb.code;
                        break;
                    }
                    id = fb.next;
                }
            }
            best
        })
    }
}

enum NameAnchor<'a> {
    None,
    Exact(&'a [u8]),
    Ext(&'a [u8]),
    Prefix(&'a [u8]),
    Suffix(&'a [u8]),
}

fn attach_anchor(
    anchor: NameAnchor<'_>,
    id: u32,
    s1: u64,
    s2: u64,
    arena: &mut Vec<u8>,
    exact_name: &mut ByteMap<Slot>,
    exact_ext: &mut ByteMap<Slot>,
    prefix_trie: &mut RadixTrie,
    suffix_trie: &mut RadixTrie,
    fallback_unindexed: &mut u32,
) -> u32 {
    match anchor {
        NameAnchor::Exact(lit) => {
            if let Some(slot) = exact_name.entry_mut(arena, lit, fast_hash(lit, s1, s2)) {
                return std::mem::replace(&mut slot.fallback, id);
            }
        }
        NameAnchor::Ext(ext) => {
            if let Some(slot) = exact_ext.entry_mut(arena, ext, fast_hash(ext, s1, s2)) {
                return std::mem::replace(&mut slot.fallback, id);
            }
        }
        NameAnchor::Prefix(pre) => {
            if let Some(slot) = prefix_trie.entry(pre, false) {
                return std::mem::replace(&mut slot.fallback, id);
            }
        }
        NameAnchor::Suffix(suf) => {
            if let Some(slot) = suffix_trie.entry(suf, true) {
                return std::mem::replace(&mut slot.fallback, id);
            }
        }
        NameAnchor::None => {}
    }
    std::mem::replace(fallback_unindexed, id)
}

fn exact_literal(pieces: &[Piece]) -> Option<&[u8]> {
    match pieces {
        [] => Some(b""),
        [Piece::Lit(lit)] => Some(lit),
        _ => None,
    }
}

/// Picks the most selective literal anchor implied by `pieces` (exact name, longer prefix, or suffix).
fn choose_name_anchor(pieces: &[Piece]) -> NameAnchor<'_> {
    if let Some(lit) = exact_literal(pieces) {
        return NameAnchor::Exact(lit);
    }
    let pre = match pieces.first() {
        Some(Piece::Lit(s)) => &**s,
        _ => b"",
    };
    let suf = match pieces.last() {
        Some(Piece::Lit(s)) => &**s,
        _ => b"",
    };
    if !pre.is_empty() && pre.len() >= suf.len() {
        NameAnchor::Prefix(pre)
    } else if !suf.is_empty() {
        if let Some(ext) = simple_extension(suf) {
            NameAnchor::Ext(ext)
        } else {
            NameAnchor::Suffix(suf)
        }
    } else {
        NameAnchor::None
    }
}

fn simple_extension(suf: &[u8]) -> Option<&[u8]> {
    let ext = suf.strip_prefix(b".")?;
    (!ext.contains(&b'.')).then_some(ext)
}

fn all_literal_path(parts: &[Part], trailing_slash: bool) -> Option<Vec<u8>> {
    let mut total = parts.len().saturating_sub(1) + trailing_slash as usize;
    for part in parts {
        let Part::Name(pieces) = part else { return None };
        total += exact_literal(pieces)?.len();
    }
    let mut out = Vec::with_capacity(total);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push(b'/');
        }
        let Part::Name(pieces) = part else { return None };
        out.extend_from_slice(exact_literal(pieces)?);
    }
    if trailing_slash {
        out.push(b'/');
    }
    Some(out)
}

fn fits_multi(parts: &[Part], path: &[&[u8]]) -> bool {
    let is_any = |part: &Part| matches!(part, Part::Any);
    // At the end `**` stands for everything inside, but not for the directory itself.
    rest_parts(parts, path, is_any, |part, seg| matches!(part, Part::Name(pieces) if name_fits(pieces, seg))).is_some_and(<[Part]>::is_empty)
}

fn class_has(bits: &[u64; 4], c: u8) -> bool {
    (bits[(c >> 6) as usize] >> (c & 63)) & 1 != 0
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    if haystack.len() < needle.len() {
        return false;
    }
    let last = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last {
        let Some(off) = haystack[i..=last].iter().position(|&b| b == first) else { return false };
        let at = i + off;
        if haystack[at + 1..].starts_with(rest) {
            return true;
        }
        i = at + 1;
    }
    false
}

fn name_fits(pieces: &[Piece], name: &[u8]) -> bool {
    match pieces {
        [] => return name.is_empty(),
        [Piece::Lit(lit)] => return name == &**lit,
        [Piece::Many] => return true,
        [Piece::Many, Piece::Lit(suf)] => return name.ends_with(suf),
        [Piece::Lit(pre), Piece::Many] => return name.starts_with(pre),
        [Piece::Lit(pre), Piece::Many, Piece::Lit(suf)] => {
            return name.len() >= pre.len() + suf.len() && name.starts_with(pre) && name.ends_with(suf);
        }
        [Piece::Many, Piece::Lit(mid), Piece::Many] => return contains_bytes(name, mid),
        _ => {}
    }
    let (mut p, mut t) = (0, 0);
    let mut wild: Option<(usize, usize)> = None;
    while t < name.len() {
        match pieces.get(p) {
            Some(Piece::Many) => {
                p += 1;
                if p == pieces.len() {
                    return true;
                }
                wild = Some((p, t));
            }
            Some(Piece::Lit(lit)) if name[t..].starts_with(lit) => {
                p += 1;
                t += lit.len();
            }
            Some(Piece::One) => {
                p += 1;
                t += 1;
            }
            Some(Piece::Class(bits)) if class_has(bits, name[t]) => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, from)) = wild else { return false };
                let next = from + 1;
                (wild, p, t) = (Some((after, next)), after, next);
            }
        }
    }
    pieces[p..].iter().all(|piece| matches!(piece, Piece::Many))
}

/// What is left of a pattern when all of `text` is used up, or `None` if it doesn't fit. If something
/// doesn't fit, the last wildcard takes one more and it goes on from there, so this is never slow.
fn rest_parts<'p>(pattern: &'p [Part], text: &[&[u8]], is_wild: impl Fn(&Part) -> bool, fits: impl Fn(&Part, &&[u8]) -> bool) -> Option<&'p [Part]> {
    let (mut p, mut t) = (0, 0);
    let mut wild: Option<(usize, usize)> = None;
    while t < text.len() {
        if pattern.get(p).is_some_and(&is_wild) {
            (wild, p) = (Some((p + 1, t)), p + 1);
            if p == pattern.len() {
                break;
            }
        } else if pattern.get(p).is_some_and(|piece| fits(piece, &text[t])) {
            (p, t) = (p + 1, t + 1);
        } else {
            let (after, from) = wild?;
            (wild, p, t) = (Some((after, from + 1)), after, from + 1);
        }
    }
    Some(&pattern[p..])
}

struct Parsed<'a> {
    negated: bool,
    only_dirs: bool,
    shape: ParsedShape<'a>,
}

enum ParsedShape<'a> {
    ExactName(&'a [u8]),
    ExactPath { path: &'a [u8], multi: bool },
    Suffix(&'a [u8]),
    Prefix(&'a [u8]),
    Subtree(&'a [u8]),
    General { parts: Vec<Part>, anchored: bool },
}

#[inline]
fn has_glob_byte(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| matches!(b, b'*' | b'?' | b'[' | b'\\'))
}

/// `None` for lines that say nothing, and for patterns that can't fit anything. Common literal,
/// suffix, prefix, and subtree shapes bypass intermediate `Part`/`Piece` allocations.
fn parse_line(line: &[u8]) -> Option<Parsed<'_>> {
    let mut line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.starts_with(b"#") {
        return None;
    }
    // Spaces at the end don't count, unless there is a backslash before them.
    while let Some(rest) = line.strip_suffix(b" ") {
        if rest.iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1 {
            break;
        }
        line = rest;
    }
    let negated = line.starts_with(b"!");
    line = &line[negated as usize..];
    let only_dirs = line.ends_with(b"/");
    line = &line[..line.len() - only_dirs as usize];
    let anchored = line.contains(&b'/');
    line = line.strip_prefix(b"/").unwrap_or(line);
    if line.is_empty() {
        return None;
    }

    // Fast path for the ~85% of rules that need no intermediate Piece/Part allocation.
    if !has_glob_byte(line) {
        let shape = if anchored {
            ParsedShape::ExactPath { path: line, multi: line.contains(&b'/') }
        } else {
            ParsedShape::ExactName(line)
        };
        return Some(Parsed { negated, only_dirs, shape });
    }
    if !anchored && line.len() > 1 {
        if line[0] == b'*' && !has_glob_byte(&line[1..]) {
            return Some(Parsed { negated, only_dirs, shape: ParsedShape::Suffix(&line[1..]) });
        }
        if line[line.len() - 1] == b'*' && !has_glob_byte(&line[..line.len() - 1]) {
            return Some(Parsed { negated, only_dirs, shape: ParsedShape::Prefix(&line[..line.len() - 1]) });
        }
    }
    if anchored && line.ends_with(b"/**") {
        let pre_slash = &line[..line.len() - 2];
        if !has_glob_byte(pre_slash) {
            return Some(Parsed { negated, only_dirs, shape: ParsedShape::Subtree(pre_slash) });
        }
    }

    let mut parts = vec![];
    for part in line.split(|c| *c == b'/') {
        if part.len() > 1 && part.iter().all(|c| *c == b'*') && anchored {
            if !matches!(parts.last(), Some(Part::Any)) {
                parts.push(Part::Any);
            }
        } else {
            parts.push(Part::Name(pieces(part)?.into_boxed_slice()));
        }
    }
    Some(Parsed { negated, only_dirs, shape: ParsedShape::General { parts, anchored } })
}

fn pieces(mut text: &[u8]) -> Option<Vec<Piece>> {
    let mut out = vec![];
    let mut lit = vec![];
    let flush = |lit: &mut Vec<u8>, out: &mut Vec<Piece>| {
        if !lit.is_empty() {
            out.push(Piece::Lit(std::mem::take(lit).into_boxed_slice()));
        }
    };
    while let Some((&c, rest)) = text.split_first() {
        text = rest;
        match c {
            b'*' => {
                flush(&mut lit, &mut out);
                if out.last() != Some(&Piece::Many) {
                    out.push(Piece::Many);
                }
            }
            b'?' => {
                flush(&mut lit, &mut out);
                out.push(Piece::One);
            }
            b'[' => {
                flush(&mut lit, &mut out);
                out.push(class(&mut text)?);
            }
            b'\\' => {
                let (&escaped, rest) = text.split_first()?;
                text = rest;
                lit.push(escaped);
            }
            b => lit.push(b),
        }
    }
    flush(&mut lit, &mut out);
    Some(out)
}

/// Reads what comes after a "[", such as `a-z]`, `!0-9]` or `[:alpha:]_]`.
fn class(text: &mut &[u8]) -> Option<Piece> {
    let mut take = || {
        let (c, rest) = text.split_first()?;
        *text = rest;
        Some((*c, rest))
    };
    let (mut c, mut rest) = take()?;
    let negated = c == b'!' || c == b'^';
    if negated {
        (c, rest) = take()?;
    }
    let mut bits = [0u64; 4];
    let mut set_range = |from: u8, to: u8| {
        for b in from..=to {
            bits[(b >> 6) as usize] |= 1u64 << (b & 63);
        }
    };
    loop {
        if c == b'[' && rest.starts_with(b":") {
            let end = rest.windows(2).position(|w| w == b":]").filter(|end| *end > 0)?;
            for &(from, to) in named_class(&rest[1..end])? {
                set_range(from, to);
            }
            (0..end + 2).try_for_each(|_| take().map(|_| ()))?;
        } else {
            if c == b'\\' {
                c = take()?.0;
                rest = &rest[1..];
            }
            if rest.starts_with(b"-") && rest.get(1).is_some_and(|c| *c != b']') {
                take()?;
                let mut to = take()?.0;
                if to == b'\\' {
                    to = take()?.0;
                }
                set_range(c, to);
            } else {
                set_range(c, c);
            }
        }
        (c, rest) = take()?;
        if c == b']' {
            if negated {
                for word in &mut bits {
                    *word = !*word;
                }
            }
            return Some(Piece::Class(Box::new(bits)));
        }
    }
}

fn named_class(name: &[u8]) -> Option<&'static [(u8, u8)]> {
    Some(match name {
        b"alnum" => &[(b'0', b'9'), (b'A', b'Z'), (b'a', b'z')],
        b"alpha" => &[(b'A', b'Z'), (b'a', b'z')],
        b"blank" => &[(b' ', b' '), (b'\t', b'\t')],
        b"cntrl" => &[(0, 31), (127, 127)],
        b"digit" => &[(b'0', b'9')],
        b"graph" => &[(33, 126)],
        b"lower" => &[(b'a', b'z')],
        b"print" => &[(32, 126)],
        b"punct" => &[(33, 47), (58, 64), (91, 96), (123, 126)],
        b"space" => &[(9, 13), (b' ', b' ')],
        b"upper" => &[(b'A', b'Z')],
        b"xdigit" => &[(b'0', b'9'), (b'A', b'F'), (b'a', b'f')],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Random;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn ignored(rules: &str, path: &str) -> bool {
        let (path, is_dir) = path.strip_suffix('/').map_or((path, false), |p| (p, true));
        Ignore::build(None, 0, MOST_RULES, rules.as_bytes(), false).ignores(path, is_dir)
    }

    #[test]
    fn rules_mean_what_git_says_they_mean() {
        for (rules, path) in [
            ("a", "x/a"), ("a/", "a/"), ("/a", "a"), ("x/a", "x/a"), ("*.o", "x/y.o"), ("a/**", "a/b/c"), ("**/a", "x/y/a"), ("**/a", "a"),
            ("a/**/b", "a/b"), ("a/**/b", "a/x/y/b"), ("a?c", "abc"), ("[a-c]x", "bx"), ("[!a-c]x", "dx"), ("[]]", "]"), ("[]-a]", "^"), ("\\#a", "#a"),
            ("\\!a", "!a"), ("a\\ ", "a "), ("a  ", "a"), ("a\r\n", "a"), ("!a\na", "a"), ("[[:digit:]]*", "4x"), ("\u{feff}a", "a"), ("x**y", "xaby"), ("a\\*", "a*"),
        ] {
            assert!(ignored(rules, path), "{rules:?} {path}");
        }
        for (rules, path) in [
            ("a/", "a"), ("/a", "x/a"), ("x/a", "y/x/a"), ("a/**", "a/"), ("a?c", "a/c"), ("a\n!a", "a"), ("#a", "#a"), ("[a", "a"), ("a\\", "a"),
            ("/", "a"), ("", "a"), ("x/*", "x/a/b"), ("[[:nope:]]", "a"), ("a\\*", "ab"),
        ] {
            assert!(!ignored(rules, path), "{rules:?} {path}");
        }
    }

    #[test]
    fn the_nearest_file_decides() {
        let top = Ignore::defaults().with("", b"*.log\n/only-top\n");
        let below = top.with("src/", b"!keep.log\n/here\n");
        assert!(top.ignores("src/keep.log", false) && !below.ignores("src/keep.log", false));
        assert!(below.ignores("src/x.log", false) && below.ignores("src/here", false) && !below.ignores("src/a/here", false));
        assert!(top.ignores("a/node_modules", true) && top.ignores(".env.local", false) && !top.ignores(".env.example", false));
        assert!(!top.with("", b"!.env\n").ignores(".env", false));
    }

    #[test]
    fn a_hostile_pattern_stays_cheap() {
        assert!(!ignored(&"*a".repeat(500), &"b".repeat(255)));
        assert!(!ignored(&"**/a/".repeat(500), &("a/".repeat(500) + "b")));
    }

    /// Git itself says what is right, for patterns and paths that nobody would think of.
    #[test]
    fn git_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut c = Command::new("git");
            c.args(args).current_dir(&dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
            c
        };
        // Knujia doesn't need Git, so it may be missing.
        let Ok(status) = git(&["init", "-q"]).status() else { return };
        assert!(status.success());
        let mut r = Random(7);
        for round in 0..25 {
            let pick = |r: &mut Random, from: &[&str], n: usize| (0..1 + r.below(n)).map(|_| from[r.below(from.len())]).collect::<String>();
            let rules: Vec<String> = (0..6).map(|_| pick(&mut r, &["a", "b", "ab", "*", "**", "?", "/", "/", "/**/", "[ab]", "[!a]", "[a-", "\\", "!", " ", "[[:alpha:]]", "]", "-", "#"], 6)).collect();
            let paths: Vec<String> = (0..60).map(|_| pick(&mut r, &["a", "b", "ab", "/", "/", " ", "-", "]", "*", "!", "#"], 6)).collect();
            let paths: Vec<&String> = paths.iter().filter(|p| knujia_core::paths::path_problem(p).is_none()).collect();
            let rules = rules.join("\n");
            std::fs::write(dir.path().join(".gitignore"), &rules).unwrap();
            let mut child = git(&["-c", "core.ignorecase=false", "check-ignore", "--stdin", "-z", "--no-index"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let input: String = paths.iter().map(|p| format!("{p}\0")).collect();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap().stdout;
            let says: std::collections::HashSet<&[u8]> = out.split(|c| *c == 0).collect();
            for path in paths {
                // Git also looks at the directories above, as a walk through them does.
                let above = path.match_indices('/').any(|(i, _)| ignored(&rules, &path[..=i]));
                assert_eq!(above || ignored(&rules, path), says.contains(path.as_bytes()), "round {round}: {rules:?} {path:?}");
            }
        }
    }

    /// Reference implementation matching the original brute-force matcher, used to prove exact
    /// semantic equivalence across randomized multi-layer rule sets.
    mod reference {
        use super::{DEFAULTS, MOST_RULES};
        use std::sync::Arc;

        pub struct RefIgnore {
            above: Option<Arc<RefIgnore>>,
            prefix: usize,
            rules: Vec<Rule>,
            room: usize,
            pub is_cut: bool,
        }

        struct Rule {
            parts: Vec<Part>,
            anchored: bool,
            negated: bool,
            only_dirs: bool,
        }

        enum Part {
            Any,
            Name(Vec<Piece>),
        }

        #[derive(PartialEq)]
        enum Piece {
            Byte(u8),
            One,
            Many,
            Class { negated: bool, ranges: Vec<(u8, u8)> },
        }

        impl RefIgnore {
            pub fn defaults() -> Arc<RefIgnore> {
                Arc::new(RefIgnore { above: None, prefix: 0, rules: parse(DEFAULTS.as_bytes()).collect(), room: MOST_RULES, is_cut: false })
            }

            pub fn with(self: &Arc<RefIgnore>, dir: &str, text: &[u8]) -> Arc<RefIgnore> {
                let mut all = parse(text);
                let rules: Vec<Rule> = all.by_ref().take(self.room).collect();
                Arc::new(RefIgnore { above: Some(self.clone()), prefix: dir.len(), room: self.room - rules.len(), rules, is_cut: all.next().is_some() })
            }

            pub fn ignores(&self, path: &str, is_dir: bool) -> bool {
                let name = path.rsplit('/').next().unwrap_or_default().as_bytes();
                let mut layer = Some(self);
                while let Some(l) = layer {
                    let inside: Vec<&[u8]> = path.as_bytes()[l.prefix..].split(|c| *c == b'/').collect();
                    if let Some(rule) = l.rules.iter().rfind(|r| (is_dir || !r.only_dirs) && r.fits(&inside, name)) {
                        return !rule.negated;
                    }
                    layer = l.above.as_deref();
                }
                false
            }
        }

        impl Rule {
            fn fits(&self, path: &[&[u8]], name: &[u8]) -> bool {
                if let [Part::Name(pieces)] = self.parts.as_slice() {
                    return (!self.anchored || path.len() == 1) && name_fits(pieces, name);
                }
                let is_any = |part: &Part| matches!(part, Part::Any);
                rest(&self.parts, path, is_any, |part, name| matches!(part, Part::Name(pieces) if name_fits(pieces, name))).is_some_and(<[Part]>::is_empty)
            }
        }

        fn name_fits(pieces: &[Piece], name: &[u8]) -> bool {
            let is_many = |piece: &Piece| *piece == Piece::Many;
            let left = rest(pieces, name, is_many, |piece, c| match piece {
                Piece::Byte(b) => b == c,
                Piece::One => true,
                Piece::Many => false,
                Piece::Class { negated, ranges } => ranges.iter().any(|(from, to)| (from..=to).contains(&c)) != *negated,
            });
            left.is_some_and(|left| left.iter().all(is_many))
        }

        fn rest<'p, P, T>(pattern: &'p [P], text: &[T], is_wild: impl Fn(&P) -> bool, fits: impl Fn(&P, &T) -> bool) -> Option<&'p [P]> {
            let (mut p, mut t) = (0, 0);
            let mut wild: Option<(usize, usize)> = None;
            while t < text.len() {
                if pattern.get(p).is_some_and(&is_wild) {
                    (wild, p) = (Some((p + 1, t)), p + 1);
                    if p == pattern.len() {
                        break;
                    }
                } else if pattern.get(p).is_some_and(|piece| fits(piece, &text[t])) {
                    (p, t) = (p + 1, t + 1);
                } else {
                    let (after, from) = wild?;
                    (wild, p, t) = (Some((after, from + 1)), after, from + 1);
                }
            }
            Some(&pattern[p..])
        }

        fn parse(text: &[u8]) -> impl Iterator<Item = Rule> {
            let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
            text.split(|c| *c == b'\n').filter_map(rule)
        }

        fn rule(line: &[u8]) -> Option<Rule> {
            let mut line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.starts_with(b"#") {
                return None;
            }
            while let Some(rest) = line.strip_suffix(b" ") {
                if rest.iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1 {
                    break;
                }
                line = rest;
            }
            let negated = line.starts_with(b"!");
            line = &line[negated as usize..];
            let only_dirs = line.ends_with(b"/");
            line = &line[..line.len() - only_dirs as usize];
            let anchored = line.contains(&b'/');
            line = line.strip_prefix(b"/").unwrap_or(line);
            let mut parts = vec![];
            for part in line.split(|c| *c == b'/') {
                if part.len() > 1 && part.iter().all(|c| *c == b'*') && anchored {
                    if !matches!(parts.last(), Some(Part::Any)) {
                        parts.push(Part::Any);
                    }
                } else {
                    parts.push(Part::Name(pieces(part)?));
                }
            }
            (!line.is_empty()).then_some(Rule { parts, anchored, negated, only_dirs })
        }

        fn pieces(mut text: &[u8]) -> Option<Vec<Piece>> {
            let mut out = vec![];
            while let Some((c, rest)) = text.split_first() {
                text = rest;
                out.push(match c {
                    b'*' if out.last() == Some(&Piece::Many) => continue,
                    b'*' => Piece::Many,
                    b'?' => Piece::One,
                    b'[' => class(&mut text)?,
                    b'\\' => {
                        let (c, rest) = text.split_first()?;
                        text = rest;
                        Piece::Byte(*c)
                    }
                    c => Piece::Byte(*c),
                });
            }
            Some(out)
        }

        fn class(text: &mut &[u8]) -> Option<Piece> {
            let mut take = || {
                let (c, rest) = text.split_first()?;
                *text = rest;
                Some((*c, rest))
            };
            let (mut c, mut rest) = take()?;
            let negated = c == b'!' || c == b'^';
            if negated {
                (c, rest) = take()?;
            }
            let mut ranges: Vec<(u8, u8)> = vec![];
            loop {
                if c == b'[' && rest.starts_with(b":") {
                    let end = rest.windows(2).position(|w| w == b":]").filter(|end| *end > 0)?;
                    ranges.extend_from_slice(super::named_class(&rest[1..end])?);
                    (0..end + 2).try_for_each(|_| take().map(|_| ()))?;
                } else {
                    if c == b'\\' {
                        c = take()?.0;
                        rest = &rest[1..];
                    }
                    if rest.starts_with(b"-") && rest.get(1).is_some_and(|c| *c != b']') {
                        take()?;
                        let mut to = take()?.0;
                        if to == b'\\' {
                            to = take()?.0;
                        }
                        ranges.push((c, to));
                    } else {
                        ranges.push((c, c));
                    }
                }
                (c, rest) = take()?;
                if c == b']' {
                    return Some(Piece::Class { negated, ranges });
                }
            }
        }
    }

    #[test]
    fn shape_edge_cases_match_reference() {
        let cases: &[(&str, &[(&str, bool)])] = &[
            // Exact, suffix, prefix, negation, and dir-only ordering.
            ("*.log\n!keep.log\nkeep.log/\n", &[("keep.log", false), ("keep.log", true), ("a/keep.log", false), ("a/keep.log", true), ("x.log", false)]),
            ("foo*\n!*bar\nfoo*bar\n", &[("foobar", false), ("foobaz", false), ("xxbar", false), ("a/foobar", true)]),
            ("*.min.js\n!*.js\n*.js\n", &[("a.min.js", false), ("a.js", false), ("dir/a.min.js", true)]),
            // Wildcard-only and double-star rules.
            ("*\n!*.rs\n", &[("a.txt", false), ("a.rs", false), ("src/a.rs", false), ("src", true)]),
            ("/**\n!/keep\n", &[("keep", false), ("keep", true), ("a/keep", false), ("other", false)]),
            ("**/\n!src/\n", &[("src", true), ("src", false), ("a/src", true), ("build", true), ("build", false)]),
            ("/**/\n!keep/\n", &[("keep", true), ("a/keep", true), ("keep", false), ("x", true)]),
            ("**/foo\n!foo\n", &[("foo", false), ("a/b/foo", false), ("foo/bar", false)]),
            ("**/foo/\n!a/foo/\n", &[("foo", true), ("foo", false), ("a/foo", true), ("b/foo", true)]),
            ("a/**\n!a/b\na/b/**\n", &[("a", true), ("a/b", true), ("a/b", false), ("a/b/c", false), ("a/x", false)]),
            ("a/b/**/\n!a/b/c/\n", &[("a/b", true), ("a/b/c", true), ("a/b/c", false), ("a/b/d", true), ("a/b/d", false)]),
            // Anchored exact paths vs nested paths and empty segments.
            ("/a\n", &[("a", false), ("a", true), ("x/a", false), ("a/b", false)]),
            ("a/b\n", &[("a/b", false), ("a/b", true), ("a/b/c", false), ("x/a/b", false)]),
            ("a//b\n///\n//a/**\n", &[("a//b", false), ("a/b", false), ("/", false), ("/", true), ("/a/x", false), ("a/x", false)]),
            // Escapes, classes, reversed ranges, and non-ASCII bytes.
            ("\\*.o\n!\\*.o\n[z-a]x\n[!z-a]x\n*café\ncafé*\n", &[("*.o", false), ("a.o", false), ("bx", false), ("1café", false), ("café1", false)]),
            // Trailing spaces and CRLF.
            ("foo  \r\nbar\\ \r\n", &[("foo", false), ("foo  ", false), ("bar ", false), ("bar", false)]),
        ];
        for (rules, paths) in cases {
            let actual = Ignore::defaults().with("", rules.as_bytes());
            let expected = reference::RefIgnore::defaults().with("", rules.as_bytes());
            assert_eq!(actual.is_cut, expected.is_cut, "is_cut mismatch for {rules:?}");
            for &(path, is_dir) in *paths {
                assert_eq!(
                    actual.ignores(path, is_dir),
                    expected.ignores(path, is_dir),
                    "mismatch for rules={rules:?} path={path:?} is_dir={is_dir}",
                );
            }
        }
        // Non-UTF-8 bytes in .gitignore never panic and behave identically to the reference matcher.
        let raw_rules: &[u8] = b"\xff\xfe*\n*\xff\n[!\xff]a\n\x80/b\n";
        let actual = Ignore::defaults().with("", raw_rules);
        let expected = reference::RefIgnore::defaults().with("", raw_rules);
        for &(path, is_dir) in &[("xa", false), ("a", false), ("x/xa", true), ("b", false)] {
            assert_eq!(actual.ignores(path, is_dir), expected.ignores(path, is_dir), "raw bytes {path:?}");
        }
    }

    #[test]
    fn deep_paths_and_rule_limits_match_reference() {
        // Deeper than any stack buffer (> 128 segments) to exercise heap fallback.
        let deep_prefix = "d/".repeat(160);
        let deep_file = format!("{deep_prefix}target.log");
        let deep_nested = format!("a/{deep_prefix}leaf.rs");
        let rules = b"*.log\na/**/leaf.rs\n!a/**/keep.rs\n";
        let actual = Ignore::defaults().with("", rules);
        let expected = reference::RefIgnore::defaults().with("", rules);
        for (path, is_dir) in [(&deep_file, false), (&deep_file, true), (&deep_nested, false), (&format!("a/{deep_prefix}keep.rs"), false)] {
            assert_eq!(actual.ignores(path, is_dir), expected.ignores(path, is_dir), "{path}");
        }

        // Exact MOST_RULES boundary and overflow across layers.
        let mut many = String::new();
        for i in 0..MOST_RULES + 5 {
            many.push_str(&format!("file_{i}\n"));
        }
        let cut = Ignore::defaults().with("", many.as_bytes());
        let ref_cut = reference::RefIgnore::defaults().with("", many.as_bytes());
        assert!(cut.is_cut && ref_cut.is_cut);
        assert!(cut.ignores("file_4999", false) && ref_cut.ignores("file_4999", false));
        assert!(!cut.ignores("file_5000", false) && !ref_cut.ignores("file_5000", false));

        // Exact MOST_RULES without cutting, followed by child layer with 1 rule (cut).
        let exact: String = (0..MOST_RULES).map(|i| format!("f_{i}\n")).collect();
        let top = Ignore::defaults().with("", exact.as_bytes());
        let ref_top = reference::RefIgnore::defaults().with("", exact.as_bytes());
        assert!(!top.is_cut && !ref_top.is_cut);
        let child = top.with("sub/", b"extra\n");
        let ref_child = ref_top.with("sub/", b"extra\n");
        assert!(child.is_cut && ref_child.is_cut);
        assert!(!child.ignores("sub/extra", false) && !ref_child.ignores("sub/extra", false));
    }

    #[test]
    fn random_multi_layer_rules_match_reference() {
        let seed = 0x51a7_cafe_u64;
        let mut r = Random(seed);
        let rule_shapes = [
            "a", "b", "foo", "bar.log", "node_modules", ".env", "a/", "foo/", "/a", "/a/", "a/b", "a/b/", "a/b/c",
            "*.o", "*.log", "*.min.js", "*~", "*_gen.rs", "*.log/", "foo*", ".env.*", "tmp_*", "tmp*/",
            "a/**", "a/b/**", "a/**/", "**/a", "**/a/", "**/*.log", "**/foo*", "a/**/b", "a/**/b/", "a/*/b",
            "a*b", "a*b*c", "a?b", "[ab]x", "[!a-b]x", "[[:digit:]]*", "*", "**", "/**", "**/", "/**/",
            "\\#a", "\\!a", "a\\ ", "a//b", "///", "[a", "a\\", "", "#comment",
        ];
        let segs = ["a", "b", "c", "foo", "bar.log", "x.o", "x.min.js", "foo1", "foo~", ".env.local", "a1b", "a_b_c", "ax", "dx", "3z", "#a", "!a", "a ", "node_modules", "tmp_x", "x_gen.rs"];

        let gen_rules = |r: &mut Random, count: usize| {
            let mut out = String::new();
            for _ in 0..count {
                if r.below(5) == 0 {
                    out.push('!');
                }
                if r.below(3) == 0 {
                    let tokens = ["a", "b", "foo", ".log", "*", "**", "?", "/", "/**/", "[ab]", "[!a]", "\\", " ", "!", "#"];
                    for _ in 0..1 + r.below(5) {
                        out.push_str(tokens[r.below(tokens.len())]);
                    }
                } else {
                    out.push_str(rule_shapes[r.below(rule_shapes.len())]);
                }
                if r.below(6) == 0 {
                    out.push_str("\r\n");
                } else {
                    out.push('\n');
                }
            }
            out
        };

        for round in 0..80 {
            let (n0, n1, n2) = (1 + r.below(25), 1 + r.below(15), 1 + r.below(10));
            let (r0, r1, r2) = (gen_rules(&mut r, n0), gen_rules(&mut r, n1), gen_rules(&mut r, n2));

            let actual = Ignore::defaults().with("", r0.as_bytes()).with("a/", r1.as_bytes()).with("a/b/", r2.as_bytes());
            let expected = reference::RefIgnore::defaults().with("", r0.as_bytes()).with("a/", r1.as_bytes()).with("a/b/", r2.as_bytes());
            assert_eq!(actual.is_cut, expected.is_cut, "seed {seed} round {round}");

            for _ in 0..40 {
                let depth = 1 + r.below(4);
                let mut path = String::from("a/b/");
                for d in 0..depth {
                    if d > 0 {
                        path.push('/');
                    }
                    path.push_str(segs[r.below(segs.len())]);
                }
                for is_dir in [false, true] {
                    assert_eq!(
                        actual.ignores(&path, is_dir),
                        expected.ignores(&path, is_dir),
                        "seed {seed} round {round} path={path:?} is_dir={is_dir}\nr0={r0:?}\nr1={r1:?}\nr2={r2:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn radix_trie_splits_and_fallback_buckets_match_reference() {
        // Exercises every radix split direction (prefix, suffix, subtree), overlapping negations,
        // `fallback_first_seg`, `fallback_unindexed`, and >8 simultaneous pending fallback lists.
        let rules = "\
            abcdef*\n\
            !abc*\n\
            abxyz*\n\
            abc/\n\
            !abcdef/\n\
            *foobar.min.js\n\
            !*bar.min.js\n\
            *xbar.min.js\n\
            *bar.min.js/\n\
            a/b/c/**\n\
            !a/b/**\n\
            a/**\n\
            a/x/**/\n\
            top/*/**\n\
            !top/*/*mid*\n\
            *mid*\n\
            **/deep/**\n\
            ?\n\
            [a-z]\n\
            p*/**\n\
            a*1\n\
            ab*2\n\
            abc*3\n\
            abcd*4\n\
            abcde*5\n\
            abcdef*6\n\
            abcdefg*7\n\
            abcdefgh*8\n\
            abcdefghi*9\n\
            abcdefghij*0\n\
            !src/**/abcdefghijk*z\n\
            src/**/abcdefghijkl*z\n\
        ";
        let actual = Ignore::defaults().with("", rules.as_bytes());
        let expected = reference::RefIgnore::defaults().with("", rules.as_bytes());
        let paths = [
            "abcdef1", "abc1", "abxyz1", "abc", "abcdef", "q", "1", "foo_mid_bar",
            "xfoobar.min.js", "zzbar.min.js", "xxbar.min.js", "bar.min.js",
            "a", "a/b", "a/b/c", "a/b/c/d", "a/x/y", "a/y",
            "top/sub/leaf", "top/sub/xmidy", "x/deep/y", "pre/sub",
            "src/a/abcdefghijkl_test_z", "src/a/abcdefghijk_test_z",
            "src/a/abcdefghijkl_nomatch", "src/a/abcdefghij_0",
        ];
        for path in paths {
            for is_dir in [false, true] {
                assert_eq!(
                    actual.ignores(path, is_dir),
                    expected.ignores(path, is_dir),
                    "path={path:?} is_dir={is_dir}",
                );
            }
        }
    }

    #[test]
    fn large_and_hostile_rule_sets_match_reference() {
        // 3,000-rule monorepo benchmark stack matches the reference matcher on every sampled path.
        let (r0, r1, r2) = (bench_rules(3100, 1800), bench_rules(3200, 750), bench_rules(3300, 450));
        let actual = Ignore::defaults().with("", &r0).with("packages/", &r1).with("packages/web/", &r2);
        let expected = reference::RefIgnore::defaults().with("", &r0).with("packages/", &r1).with("packages/web/", &r2);
        for (path, is_dir) in bench_paths(0xbee_f00d, 400) {
            assert_eq!(actual.ignores(&path, is_dir), expected.ignores(&path, is_dir), "bench path={path:?} is_dir={is_dir}");
        }

        // Long hostile prefix/suffix/subtree patterns stay linear in memory and time.
        let pad = "a".repeat(300);
        let mut hostile = String::new();
        for i in 0..1000 {
            hostile.push_str(&format!("{pad}_{i}*\n*{pad}_{i}\n{pad}/{i}/**\n"));
        }
        let actual = Ignore::defaults().with("", hostile.as_bytes());
        let expected = reference::RefIgnore::defaults().with("", hostile.as_bytes());
        for path in [format!("{pad}_500_tail"), format!("head_{pad}_999"), format!("{pad}/42/x"), format!("{pad}_miss")] {
            assert_eq!(actual.ignores(&path, false), expected.ignores(&path, false), "{path}");
        }
    }

    fn bench_rules(seed: u64, count: usize) -> Vec<u8> {
        let mut r = Random(seed);
        let mut out = String::with_capacity(count * 20);
        for i in 0..count {
            let neg = i % 13 == 12;
            if neg {
                out.push('!');
            }
            match i % 100 {
                // Exact unanchored basenames (files and dirs).
                0..=27 => {
                    let fixed = ["node_modules/", "dist/", "target/", "coverage/", "build/", ".DS_Store", "Thumbs.db", "__pycache__/", ".next/", ".turbo/"];
                    if i < fixed.len() && !neg {
                        out.push_str(fixed[i]);
                    } else if r.below(2) == 0 {
                        out.push_str(&format!("cache_dir_{i}/"));
                    } else {
                        out.push_str(&format!("artifact_{i}.bin"));
                    }
                }
                // Unanchored suffixes / extensions.
                28..=52 => {
                    let fixed = ["*.log", "*.o", "*.pyc", "*.min.js", "*.tmp", "*.bak", "*.swp", "*~", "*_generated.go", "*.map"];
                    if i % 50 < fixed.len() && !neg {
                        out.push_str(fixed[i % 50]);
                    } else if r.below(3) == 0 {
                        out.push_str(&format!("*_gen_{i}.ts"));
                    } else {
                        out.push_str(&format!("*.ext{i}"));
                    }
                }
                // Unanchored prefixes.
                53..=64 => {
                    let prefixes = [".env.*", "tmp_*", "debug_*", "build-*", "~lock.*", ".cache_*"];
                    if i % 20 < prefixes.len() && !neg {
                        out.push_str(prefixes[i % 20]);
                    } else {
                        out.push_str(&format!("pref_{i}_*"));
                    }
                }
                // Anchored exact paths.
                65..=78 => {
                    if r.below(2) == 0 {
                        out.push_str(&format!("/top_out_{i}"));
                    } else {
                        out.push_str(&format!("generated/schema_{i}.ts"));
                    }
                }
                // Anchored subtrees and double-star prefixes.
                79..=89 => {
                    if r.below(2) == 0 {
                        out.push_str(&format!("vendor/cache_{i}/**"));
                    } else {
                        out.push_str(&format!("**/gen_mod_{i}"));
                    }
                }
                // Complex globs (mid-star, classes, `?`, `/**/`).
                _ => match i % 4 {
                    0 => out.push_str(&format!("test_{i}_*.tmp")),
                    1 => out.push_str(&format!("src/**/auto_{i}_*.ts")),
                    2 => out.push_str(&format!("pkg_[0-9]_x{i}.js")),
                    _ => out.push_str(&format!("mod?_{i}_out.txt")),
                },
            }
            out.push('\n');
        }
        out.into_bytes()
    }

    fn bench_paths(seed: u64, count: usize) -> Vec<(String, bool)> {
        let mut r = Random(seed);
        let dirs = ["src/components", "src/hooks", "src/pages", "src/utils", "src/api", "src/models", "tests/unit", "generated", "vendor/cache_79", "scripts"];
        let exts = ["ts", "tsx", "rs", "css", "json", "md", "sql", "toml"];
        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let dir = dirs[r.below(dirs.len())];
            let (path, is_dir) = match i % 20 {
                // ~15% realistic ignored / negated / directory hits.
                0 => (format!("packages/web/{dir}/node_modules"), true),
                1 => (format!("packages/web/{dir}/app_{}.log", i % 50), false),
                2 => match i % 60 {
                    2 => (format!("packages/web/{dir}/tmp_{}.txt", i % 30), false),
                    22 => (format!("packages/web/generated/schema_{}.ts", 65 + (i % 10)), false),
                    _ => (format!("packages/web/src/deep/auto_97_{}.ts", i % 10), false),
                },
                // ~10% tracked directories.
                3 | 4 => (format!("packages/web/{dir}/mod_{}", i % 500), true),
                // ~75% tracked source files (non-ignored worst case).
                _ => {
                    let ext = exts[r.below(exts.len())];
                    (format!("packages/web/{dir}/mod_{}/file_{}.{ext}", i % 200, i % 1000), false)
                }
            };
            paths.push((path, is_dir));
        }
        paths
    }

    /// Reproducible `--release` benchmark for matching, layer construction, and cloning.
    /// Run with: `cargo test -p knujia-folder --release -- --ignored --nocapture bench_ignore`
    #[test]
    #[ignore]
    fn bench_ignore() {
        use std::hint::black_box;
        use std::time::Instant;

        let paths = bench_paths(0xbee_f00d, 50_000);
        for total_rules in [200usize, 1_000, 3_000] {
            let n0 = total_rules * 60 / 100;
            let n1 = total_rules * 25 / 100;
            let n2 = total_rules - n0 - n1;
            let r0 = bench_rules(100 + total_rules as u64, n0);
            let r1 = bench_rules(200 + total_rules as u64, n1);
            let r2 = bench_rules(300 + total_rules as u64, n2);

            let build_stack = || {
                Ignore::defaults()
                    .with("", black_box(&r0))
                    .with("packages/", black_box(&r1))
                    .with("packages/web/", black_box(&r2))
            };
            let stack = build_stack();

            // Warmup + 5 timed runs for ignores() over 50,000 paths.
            let run_match = || {
                let mut hits = 0usize;
                for (path, is_dir) in &paths {
                    if stack.ignores(black_box(path), black_box(*is_dir)) {
                        hits += 1;
                    }
                }
                hits
            };
            let checksum = black_box(run_match());
            let mut match_ns = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                assert_eq!(black_box(run_match()), checksum);
                match_ns.push(start.elapsed().as_nanos());
            }
            match_ns.sort_unstable();
            let med_match_ns = match_ns[2];

            // Warmup + 5 timed runs for 3-layer construction + 1,000 Arc clones.
            let run_build_clone = || {
                let built = build_stack();
                let mut last = built.clone();
                for _ in 0..1_000 {
                    last = black_box(built.clone());
                }
                black_box(last.is_cut)
            };
            black_box(run_build_clone());
            let mut build_ns = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                black_box(run_build_clone());
                build_ns.push(start.elapsed().as_nanos());
            }
            build_ns.sort_unstable();
            let med_build_ns = build_ns[2];

            println!(
                "rules={total_rules:>4} | ignores(50k): {:>8.3} ms ({:>7.1} ns/path, hits={checksum}) | build+1k_clone: {:>7.3} ms",
                med_match_ns as f64 / 1e6,
                med_match_ns as f64 / paths.len() as f64,
                med_build_ns as f64 / 1e6,
            );
        }
    }
}
