//! Finds the lines that say why a command failed. An agent pays for every line it reads, and the
//! reason is rarely at the very end.

#[cfg(test)]
use knujia_core::reply::short;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::Path;

const LINES: usize = 28;

/// Lines that name the reason. Compared in lower case.
#[cfg(test)]
const STRONG: [&str; 17] = [
    "error:", "error[", "error ts", "panicked at", "assertion", "assert ", "failed:", "fail ", "fail:", "fatal", "exception", "traceback", "not ok", "✗", "✕", "undefined reference", "segmentation",
];
#[cfg(test)]
const WEAK: [&str; 10] = ["error", "fail", "expected", "actual", "cannot", "can't", "not found", "denied", "not permitted", "no such"];
/// What a summary of a success looks like.
#[cfg(test)]
const FINE: [&str; 6] = ["0 failed", "0 failures", "0 errors", "no errors", "... ok", "warning"];

/// Where languages and packages call each other. Nobody can change anything there.
const FOREIGN: [&str; 5] = ["node:internal/", "/node_modules/", "/rustc/", "java.base/", "/usr/local/go/src/"];

/// 20 low-frequency ASCII trigrams whose union covers all 31 ASCII keywords in `FINE`, `STRONG`,
/// and `WEAK`. Packed into a 2 KB table (bits 0..20, 20..40, 40..60) for a branchless 1-load/byte
/// prefilter that rejects ~100% of non-matching lines without lowercasing.
const WEIGHT_TRIGRAMS: [[u8; 3]; 20] = [
    *b"err", // 0: 0 errors, no errors, error:, error[, error ts, error
    *b"fai", // 1: 0 failed, 0 failures, failed:, fail , fail:, fail
    *b"...", // 2: ... ok
    *b"rni", // 3: warning
    *b"ick", // 4: panicked at
    *b"sse", // 5: assertion, assert 
    *b"fat", // 6: fatal
    *b"xce", // 7: exception
    *b"ceb", // 8: traceback
    *b" ok", // 9: not ok
    *b"efi", // 10: undefined reference
    *b"egm", // 11: segmentation
    *b"xpe", // 12: expected
    *b"ctu", // 13: actual
    *b"nno", // 14: cannot
    *b"n't", // 15: can't
    *b"fou", // 16: not found
    *b"nie", // 17: denied
    *b"rmi", // 18: not permitted
    *b"uch", // 19: no such
];

const TRI_FINE_MASK: u64 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
const TRI_STRONG_MASK: u64 = (1 << 0) | (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11);
const TRI_WEAK_MASK: u64 = (1 << 0) | (1 << 1) | (1 << 12) | (1 << 13) | (1 << 14) | (1 << 15) | (1 << 16) | (1 << 17) | (1 << 18) | (1 << 19);

const TRI_TABLE: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut k = 0usize;
    while k < WEIGHT_TRIGRAMS.len() {
        let tri = WEIGHT_TRIGRAMS[k];
        let mut pos = 0usize;
        while pos < 3 {
            let b = tri[pos];
            let bit = 1u64 << (pos * 20 + k);
            table[b as usize] |= bit;
            if b >= b'a' && b <= b'z' {
                table[(b - 32) as usize] |= bit;
            }
            pos += 1;
        }
        k += 1;
    }
    table
};

/// Branchless 4x-unrolled trigram scan returning the bitmask of matched trigrams in bits `0..20`.
#[inline]
fn trigram_hits(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    if len < 3 {
        return 0;
    }
    let mut h0 = 0u64;
    let mut h1 = 0u64;
    let mut v0 = TRI_TABLE[bytes[0] as usize];
    let mut v1 = TRI_TABLE[bytes[1] as usize];
    let (chunks, rem) = bytes[2..].as_chunks::<4>();
    for chunk in chunks {
        let v2 = TRI_TABLE[chunk[0] as usize];
        let v3 = TRI_TABLE[chunk[1] as usize];
        let v4 = TRI_TABLE[chunk[2] as usize];
        let v5 = TRI_TABLE[chunk[3] as usize];
        h0 |= v0 & (v1 >> 20) & (v2 >> 40);
        h1 |= v1 & (v2 >> 20) & (v3 >> 40);
        h0 |= v2 & (v3 >> 20) & (v4 >> 40);
        h1 |= v3 & (v4 >> 20) & (v5 >> 40);
        v0 = v4;
        v1 = v5;
    }
    for &b in rem {
        let v2 = TRI_TABLE[b as usize];
        h0 |= v0 & (v1 >> 20) & (v2 >> 40);
        v0 = v1;
        v1 = v2;
    }
    (h0 | h1) & ((1u64 << 20) - 1)
}

#[inline]
fn contains_ci(haystack: &[u8], needle: &[u8]) -> bool {
    needle.len() <= haystack.len() && haystack.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// 19 five-byte windows (plus 4-byte `"fail"`) whose union covers all 31 ASCII weight keywords.
/// Every 5-byte window guarantees a 4-byte match across two consecutive even-aligned 2-byte pairs
/// (at either even or odd start alignment), cutting memory loads per byte in half vs 1-byte scans.
const PAIR_WINDOWS_5: [[u8; 5]; 19] = [
    *b"error", *b"... o", *b"warni", *b"icked", *b"asser", *b"fatal", *b"excep", *b"cebac", *b"ot ok", *b"undef", *b"segme", *b"expec", *b"actua", *b"canno", *b"can't", *b"found", *b"denie",
    *b"permi", *b" such",
];

const PAIR_TRANS_BITS: usize = 31;
const PAIR_TRANS_MASK: u64 = (1u64 << PAIR_TRANS_BITS) - 1;
const PAIR_ODD_AI_BIT: u64 = 1u64 << 62;

#[inline(always)]
const fn pair_key(b0: u8, b1: u8) -> usize {
    ((b0 & 0x1F) as usize) | (((b1 & 0x1F) as usize) << 5)
}

/// 8 KB L1-resident table indexed by 2-byte case-folded pairs (`(b0 & 31) | ((b1 & 31) << 5)`).
/// Bits `0..31` mark first-half pairs, bits `31..62` mark second-half pairs, and bit `62` marks
/// `"ai"` for odd-aligned `"fail"`.
const PAIR_TABLE: [u64; 1024] = {
    let mut table = [0u64; 1024];
    let mut idx = 0usize;
    while idx < PAIR_WINDOWS_5.len() {
        let w = PAIR_WINDOWS_5[idx];
        let even_bit = (idx * 2) % PAIR_TRANS_BITS;
        table[pair_key(w[0], w[1])] |= 1u64 << even_bit;
        table[pair_key(w[2], w[3])] |= 1u64 << (PAIR_TRANS_BITS + even_bit);
        let odd_bit = (idx * 2 + 1) % PAIR_TRANS_BITS;
        table[pair_key(w[1], w[2])] |= 1u64 << odd_bit;
        table[pair_key(w[3], w[4])] |= 1u64 << (PAIR_TRANS_BITS + odd_bit);
        idx += 1;
    }
    // 4-byte "fail": even-aligned ("fa","il") -> bit 30; odd-aligned ("ai") -> bit 62.
    table[pair_key(b'f', b'a')] |= 1u64 << 30;
    table[pair_key(b'i', b'l')] |= 1u64 << (PAIR_TRANS_BITS + 30);
    table[pair_key(b'a', b'i')] |= PAIR_ODD_AI_BIT;
    table
};

/// Stride-2 4-byte pair prefilter: loads 8 bytes (`u64`) per iteration and performs only 1 L1
/// lookup per 2 bytes with zero branches. Guaranteed zero false negatives for all 31 ASCII patterns.
#[inline]
fn pair_maybe_hit(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let mut h0 = 0u64;
    let mut h1 = 0u64;
    let mut ai = 0u64;
    let mut prev = 0u64;

    let (chunks8, rem8) = bytes.as_chunks::<8>();
    for chunk in chunks8 {
        let w = u64::from_le_bytes(*chunk);
        let v1 = PAIR_TABLE[((w & 0x1F) | ((w >> 3) & 0x3E0)) as usize];
        let v2 = PAIR_TABLE[(((w >> 16) & 0x1F) | ((w >> 19) & 0x3E0)) as usize];
        let v3 = PAIR_TABLE[(((w >> 32) & 0x1F) | ((w >> 35) & 0x3E0)) as usize];
        let v4 = PAIR_TABLE[(((w >> 48) & 0x1F) | ((w >> 51) & 0x3E0)) as usize];
        h0 |= (prev & (v1 >> PAIR_TRANS_BITS)) | (v2 & (v3 >> PAIR_TRANS_BITS));
        h1 |= (v1 & (v2 >> PAIR_TRANS_BITS)) | (v3 & (v4 >> PAIR_TRANS_BITS));
        ai |= v1 | v2 | v3 | v4;
        prev = v4;
    }
    let (chunks2, _) = rem8.as_chunks::<2>();
    for pair in chunks2 {
        let v = PAIR_TABLE[pair_key(pair[0], pair[1])];
        h0 |= prev & (v >> PAIR_TRANS_BITS);
        ai |= v;
        prev = v;
    }
    (((h0 | h1) & PAIR_TRANS_MASK) | (ai & PAIR_ODD_AI_BIT)) != 0
}

#[cold]
fn weight_ascii_verify_slow(bytes: &[u8]) -> u8 {
    let hit = trigram_hits(bytes);
    if hit == 0 {
        return 0;
    }
    weight_ascii_verify(bytes, hit)
}

/// Returns `3` on `FINE`, `2` on `STRONG`, `1` on `WEAK`, and `0` when nothing matched.
#[inline]
fn weight_ascii_class(bytes: &[u8]) -> u8 {
    if !pair_maybe_hit(bytes) {
        return 0;
    }
    weight_ascii_verify_slow(bytes)
}

#[cold]
fn weight_ascii_verify(bytes: &[u8], hit: u64) -> u8 {
    if (hit & TRI_FINE_MASK) != 0 {
        if (hit & (1 << 1)) != 0 && (contains_ci(bytes, b"0 failed") || contains_ci(bytes, b"0 failures")) {
            return 3;
        }
        if (hit & (1 << 0)) != 0 && (contains_ci(bytes, b"0 errors") || contains_ci(bytes, b"no errors")) {
            return 3;
        }
        if (hit & (1 << 2)) != 0 && contains_ci(bytes, b"... ok") {
            return 3;
        }
        if (hit & (1 << 3)) != 0 && contains_ci(bytes, b"warning") {
            return 3;
        }
    }
    if (hit & TRI_STRONG_MASK) != 0 {
        if (hit & (1 << 0)) != 0 && (contains_ci(bytes, b"error:") || contains_ci(bytes, b"error[") || contains_ci(bytes, b"error ts")) {
            return 2;
        }
        if (hit & (1 << 1)) != 0 && (contains_ci(bytes, b"failed:") || contains_ci(bytes, b"fail ") || contains_ci(bytes, b"fail:")) {
            return 2;
        }
        if (hit & (1 << 4)) != 0 && contains_ci(bytes, b"panicked at") {
            return 2;
        }
        if (hit & (1 << 5)) != 0 && (contains_ci(bytes, b"assertion") || contains_ci(bytes, b"assert ")) {
            return 2;
        }
        if (hit & (1 << 6)) != 0 && contains_ci(bytes, b"fatal") {
            return 2;
        }
        if (hit & (1 << 7)) != 0 && contains_ci(bytes, b"exception") {
            return 2;
        }
        if (hit & (1 << 8)) != 0 && contains_ci(bytes, b"traceback") {
            return 2;
        }
        if (hit & (1 << 9)) != 0 && contains_ci(bytes, b"not ok") {
            return 2;
        }
        if (hit & (1 << 10)) != 0 && contains_ci(bytes, b"undefined reference") {
            return 2;
        }
        if (hit & (1 << 11)) != 0 && contains_ci(bytes, b"segmentation") {
            return 2;
        }
    }
    if (hit & TRI_WEAK_MASK) != 0 {
        if (hit & (1 << 0)) != 0 && contains_ci(bytes, b"error") {
            return 1;
        }
        if (hit & (1 << 1)) != 0 && contains_ci(bytes, b"fail") {
            return 1;
        }
        if (hit & (1 << 12)) != 0 && contains_ci(bytes, b"expected") {
            return 1;
        }
        if (hit & (1 << 13)) != 0 && contains_ci(bytes, b"actual") {
            return 1;
        }
        if (hit & (1 << 14)) != 0 && contains_ci(bytes, b"cannot") {
            return 1;
        }
        if (hit & (1 << 15)) != 0 && contains_ci(bytes, b"can't") {
            return 1;
        }
        if (hit & (1 << 16)) != 0 && contains_ci(bytes, b"not found") {
            return 1;
        }
        if (hit & (1 << 17)) != 0 && contains_ci(bytes, b"denied") {
            return 1;
        }
        if (hit & (1 << 18)) != 0 && contains_ci(bytes, b"not permitted") {
            return 1;
        }
        if (hit & (1 << 19)) != 0 && contains_ci(bytes, b"no such") {
            return 1;
        }
    }
    0
}

#[inline]
fn weight_line(line: &str, low_buf: &mut String) -> u8 {
    if line.is_ascii() {
        let c = weight_ascii_class(line.as_bytes());
        return if c == 3 { 0 } else { c };
    }
    low_buf.clear();
    for ch in line.chars() {
        for lc in ch.to_lowercase() {
            low_buf.push(lc);
        }
    }
    let c = weight_ascii_class(low_buf.as_bytes());
    if c == 3 {
        0
    } else if c == 2 || low_buf.contains('✗') || low_buf.contains('✕') {
        2
    } else {
        c
    }
}

/// Rarest-byte 32-byte chunked needle finder so `telling` locates `dir` at memory bandwidth,
/// falling back to stdlib Two-Way (`str::find`) if rare-byte collisions repeat so hostile inputs
/// stay strictly O(n).
struct DirFinder<'a> {
    needle_str: &'a str,
    needle: &'a [u8],
    rare_off: usize,
    rare_byte: u8,
}

impl<'a> DirFinder<'a> {
    fn new(needle: &'a str) -> Self {
        let nb = needle.as_bytes();
        let mut best_off = 0usize;
        let mut best_score = u8::MAX;
        for (i, &b) in nb.iter().enumerate() {
            let score = match b {
                b' ' | b'e' | b't' | b'a' | b'o' | b'i' | b'n' | b's' | b'r' | b'/' => 4,
                b'l' | b'c' | b'd' | b'u' | b'h' | b'm' | b'p' | b'.' | b'-' | b'_' | b':' | b'0'..=b'9' => 3,
                b'a'..=b'z' => 2,
                b'A'..=b'Z' => 1,
                _ => 0,
            };
            if score < best_score {
                best_score = score;
                best_off = i;
            }
        }
        let rare_byte = nb.get(best_off).copied().unwrap_or(0);
        Self { needle_str: needle, needle: nb, rare_off: best_off, rare_byte }
    }

    #[inline]
    fn find_from(&self, haystack: &[u8], from: usize) -> usize {
        let n = self.needle.len();
        if n == 0 || from + n > haystack.len() {
            return usize::MAX;
        }
        let rare = self.rare_byte;
        let off = self.rare_off;
        let search_start = from + off;
        let search_end = haystack.len() - (n - 1 - off);
        let region = &haystack[search_start..search_end];
        let (chunks, rem) = region.as_chunks::<32>();
        let mut base = search_start;
        let mut misses = 0u8;
        for chunk in chunks {
            if chunk.iter().fold(false, |found, &b| found | (b == rare)) {
                for (j, &b) in chunk.iter().enumerate() {
                    if b == rare {
                        let start = base + j - off;
                        if &haystack[start..start + n] == self.needle {
                            return start;
                        }
                        misses += 1;
                        if misses >= 4 {
                            return self.find_linear(haystack, start + 1);
                        }
                    }
                }
            }
            base += 32;
        }
        for (j, &b) in rem.iter().enumerate() {
            if b == rare {
                let start = base + j - off;
                if &haystack[start..start + n] == self.needle {
                    return start;
                }
                misses += 1;
                if misses >= 4 {
                    return self.find_linear(haystack, start + 1);
                }
            }
        }
        usize::MAX
    }

    #[cold]
    fn find_linear(&self, haystack: &[u8], from: usize) -> usize {
        if from + self.needle.len() > haystack.len() {
            return usize::MAX;
        }
        if let Ok(s) = std::str::from_utf8(&haystack[from..]) {
            return s.find(self.needle_str).map_or(usize::MAX, |rel| from + rel);
        }
        haystack[from..].windows(self.needle.len()).position(|w| w == self.needle).map_or(usize::MAX, |rel| from + rel)
    }
}

fn strip_substring_into(src: &str, needle: &str, dst: &mut String) {
    dst.clear();
    let mut rest = src;
    while let Some(pos) = rest.find(needle) {
        dst.push_str(&rest[..pos]);
        rest = &rest[pos + needle.len()..];
    }
    dst.push_str(rest);
}

fn strip_dir_into<'a>(line: &'a str, dir: &str, file_dir: &str, dir_buf: &'a mut String, dir_tmp: &mut String) -> &'a str {
    if line.contains(file_dir) {
        strip_substring_into(line, file_dir, dir_tmp);
        strip_substring_into(dir_tmp, dir, dir_buf);
    } else {
        strip_substring_into(line, dir, dir_buf);
    }
    dir_buf.as_str()
}

#[inline]
fn is_foreign_bytes(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let rest = &bytes[i..];
    if rest.len() < 10 || rest[0] != b'a' || rest[1] != b't' || rest[2] != b' ' {
        return false;
    }
    // Every entry in `FOREIGN` contains `/`; scan for `/` once and match only plausible anchors.
    let mut pos = 3;
    while pos < rest.len() {
        let Some(rel) = rest[pos..].iter().position(|&b| b == b'/') else {
            return false;
        };
        let slash = pos + rel;
        let tail = &rest[slash..];
        if (tail.starts_with(b"/rustc/") || tail.starts_with(b"/node_modules/") || tail.starts_with(b"/usr/local/go/src/"))
            || (slash >= 13 && &rest[slash - 13..=slash] == b"node:internal/")
            || (slash >= 9 && &rest[slash - 9..=slash] == b"java.base/")
        {
            return true;
        }
        pos = slash + 1;
    }
    false
}

#[inline]
fn is_foreign(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let trimmed = if i < bytes.len() && bytes[i] > 0x20 && bytes[i] < 0x80 { &line[i..] } else { line.trim_start() };
    trimmed.starts_with("at ") && bytes.contains(&b'/') && FOREIGN.iter().any(|place| line.contains(place))
}

#[inline]
fn is_rule_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && matches!(bytes[0], b'=' | b'-' | b'_' | b'*') && bytes.iter().all(|&b| matches!(b, b'=' | b'-' | b'_' | b'*'))
}

#[inline]
fn trim_ascii_whitespace_end(mut bytes: &[u8]) -> &[u8] {
    while let Some(&last) = bytes.last() {
        if last == b' ' || last == b'\t' || last == b'\x0b' || last == b'\x0c' || last == b'\r' {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Single-pass fused scanner for lines starting with ESC (`\x1b`), combining `\n` search,
/// single non-`file://` `dir` stripping, and ANSI/control stripping directly into `short_buf`
/// using 8-byte SWAR chunks for plain runs. Returns `Some((end, trimmed_len))` on success, or
/// `None` (leaving `*pos` unchanged) to fall back to the general path on `\r`, non-ASCII,
/// `file://`, multiple `dir` matches, or lines exceeding 210 output bytes.
#[inline]
#[allow(clippy::too_many_arguments)]
fn scan_esc_line(
    bytes: &[u8],
    pos: &mut usize,
    dir_bytes: &[u8],
    rare: u8,
    rare_off: usize,
    check_dir: bool,
    short_buf: &mut [u8; 224],
) -> Option<(usize, usize)> {
    let start = *pos;
    let slice = &bytes[start..];
    let len = slice.len();
    let dir_len = dir_bytes.len();
    let rare_splat = SWAR_LO * u64::from(rare);

    let mut i = 0usize;
    let mut out_len = 0usize;
    let mut skipped_dir = false;
    let mut run_start = 0usize;
    let mut misses = 0u8;

    while i < len {
        let b = slice[i];
        if b == b'\n' {
            *pos = start + i + 1;
            while out_len > 0 && matches!(short_buf[out_len - 1], b' ' | b'\t') {
                out_len -= 1;
            }
            return Some((start + i, out_len));
        }
        if is_plain_ascii(b) {
            // Fast 8-byte SWAR copy while printable ASCII and free of `rare`.
            while i + 8 <= len && out_len + 8 <= 220 {
                let w = u64::from_le_bytes([
                    slice[i], slice[i + 1], slice[i + 2], slice[i + 3], slice[i + 4], slice[i + 5], slice[i + 6], slice[i + 7],
                ]);
                let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
                let non_print = w | (lo + SWAR_LO) | !(lo + 0x6060_6060_6060_6060);
                let rx = w ^ rare_splat;
                let rm = rx.wrapping_sub(SWAR_LO) & !rx;
                if ((non_print | rm) & SWAR_HI) != 0 {
                    break;
                }
                short_buf[out_len..out_len + 8].copy_from_slice(&slice[i..i + 8]);
                out_len += 8;
                i += 8;
            }
            while i < len {
                let c = slice[i];
                if !is_plain_ascii(c) {
                    break;
                }
                if check_dir && c == rare && i >= rare_off {
                    let rel = i - rare_off;
                    if rel + dir_len <= len && &slice[rel..rel + dir_len] == dir_bytes {
                        if rel < run_start || skipped_dir || rel == 0 || (rel >= 7 && &slice[rel - 7..rel] == b"file://") {
                            return None;
                        }
                        out_len -= rare_off;
                        i = rel + dir_len;
                        run_start = i;
                        skipped_dir = true;
                        break;
                    }
                    misses += 1;
                    if misses >= 4 {
                        return None;
                    }
                }
                if out_len >= 220 {
                    return None;
                }
                short_buf[out_len] = c;
                out_len += 1;
                i += 1;
            }
        } else if b == b'\x1b' {
            i += 1;
            if i >= len {
                break;
            }
            match slice[i] {
                b'\n' => {
                    *pos = start + i + 1;
                    while out_len > 0 && matches!(short_buf[out_len - 1], b' ' | b'\t') {
                        out_len -= 1;
                    }
                    return Some((start + i, out_len));
                }
                b'\r' | 0x80..=0xFF => return None,
                b'[' => {
                    i += 1;
                    while i < len {
                        let c = slice[i];
                        if c == b'\n' {
                            *pos = start + i + 1;
                            while out_len > 0 && matches!(short_buf[out_len - 1], b' ' | b'\t') {
                                out_len -= 1;
                            }
                            return Some((start + i, out_len));
                        }
                        if c == b'\r' || c >= 0x80 || (check_dir && c == rare) {
                            return None;
                        }
                        i += 1;
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                    run_start = i;
                }
                b']' => {
                    i += 1;
                    while i < len {
                        let c = slice[i];
                        if c == b'\n' {
                            *pos = start + i + 1;
                            while out_len > 0 && matches!(short_buf[out_len - 1], b' ' | b'\t') {
                                out_len -= 1;
                            }
                            return Some((start + i, out_len));
                        }
                        if c == b'\r' || c >= 0x80 || (check_dir && c == rare) {
                            return None;
                        }
                        i += 1;
                        if c == 0x07 || c == b'\\' {
                            break;
                        }
                    }
                    run_start = i;
                }
                c => {
                    if check_dir && c == rare {
                        return None;
                    }
                    i += 1;
                    run_start = i;
                }
            }
        } else if b == b'\r' || b >= 0x80 || (check_dir && b == rare) {
            return None;
        } else {
            i += 1;
            run_start = i;
        }
    }
    *pos = bytes.len() + 1;
    while out_len > 0 && matches!(short_buf[out_len - 1], b' ' | b'\t') {
        out_len -= 1;
    }
    Some((bytes.len(), out_len))
}

/// Strips ANSI escapes and control bytes from one ASCII slice (no `\r`, no non-ASCII) into `out`,
/// returning `true` if the slice ended cleanly outside an escape sequence, or `false` if an
/// escape remained open at the end of the slice.
#[inline]
fn plain_ascii_no_cr_chunk(bytes: &[u8], out: &mut Vec<u8>) -> bool {
    let mut i = 0usize;
    while i < bytes.len() && out.len() <= 2000 {
        let b = bytes[i];
        if is_plain_ascii(b) {
            let start = i;
            let max_end = bytes.len().min(start + (2001 - out.len()));
            i += 1;
            while i + 8 <= max_end {
                let w = u64::from_le_bytes([
                    bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7],
                ]);
                let np = swar_non_plain(w);
                if np != 0 {
                    i += (np.trailing_zeros() >> 3) as usize;
                    break;
                }
                i += 8;
            }
            while i < max_end && is_plain_ascii(bytes[i]) {
                i += 1;
            }
            out.extend_from_slice(&bytes[start..i]);
        } else if b == b'\x1b' {
            i += 1;
            if i >= bytes.len() {
                return false;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    let mut closed = false;
                    while i < bytes.len() {
                        let c = bytes[i];
                        i += 1;
                        if c.is_ascii_alphabetic() {
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return false;
                    }
                }
                b']' => {
                    i += 1;
                    let mut closed = false;
                    while i < bytes.len() {
                        let c = bytes[i];
                        i += 1;
                        if c == 0x07 || c == b'\\' {
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return false;
                    }
                }
                _ => i += 1,
            }
        } else {
            i += 1;
        }
    }
    true
}

#[inline]
fn finish_plain_ascii_bytes(out: &mut Vec<u8>) {
    while out.last().is_some_and(|&b| b == b' ' || b == b'\t') {
        out.pop();
    }
    if out.len() > 220 {
        out.truncate(219);
        out.extend_from_slice("…".as_bytes());
    }
}

/// Fast ASCII-only `plain` path when the line has escapes/controls but no `\r` and no non-ASCII.
/// Writes directly into a byte buffer to avoid redundant UTF-8 checks during Pass 1.
#[inline]
fn plain_ascii_no_cr(bytes: &[u8], out: &mut Vec<u8>) {
    let bytes = trim_ascii_whitespace_end(bytes);
    out.clear();
    plain_ascii_no_cr_chunk(bytes, out);
    finish_plain_ascii_bytes(out);
}

struct TellingLine {
    start: usize,
    end: usize,
    all_plain: bool,
    all_ascii: bool,
    has_cr: bool,
    first_rare: usize,
    pair_hit: bool,
}

/// Tight continuation loop once a line is known to be non-plain (e.g. ANSI escape): skips
/// `swar_non_plain` and `PAIR_TABLE` for the remainder of the line.
#[inline]
#[allow(clippy::too_many_arguments)]
fn finish_non_plain_line(
    start: usize,
    mut i: usize,
    mut ci: usize,
    chunks: &[[u8; 8]],
    tail: &[u8],
    rare: u8,
    mut or_acc: u64,
    mut cr_acc: u64,
    mut first_rare: usize,
    pos: &mut usize,
) -> TellingLine {
    while ci < chunks.len() {
        let w = u64::from_le_bytes(chunks[ci]);
        let lf = swar_eq(w, b'\n');
        if lf != 0 {
            let lane = (lf.trailing_zeros() >> 3) as usize;
            if lane > 0 {
                let mask = (1u64 << (lane * 8)) - 1;
                or_acc |= w & mask;
                cr_acc |= swar_eq(w, b'\r') & mask;
                if first_rare == usize::MAX {
                    let rm = swar_eq(w, rare) & mask;
                    if rm != 0 {
                        first_rare = i + (rm.trailing_zeros() >> 3) as usize;
                    }
                }
            }
            let end = start + i + lane;
            *pos = end + 1;
            return TellingLine { start, end, all_plain: false, all_ascii: (or_acc & SWAR_HI) == 0, has_cr: cr_acc != 0, first_rare, pair_hit: false };
        }
        or_acc |= w;
        cr_acc |= swar_eq(w, b'\r');
        if first_rare == usize::MAX {
            let rm = swar_eq(w, rare);
            if rm != 0 {
                first_rare = i + (rm.trailing_zeros() >> 3) as usize;
            }
        }
        ci += 1;
        i += 8;
    }
    let mut non_ascii = (or_acc & SWAR_HI) != 0;
    let mut has_cr = cr_acc != 0;
    let mut tail_len = tail.len();
    for (j, &b) in tail.iter().enumerate() {
        if b == b'\n' {
            tail_len = j;
            break;
        }
        non_ascii |= b >= 0x80;
        has_cr |= b == b'\r';
        if first_rare == usize::MAX && b == rare {
            first_rare = i + j;
        }
    }
    let end = start + i + tail_len;
    *pos = end + 1;
    TellingLine { start, end, all_plain: false, all_ascii: !non_ascii, has_cr, first_rare, pair_hit: false }
}

/// Single-pass SWAR line scanner for `telling`: splits on `\n` (matching `str::split('\n')`)
/// while simultaneously checking plain-ASCII, UTF-8 ASCII, `\r`, `dir`'s rare byte, and
/// (when `want_weight` is true on clean lines) the stride-2 4-byte keyword pair filter on the
/// same `u64` loads.
#[inline]
fn next_telling_line(bytes: &[u8], pos: &mut usize, rare: u8, want_weight: bool) -> Option<TellingLine> {
    if *pos > bytes.len() {
        return None;
    }
    let start = *pos;
    let slice = &bytes[start..];
    let (chunks, tail) = slice.as_chunks::<8>();

    // Fast path for lines starting with ESC (e.g. colored build/test output).
    if !slice.is_empty() && slice[0] == b'\x1b' {
        return Some(finish_non_plain_line(start, 0, 0, chunks, tail, rare, 0, 0, usize::MAX, pos));
    }

    let rare_splat = SWAR_LO * u64::from(rare);
    let mut i = 0usize;
    let mut ci = 0usize;
    let mut non_plain = false;
    let mut non_ascii = false;
    let mut has_cr = false;
    let mut first_rare = usize::MAX;
    let mut h0 = 0u64;
    let mut h1 = 0u64;
    let mut ai = 0u64;
    let mut prev = 0u64;

    // Hot 1-branch loop for clean printable ASCII words with no `\n`, `\t`, escapes, or `rare`.
    if want_weight {
        while ci < chunks.len() {
            let w = u64::from_le_bytes(chunks[ci]);
            let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
            let non_print = w | (lo + SWAR_LO) | !(lo + 0x6060_6060_6060_6060);
            let rx = w ^ rare_splat;
            let rm = rx.wrapping_sub(SWAR_LO) & !rx;
            if ((non_print | rm) & SWAR_HI) != 0 {
                let lf = swar_eq(w, b'\n');
                if lf != 0 {
                    let lane = (lf.trailing_zeros() >> 3) as usize;
                    if lane == 0 {
                        let end = start + i;
                        *pos = end + 1;
                        let pair_hit = (end - start) >= 4 && ((((h0 | h1) & PAIR_TRANS_MASK) | (ai & PAIR_ODD_AI_BIT)) != 0);
                        return Some(TellingLine { start, end, all_plain: true, all_ascii: true, has_cr: false, first_rare: usize::MAX, pair_hit });
                    }
                    let mask = (1u64 << (lane * 8)) - 1;
                    if (swar_non_plain(w) & mask) == 0 && (rm & SWAR_HI & mask) == 0 {
                        if lane >= 2 {
                            let v1 = PAIR_TABLE[((w & 0x1F) | ((w >> 3) & 0x3E0)) as usize];
                            h0 |= prev & (v1 >> PAIR_TRANS_BITS);
                            ai |= v1;
                            prev = v1;
                            if lane >= 4 {
                                let v2 = PAIR_TABLE[(((w >> 16) & 0x1F) | ((w >> 19) & 0x3E0)) as usize];
                                h1 |= prev & (v2 >> PAIR_TRANS_BITS);
                                ai |= v2;
                                prev = v2;
                                if lane >= 6 {
                                    let v3 = PAIR_TABLE[(((w >> 32) & 0x1F) | ((w >> 35) & 0x3E0)) as usize];
                                    h0 |= prev & (v3 >> PAIR_TRANS_BITS);
                                    ai |= v3;
                                }
                            }
                        }
                        let end = start + i + lane;
                        *pos = end + 1;
                        let pair_hit = (end - start) >= 4 && ((((h0 | h1) & PAIR_TRANS_MASK) | (ai & PAIR_ODD_AI_BIT)) != 0);
                        return Some(TellingLine { start, end, all_plain: true, all_ascii: true, has_cr: false, first_rare: usize::MAX, pair_hit });
                    }
                }
                break;
            }
            let v1 = PAIR_TABLE[((w & 0x1F) | ((w >> 3) & 0x3E0)) as usize];
            let v2 = PAIR_TABLE[(((w >> 16) & 0x1F) | ((w >> 19) & 0x3E0)) as usize];
            let v3 = PAIR_TABLE[(((w >> 32) & 0x1F) | ((w >> 35) & 0x3E0)) as usize];
            let v4 = PAIR_TABLE[(((w >> 48) & 0x1F) | ((w >> 51) & 0x3E0)) as usize];
            h0 |= (prev & (v1 >> PAIR_TRANS_BITS)) | (v2 & (v3 >> PAIR_TRANS_BITS));
            h1 |= (v1 & (v2 >> PAIR_TRANS_BITS)) | (v3 & (v4 >> PAIR_TRANS_BITS));
            ai |= v1 | v2 | v3 | v4;
            prev = v4;
            ci += 1;
            i += 8;
        }
    }

    // Resume from the chunk that hit `\n`, `\t`, non-plain, or `rare` (or all chunks when !want_weight).
    while ci < chunks.len() {
        let w = u64::from_le_bytes(chunks[ci]);
        let lf = swar_eq(w, b'\n');
        if lf != 0 {
            let lane = (lf.trailing_zeros() >> 3) as usize;
            if lane > 0 {
                let mask = (1u64 << (lane * 8)) - 1;
                let np = swar_non_plain(w) & mask;
                if np != 0 {
                    non_plain = true;
                    non_ascii |= (w & SWAR_HI & mask) != 0;
                    has_cr |= (swar_eq(w, b'\r') & mask) != 0;
                }
                if first_rare == usize::MAX {
                    let rm = swar_eq(w, rare) & mask;
                    if rm != 0 {
                        first_rare = i + (rm.trailing_zeros() >> 3) as usize;
                    }
                }
                if want_weight && !non_plain && first_rare == usize::MAX && lane >= 2 {
                    let v1 = PAIR_TABLE[((w & 0x1F) | ((w >> 3) & 0x3E0)) as usize];
                    h0 |= prev & (v1 >> PAIR_TRANS_BITS);
                    ai |= v1;
                    prev = v1;
                    if lane >= 4 {
                        let v2 = PAIR_TABLE[(((w >> 16) & 0x1F) | ((w >> 19) & 0x3E0)) as usize];
                        h1 |= prev & (v2 >> PAIR_TRANS_BITS);
                        ai |= v2;
                        prev = v2;
                        if lane >= 6 {
                            let v3 = PAIR_TABLE[(((w >> 32) & 0x1F) | ((w >> 35) & 0x3E0)) as usize];
                            h0 |= prev & (v3 >> PAIR_TRANS_BITS);
                            ai |= v3;
                        }
                    }
                }
            }
            let end = start + i + lane;
            *pos = end + 1;
            let pair_hit = (end - start) >= 4 && ((((h0 | h1) & PAIR_TRANS_MASK) | (ai & PAIR_ODD_AI_BIT)) != 0);
            return Some(TellingLine { start, end, all_plain: !non_plain, all_ascii: !non_ascii, has_cr, first_rare, pair_hit });
        }
        if swar_non_plain(w) != 0 {
            let or_acc = w & SWAR_HI;
            let cr_acc = swar_eq(w, b'\r');
            if first_rare == usize::MAX {
                let rm = swar_eq(w, rare);
                if rm != 0 {
                    first_rare = i + (rm.trailing_zeros() >> 3) as usize;
                }
            }
            return Some(finish_non_plain_line(start, i + 8, ci + 1, chunks, tail, rare, or_acc, cr_acc, first_rare, pos));
        }
        if first_rare == usize::MAX {
            let rm = swar_eq(w, rare);
            if rm != 0 {
                first_rare = i + (rm.trailing_zeros() >> 3) as usize;
            }
        }
        if want_weight && first_rare == usize::MAX {
            let v1 = PAIR_TABLE[((w & 0x1F) | ((w >> 3) & 0x3E0)) as usize];
            let v2 = PAIR_TABLE[(((w >> 16) & 0x1F) | ((w >> 19) & 0x3E0)) as usize];
            let v3 = PAIR_TABLE[(((w >> 32) & 0x1F) | ((w >> 35) & 0x3E0)) as usize];
            let v4 = PAIR_TABLE[(((w >> 48) & 0x1F) | ((w >> 51) & 0x3E0)) as usize];
            h0 |= (prev & (v1 >> PAIR_TRANS_BITS)) | (v2 & (v3 >> PAIR_TRANS_BITS));
            h1 |= (v1 & (v2 >> PAIR_TRANS_BITS)) | (v3 & (v4 >> PAIR_TRANS_BITS));
            ai |= v1 | v2 | v3 | v4;
            prev = v4;
        }
        ci += 1;
        i += 8;
    }
    let mut tail_len = tail.len();
    for (j, &b) in tail.iter().enumerate() {
        if b == b'\n' {
            tail_len = j;
            break;
        }
        if !is_plain_ascii(b) {
            non_plain = true;
            non_ascii |= b >= 0x80;
            has_cr |= b == b'\r';
        }
        if first_rare == usize::MAX && b == rare {
            first_rare = i + j;
        }
    }
    let end = start + i + tail_len;
    *pos = end + 1;
    if want_weight && !non_plain && first_rare == usize::MAX {
        let (pairs, _) = tail[..tail_len].as_chunks::<2>();
        for pair in pairs {
            let v = PAIR_TABLE[pair_key(pair[0], pair[1])];
            h0 |= prev & (v >> PAIR_TRANS_BITS);
            ai |= v;
            prev = v;
        }
    }
    let pair_hit = (end - start) >= 4 && ((((h0 | h1) & PAIR_TRANS_MASK) | (ai & PAIR_ODD_AI_BIT)) != 0);
    Some(TellingLine { start, end, all_plain: !non_plain, all_ascii: !non_ascii, has_cr, first_rare, pair_hit })
}

#[derive(Default)]
struct WeightTracker {
    strong: Vec<usize>,
    weak: Vec<usize>,
    strong_hi: usize,
    strong_covered: usize,
    weak_hi: usize,
    weak_covered: usize,
}

impl WeightTracker {
    #[inline]
    fn needs_weight(&self, idx: usize) -> bool {
        !(self.strong_covered >= LINES && idx >= self.strong_hi + 7)
    }

    #[inline]
    fn record(&mut self, idx: usize, w: u8) {
        if w == 2 {
            let room = if self.strong.is_empty() { 9 } else { 4 };
            let lo = idx.saturating_sub(1);
            let hi = idx + room;
            if hi > self.strong_hi {
                self.strong_covered += hi - lo.max(self.strong_hi);
                self.strong_hi = hi;
            }
            self.strong.push(idx);
        } else if w == 1 && !(self.weak_covered >= LINES * 2 && idx >= self.weak_hi + 7) {
            let room = if self.weak.is_empty() { 9 } else { 4 };
            let lo = idx.saturating_sub(1);
            let hi = idx + room;
            if hi > self.weak_hi {
                self.weak_covered += hi - lo.max(self.weak_hi);
                self.weak_hi = hi;
            }
            self.weak.push(idx);
        }
    }
}

/// Truncates a plain-ASCII byte slice identically to `plain`, writing into `buf` only when > 220.
#[inline]
fn plain_clean_ascii_bytes<'a>(raw: &'a [u8], buf: &'a mut Vec<u8>) -> &'a [u8] {
    let trimmed = trim_ascii_whitespace_end(raw);
    if trimmed.len() <= 220 {
        return trimmed;
    }
    let slice = if trimmed.len() <= 2000 { trimmed } else { trim_ascii_whitespace_end(&trimmed[..2001]) };
    if slice.len() <= 220 {
        return slice;
    }
    buf.clear();
    buf.extend_from_slice(&slice[..219]);
    buf.extend_from_slice("…".as_bytes());
    buf.as_slice()
}

/// The lines of an output that tell the most, in their order, with gaps marked. Files in `dir`, where
/// the command ran, are named as they are in the project.
pub fn telling(output: &[u8], dir: &Path) -> String {
    let dir_str = format!("{}/", dir.display());
    let file_dir = format!("file://{dir_str}");
    let dir_bytes = dir_str.as_bytes();
    let dir_has_nl = dir_str.contains('\n');
    let owned_replaced: String;
    let source: &[u8] = if dir_has_nl {
        let raw_text = match std::str::from_utf8(output) {
            Ok(s) => Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(output),
        };
        owned_replaced = raw_text.replace(&file_dir, "").replace(&dir_str, "");
        owned_replaced.as_bytes()
    } else {
        output
    };

    let finder = (!dir_has_nl).then(|| DirFinder::new(&dir_str));
    let rare = finder.as_ref().map_or(b'\n', |f| f.rare_byte);
    let rare_off = finder.as_ref().map_or(0, |f| f.rare_off);
    let esc_check_dir = finder.is_some();
    let esc_dir_plain = dir_bytes.iter().all(|&b| is_plain_ascii(b));

    let mut spans: Vec<(usize, usize)> = Vec::with_capacity((source.len() / 64).min(65536));
    let mut weights = WeightTracker::default();
    let mut last_was_empty = false;

    let mut dir_bytes_buf: Vec<u8> = Vec::new();
    let mut plain_bytes_buf: Vec<u8> = Vec::new();
    let mut short_buf = [0u8; 224];
    let mut dir_buf = String::new();
    let mut dir_tmp = String::new();
    let mut plain_buf = String::new();
    let mut low_buf = String::new();

    let mut pos = 0usize;
    while pos <= source.len() {
        // Single-pass shortcut for colored lines starting with ESC (`\x1b`).
        if esc_dir_plain
            && pos < source.len()
            && source[pos] == b'\x1b'
            && let line_start = pos
            && let Some((line_end, trimmed_len)) = scan_esc_line(source, &mut pos, dir_bytes, rare, rare_off, esc_check_dir, &mut short_buf)
        {
            let p_bytes = &short_buf[..trimmed_len];
            if p_bytes.is_empty() || is_rule_bytes(p_bytes) {
                if !last_was_empty {
                    spans.push((0, 0));
                    last_was_empty = true;
                }
                continue;
            }
            last_was_empty = false;
            let idx = spans.len();
            spans.push((line_start, line_end));
            if weights.needs_weight(idx) {
                let c = weight_ascii_class(p_bytes);
                weights.record(idx, if c == 3 { 0 } else { c });
            }
            continue;
        }

        let Some(line) = next_telling_line(source, &mut pos, rare, weights.needs_weight(spans.len())) else {
            break;
        };
        let TellingLine { start, end, all_plain, all_ascii, has_cr, first_rare, pair_hit } = line;
        let raw = &source[start..end];

        // Ultra-fast path: clean ASCII line that cannot contain `dir_str`.
        if all_plain && (first_rare == usize::MAX || finder.is_none()) {
            if is_foreign_bytes(raw) {
                continue;
            }
            let p_bytes = plain_clean_ascii_bytes(raw, &mut plain_bytes_buf);
            if p_bytes.is_empty() || is_rule_bytes(p_bytes) {
                if !last_was_empty {
                    spans.push((0, 0));
                    last_was_empty = true;
                }
                continue;
            }
            last_was_empty = false;
            let idx = spans.len();
            spans.push((start, end));
            if pair_hit && weights.needs_weight(idx) {
                let c = weight_ascii_verify_slow(p_bytes);
                weights.record(idx, if c == 3 { 0 } else { c });
            }
            continue;
        }

        // General ASCII path (ANSI escapes, control chars, '\r', or rare byte hit for `dir`).
        if all_ascii {
            let n = dir_bytes.len();
            let dir_rel = if let Some(ref f) = finder
                && first_rare != usize::MAX
            {
                if first_rare >= f.rare_off && first_rare - f.rare_off + n <= raw.len() && &raw[first_rare - f.rare_off..first_rare - f.rare_off + n] == dir_bytes {
                    first_rare - f.rare_off
                } else {
                    f.find_from(raw, (first_rare + 1).saturating_sub(f.rare_off))
                }
            } else {
                usize::MAX
            };
            let unique_dir = dir_rel != usize::MAX && (dir_rel + 1 + n > raw.len() || finder.as_ref().is_none_or(|f| f.find_from(raw, dir_rel + 1) == usize::MAX));

            let after_dir_bytes: &[u8] = if dir_rel != usize::MAX {
                if unique_dir && !(dir_rel >= 7 && &raw[dir_rel - 7..dir_rel] == b"file://") {
                    dir_bytes_buf.clear();
                    dir_bytes_buf.extend_from_slice(&raw[..dir_rel]);
                    dir_bytes_buf.extend_from_slice(&raw[dir_rel + n..]);
                    dir_bytes_buf.as_slice()
                } else if let Ok(s) = std::str::from_utf8(raw) {
                    strip_dir_into(s, &dir_str, &file_dir, &mut dir_buf, &mut dir_tmp).as_bytes()
                } else {
                    raw
                }
            } else {
                raw
            };

            if (!has_cr && is_foreign_bytes(after_dir_bytes)) || (has_cr && std::str::from_utf8(after_dir_bytes).is_ok_and(is_foreign)) {
                continue;
            }
            let p_bytes: &[u8] = if !has_cr {
                if all_plain {
                    plain_clean_ascii_bytes(after_dir_bytes, &mut plain_bytes_buf)
                } else {
                    plain_ascii_no_cr(after_dir_bytes, &mut plain_bytes_buf);
                    plain_bytes_buf.as_slice()
                }
            } else if let Ok(s) = std::str::from_utf8(after_dir_bytes) {
                plain_into(s, &mut plain_buf).as_bytes()
            } else {
                b""
            };
            if p_bytes.is_empty() || is_rule_bytes(p_bytes) {
                if !last_was_empty {
                    spans.push((0, 0));
                    last_was_empty = true;
                }
                continue;
            }
            last_was_empty = false;
            let idx = spans.len();
            spans.push((start, end));
            if weights.needs_weight(idx) {
                let c = weight_ascii_class(p_bytes);
                weights.record(idx, if c == 3 { 0 } else { c });
            }
            continue;
        }

        // Non-ASCII / invalid-UTF-8 line path.
        let decoded = match std::str::from_utf8(raw) {
            Ok(s) => Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(raw),
        };
        let after_dir = if !dir_has_nl && decoded.contains(&dir_str) { strip_dir_into(&decoded, &dir_str, &file_dir, &mut dir_buf, &mut dir_tmp) } else { &decoded };
        if is_foreign(after_dir) {
            continue;
        }
        let p = plain_into(after_dir, &mut plain_buf);
        if p.is_empty() || is_rule_bytes(p.as_bytes()) {
            if !last_was_empty {
                spans.push((0, 0));
                last_was_empty = true;
            }
            continue;
        }
        last_was_empty = false;
        let idx = spans.len();
        spans.push((start, end));
        if weights.needs_weight(idx) {
            weights.record(idx, weight_line(p, &mut low_buf));
        }
    }

    if spans.last() == Some(&(0, 0)) {
        spans.pop();
    }
    let n_lines = spans.len();
    if n_lines == 0 {
        return String::new();
    }

    let mut kept = [0usize; LINES];
    let mut kept_len = 0usize;
    if n_lines <= LINES {
        for (i, slot) in kept[..n_lines].iter_mut().enumerate() {
            *slot = i;
        }
        kept_len = n_lines;
    } else {
        let mut add = |range: std::ops::Range<usize>| -> bool {
            let end = range.end.min(n_lines);
            for idx in range.start..end {
                if kept_len == LINES {
                    return true;
                }
                if !kept[..kept_len].contains(&idx) {
                    kept[kept_len] = idx;
                    kept_len += 1;
                }
            }
            kept_len == LINES
        };
        let mut full = add(n_lines - 6..n_lines);
        // The first reason often causes the rest, so it gets the most room.
        for list in [&weights.strong, &weights.weak] {
            if full {
                break;
            }
            let mut room = 9;
            for &i in list {
                full = add(i.saturating_sub(1)..i + room);
                room = 4;
                if full {
                    break;
                }
            }
        }
        // Nothing that looks like a reason: the end is the best guess.
        for i in (0..n_lines).rev() {
            if full {
                break;
            }
            full = add(i..i + 1);
        }
        kept[..kept_len].sort_unstable();
    }

    let mut out = String::with_capacity(kept_len * 96);
    let mut prev_end = 0usize;
    for &idx in &kept[..kept_len] {
        if idx > prev_end {
            let _ = writeln!(out, "[{} lines]", idx - prev_end);
        }
        let (s, e) = spans[idx];
        if s != e {
            let raw = &source[s..e];
            let decoded = match std::str::from_utf8(raw) {
                Ok(s) => Cow::Borrowed(s),
                Err(_) => String::from_utf8_lossy(raw),
            };
            let after_dir = if !dir_has_nl && decoded.contains(&dir_str) { strip_dir_into(&decoded, &dir_str, &file_dir, &mut dir_buf, &mut dir_tmp) } else { &decoded };
            out.push_str(plain_into(after_dir, &mut plain_buf));
        }
        out.push('\n');
        prev_end = idx + 1;
    }
    let trimmed_len = trim_end_fast(&out).len();
    out.truncate(trimmed_len);
    out
}

/// Printable ASCII plus `\t`: never needs escape stripping or UTF-8 decoding in [`plain_into`].
#[inline(always)]
fn is_plain_ascii(b: u8) -> bool {
    (b.wrapping_sub(0x20) < 0x5f) | (b == b'\t')
}

#[inline(always)]
fn is_digit(b: u8) -> bool {
    b.wrapping_sub(b'0') < 10
}

/// Offset of the first non-plain-ASCII byte, or `bytes.len()` if all bytes are plain ASCII.
#[inline]
fn first_non_plain_ascii(bytes: &[u8]) -> usize {
    let (chunks, rem) = bytes.as_chunks::<32>();
    let mut i = 0;
    for chunk in chunks {
        if !chunk.iter().fold(true, |ok, &b| ok & is_plain_ascii(b)) {
            return i + chunk.iter().position(|&b| !is_plain_ascii(b)).unwrap_or(0);
        }
        i += 32;
    }
    i + rem.iter().position(|&b| !is_plain_ascii(b)).unwrap_or(rem.len())
}

/// Last ASCII digit index in `bytes`, scanning 32-byte chunks backwards.
#[inline]
fn last_ascii_digit(bytes: &[u8]) -> Option<usize> {
    let mut end = bytes.len();
    while end >= 32 {
        let start = end - 32;
        let chunk = &bytes[start..end];
        if chunk.iter().fold(false, |found, &b| found | is_digit(b)) {
            return chunk.iter().rposition(|&b| is_digit(b)).map(|p| start + p);
        }
        end = start;
    }
    bytes[..end].iter().rposition(|&b| is_digit(b))
}

#[inline]
fn trim_end_fast(s: &str) -> &str {
    match s.as_bytes().last() {
        Some(&b) if b > 0x20 && b < 0x80 => s,
        _ => s.trim_end(),
    }
}

/// Truncates `out` in place to at most `max` chars with a trailing `…`, matching `short(out, max)`.
#[inline]
fn short_in_place(out: &mut String, max: usize) {
    if out.len() <= max {
        return;
    }
    let keep = max.saturating_sub(1);
    if out.is_ascii() {
        out.truncate(keep);
        out.push('…');
        return;
    }
    if let Some((idx, c)) = out.char_indices().nth(keep)
        && idx + c.len_utf8() < out.len()
    {
        out.truncate(idx);
        out.push('…');
    }
}

fn plain_slow_from(line: &str, start: usize, out: &mut String) {
    out.clear();
    let bytes = line.as_bytes();
    let mut i = start;
    if start > 0 {
        out.push_str(&line[..start]);
    }
    while i < bytes.len() {
        let b = bytes[i];
        if is_plain_ascii(b) {
            let max_take = 2001 - out.len();
            let avail = (bytes.len() - i).min(max_take);
            let run = 1 + first_non_plain_ascii(&bytes[i + 1..i + avail]);
            out.push_str(&line[i..i + run]);
            i += run;
        } else if b == b'\x1b' {
            i += 1;
            if i < bytes.len() {
                match bytes[i] {
                    b'[' => {
                        i += 1;
                        while i < bytes.len() {
                            let c = bytes[i];
                            i += 1;
                            if c.is_ascii_alphabetic() {
                                break;
                            }
                        }
                    }
                    b']' => {
                        i += 1;
                        while i < bytes.len() {
                            let c = bytes[i];
                            i += 1;
                            if c == 0x07 || c == b'\\' {
                                break;
                            }
                        }
                    }
                    _ => {
                        if let Some(c) = line[i..].chars().next() {
                            i += c.len_utf8();
                        }
                    }
                }
            }
        } else if b < 0x80 {
            i += 1;
        } else {
            let Some(c) = line[i..].chars().next() else { break };
            i += c.len_utf8();
            if !c.is_control() {
                out.push(c);
            }
        }
        if out.len() > 2000 {
            break;
        }
    }
    let trimmed_len = trim_end_fast(out).len();
    out.truncate(trimmed_len);
    short_in_place(out, 220);
}

/// Terminal-visible form of `line`, borrowing directly on clean ASCII `<= 220` bytes and otherwise
/// writing into `buf`.
fn plain_into<'a>(line: &'a str, buf: &'a mut String) -> &'a str {
    let line = trim_end_fast(line);
    if line.len() <= 2000 {
        let bad = first_non_plain_ascii(line.as_bytes());
        if bad == line.len() {
            if line.len() <= 220 {
                return line;
            }
            buf.clear();
            buf.push_str(&line[..219]);
            buf.push('…');
            return buf.as_str();
        }
        if let Some(rel_cr) = line.as_bytes()[bad..].iter().rposition(|&b| b == b'\r') {
            let sub = &line[bad + rel_cr + 1..];
            let sub_bad = first_non_plain_ascii(sub.as_bytes());
            if sub_bad == sub.len() {
                if sub.len() <= 220 {
                    return sub;
                }
                buf.clear();
                buf.push_str(&sub[..219]);
                buf.push('…');
                return buf.as_str();
            }
            plain_slow_from(sub, sub_bad, buf);
            return buf.as_str();
        }
        plain_slow_from(line, bad, buf);
        return buf.as_str();
    }
    let line = match line.as_bytes().iter().rposition(|&b| b == b'\r') {
        Some(pos) => &line[pos + 1..],
        None => line,
    };
    let scan_len = line.len().min(2001);
    let bad = first_non_plain_ascii(&line.as_bytes()[..scan_len]);
    if bad == scan_len {
        let trimmed = if line.len() > 2000 { line[..2001].trim_ascii_end() } else { line };
        if trimmed.len() <= 220 {
            return trimmed;
        }
        buf.clear();
        buf.push_str(&trimmed[..219]);
        buf.push('…');
        return buf.as_str();
    }
    plain_slow_from(line, bad, buf);
    buf.as_str()
}

/// A line as it would look on a terminal in the end, without colours.
#[cfg(test)]
fn plain(line: &str) -> String {
    let mut buf = String::new();
    plain_into(line, &mut buf).to_owned()
}

/// The last number in an output: "p99: 4.25 ms" gives 4.25.
pub fn last_number(output: &[u8]) -> Option<f64> {
    let mut end = output.len();
    let mut plain_buf = String::new();
    while let Some(digit_pos) = last_ascii_digit(&output[..end]) {
        let line_start = output[..digit_pos].iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
        let raw = match output[digit_pos..end].iter().position(|&b| b == b'\n') {
            Some(rel) => {
                let raw = &output[line_start..digit_pos + rel];
                raw.strip_suffix(b"\r").unwrap_or(raw)
            }
            None => &output[line_start..end],
        };
        let text = match std::str::from_utf8(raw) {
            Ok(s) => Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(raw),
        };
        let line = plain_into(&text, &mut plain_buf);
        if let Some(n) = line
            .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .rev()
            .find_map(|word| word.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite()))
        {
            return Some(n);
        }
        if line_start == 0 {
            break;
        }
        end = line_start;
    }
    None
}

const SWAR_HI: u64 = 0x8080_8080_8080_8080;
const SWAR_LO: u64 = 0x0101_0101_0101_0101;

#[inline(always)]
fn swar_eq(w: u64, byte: u8) -> u64 {
    let x = w ^ (SWAR_LO * u64::from(byte));
    x.wrapping_sub(SWAR_LO) & !x & SWAR_HI
}

#[inline(always)]
fn swar_digit(w: u64) -> u64 {
    let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
    !w & !(lo + 0x4646_4646_4646_4646) & (lo + 0x5050_5050_5050_5050) & SWAR_HI
}

#[inline(always)]
fn swar_non_plain(w: u64) -> u64 {
    let lo = w & 0x7F7F_7F7F_7F7F_7F7F;
    let printable = !w & !(lo + SWAR_LO) & (lo + 0x6060_6060_6060_6060) & SWAR_HI;
    let tab = swar_eq(w, b'\t');
    !(printable | tab) & SWAR_HI
}

const SEP_RIGHT: u8 = 1;
const SEP_LEFT: u8 = 2;
const RAN_BYTE: [u8; 256] = {
    let mut t = [0u8; 256];
    t[b' ' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b',' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b';' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'(' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b')' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'|' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'\t' as usize] = SEP_RIGHT | SEP_LEFT;
    t[b'=' as usize] = SEP_LEFT;
    t[b':' as usize] = SEP_LEFT;
    // Line terminators act as right boundaries when scanning directly in the input buffer.
    t[b'\n' as usize] = SEP_RIGHT;
    t[b'\r' as usize] = SEP_RIGHT;
    t
};

#[inline]
fn check_u32_at(bytes: &[u8], start: usize) -> bool {
    let left_ok = if start == 0 {
        true
    } else {
        let prev = bytes[start - 1];
        if (RAN_BYTE[prev as usize] & SEP_LEFT) != 0 {
            true
        } else if prev == b'+' {
            start == 1 || (RAN_BYTE[bytes[start - 2] as usize] & SEP_LEFT) != 0
        } else {
            false
        }
    };
    if !left_ok {
        return false;
    }
    let mut end = start + 1;
    while end < bytes.len() && is_digit(bytes[end]) {
        end += 1;
    }
    while end < bytes.len() && bytes[end] == b'.' {
        end += 1;
    }
    end == bytes.len() || (RAN_BYTE[bytes[end] as usize] & SEP_RIGHT) != 0
}

#[inline]
fn word_has_u32(bytes: &[u8], base: usize, dm: u64, prev_was_digit: bool) -> bool {
    let prev_dm = (dm << 8) | if prev_was_digit { 0x80 } else { 0 };
    let mut starts = dm & !prev_dm;
    while starts != 0 {
        let lane = (starts.trailing_zeros() >> 3) as usize;
        if check_u32_at(bytes, base + lane) {
            return true;
        }
        starts &= starts - 1;
    }
    false
}

/// Yields `(raw_line, has_digit, all_plain_ascii, has_standalone_u32)` in a single SWAR pass,
/// matching `String::from_utf8_lossy(output).lines()` byte-for-byte.
#[inline]
fn next_ran_line<'a>(rest: &mut &'a [u8]) -> Option<(&'a [u8], bool, bool, bool)> {
    let bytes = *rest;
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut has_digit = false;
    let mut non_plain = false;
    let mut maybe_u32 = false;
    let mut prev_was_digit = false;
    let (chunks, tail) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let w = u64::from_le_bytes(*chunk);
        let lf = swar_eq(w, b'\n');
        if lf != 0 {
            let lane = (lf.trailing_zeros() >> 3) as usize;
            let end = i + lane;
            let line = &bytes[..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.len() > i {
                let mask = (1u64 << ((line.len() - i) * 8)) - 1;
                let dm = swar_digit(w) & mask;
                if dm != 0 {
                    has_digit = true;
                    if !maybe_u32 && !non_plain {
                        maybe_u32 = word_has_u32(bytes, i, dm, prev_was_digit);
                    }
                }
                non_plain |= (swar_non_plain(w) & mask) != 0;
            }
            *rest = &bytes[end + 1..];
            return Some((line, has_digit, !non_plain, maybe_u32));
        }
        let dm = swar_digit(w);
        non_plain |= swar_non_plain(w) != 0;
        if dm != 0 {
            has_digit = true;
            if !maybe_u32 && !non_plain {
                maybe_u32 = word_has_u32(bytes, i, dm, prev_was_digit);
            }
            prev_was_digit = (dm & (0x80u64 << 56)) != 0;
        } else {
            prev_was_digit = false;
        }
        i += 8;
    }
    for (j, &b) in tail.iter().enumerate() {
        if b == b'\n' {
            let end = i + j;
            let line = &bytes[..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            *rest = &bytes[end + 1..];
            return Some((line, has_digit, !non_plain, maybe_u32));
        }
        let d = is_digit(b);
        if d {
            has_digit = true;
            if !maybe_u32 && !non_plain && !prev_was_digit {
                maybe_u32 = check_u32_at(bytes, i + j);
            }
        }
        prev_was_digit = d;
        non_plain |= !is_plain_ascii(b);
    }
    *rest = &[];
    Some((bytes, has_digit, !non_plain, maybe_u32))
}

#[derive(Default)]
struct RanCounts {
    passed: Option<i64>,
    all: Option<i64>,
    skipped: Option<i64>,
    failures: Option<i64>,
    errors: Option<i64>,
}

/// Single-pass extraction of all runner count categories without allocating a token `Vec`.
/// Preserves the first-match semantics of scanning each keyword group independently.
fn scan_ran_line(line: &str) -> RanCounts {
    let mut out = RanCounts::default();
    let mut has_fail: Option<bool> = None;
    let count = |word: &str| word.parse::<u32>().ok().map(i64::from);
    let number = |word: Option<&str>| count(word?.trim_end_matches('.'));

    let mut words = line.split([' ', ',', ';', '(', ')', '|', '\t']).filter(|w| !w.is_empty()).peekable();
    let mut prev: Option<&str> = None;
    while let Some(word) = words.next() {
        let next = words.peek().copied();
        let b0 = word.as_bytes()[0];
        if matches!(b0, b'p' | b't' | b'e' | b'r' | b's' | b'i' | b'd' | b'f') {
            let (name, value) = word.split_once(['=', ':']).unwrap_or((word, ""));
            let key = name.trim_end_matches('.');
            let slot: Option<&mut Option<i64>> = match b0 {
                b'p' => match key {
                    "passed" | "passing" | "pass" => Some(&mut out.passed),
                    "pending" => Some(&mut out.skipped),
                    _ => None,
                },
                b't' => match key {
                    "tests" | "test" => Some(&mut out.all),
                    _ => None,
                },
                b'e' => match key {
                    "examples" => Some(&mut out.all),
                    "errors" | "error" => {
                        if *has_fail.get_or_insert_with(|| line.contains("fail")) {
                            Some(&mut out.errors)
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                b'r' => match key {
                    "runs" | "run" => Some(&mut out.all),
                    _ => None,
                },
                b's' => match key {
                    "skipped" | "skips" => Some(&mut out.skipped),
                    _ => None,
                },
                b'i' => match key {
                    "ignored" | "incomplete" => Some(&mut out.skipped),
                    _ => None,
                },
                b'd' => (key == "disabled").then_some(&mut out.skipped),
                b'f' => match key {
                    "failures" | "failure" => Some(&mut out.failures),
                    _ => None,
                },
                _ => None,
            };
            if let Some(slot) = slot
                && slot.is_none()
            {
                let behind = || count(value).or_else(|| number(next));
                let found = if name.len() < word.len() { behind() } else { number(prev).or_else(behind) };
                if found.is_some() {
                    *slot = found;
                }
            }
        }
        prev = Some(word);
    }
    out
}

#[inline]
fn apply_ran(plain_line: &str, raw_low: &str, passed: &mut Option<i64>, all: &mut Option<i64>, left_out: &mut i64) {
    let counts = scan_ran_line(plain_line);
    if counts.passed.is_none() && counts.all.is_none() && counts.skipped.is_none() && counts.failures.is_none() && counts.errors.is_none() {
        return;
    }
    // Files are no tests, and what is announced hasn't run yet.
    if raw_low.contains("files") || raw_low.contains("suites") || raw_low.contains("running") || raw_low.contains("collected") {
        return;
    }
    if let Some(n) = counts.passed {
        *passed = Some(passed.unwrap_or(0) + n);
    }
    if let Some(n) = counts.all {
        *all = Some(all.unwrap_or(0) + n);
    }
    *left_out += counts.skipped.unwrap_or(0) + counts.failures.unwrap_or(0) + counts.errors.unwrap_or(0);
}

/// How many tests a command says it has run, all its summaries together. Nearly every runner says
/// it, as "57 passed", "# pass 57" or "Tests run: 57, Skipped: 2". `None` if it says nothing. One that
/// failed counts as little as one that was left out: a runner can be told to go on all the same.
pub fn ran(output: &[u8]) -> Option<i64> {
    let (mut passed, mut all, mut left_out) = (None, None, 0);
    let mut low_buf = String::new();
    let mut plain_buf = String::new();
    let mut rest = output;
    while let Some((raw, has_digit, all_plain, maybe_u32)) = next_ran_line(&mut rest) {
        // Any valid UTF-8 char is at most 4 bytes and lowercases to >= 1 byte, so >= 1200 raw bytes
        // can never lowercase to < 300 bytes.
        if !has_digit || raw.len() >= 1200 {
            continue;
        }
        if all_plain && raw.len() < 300 {
            if !maybe_u32 {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(raw) {
                low_buf.clear();
                low_buf.push_str(s);
                low_buf.make_ascii_lowercase();
                let p = plain_into(&low_buf, &mut plain_buf);
                apply_ran(p, &low_buf, &mut passed, &mut all, &mut left_out);
            }
            continue;
        }
        if raw.is_ascii() {
            if raw.len() >= 300 {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(raw) {
                low_buf.clear();
                low_buf.push_str(s);
                low_buf.make_ascii_lowercase();
                let p = plain_into(&low_buf, &mut plain_buf);
                apply_ran(p, &low_buf, &mut passed, &mut all, &mut left_out);
            }
        } else {
            let text = match std::str::from_utf8(raw) {
                Ok(s) => Cow::Borrowed(s),
                Err(_) => String::from_utf8_lossy(raw),
            };
            let low = text.to_lowercase();
            if low.len() >= 300 {
                continue;
            }
            let p = plain_into(&low, &mut plain_buf);
            apply_ran(p, &low, &mut passed, &mut all, &mut left_out);
        }
    }
    passed.or(all.map(|n| (n - left_out).max(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_runner_says_how_many_tests_ran() {
        for (output, wanted) in [
            ("4294967295 tests, 4294967295 skipped\n9 tests, 9 skipped", Some(0)),
            ("running 7 tests\ntest a ... ok\ntest result: ok. 6 passed; 0 failed; 1 ignored\n\ntest result: ok. 4 passed; 0 failed", Some(10)),
            ("collected 60 items\n\x1b[32m===== 57 passed, 2 skipped, 1 xfailed in 1.20s =====\x1b[0m", Some(57)),
            ("Ran 12 tests in 0.001s\n\nOK (skipped=3)", Some(9)),
            (" Test Files  3 passed (3)\n      Tests  40 passed | 1 skipped (41)\n   Duration  1.20s", Some(40)),
            ("Test Suites: 3 passed, 3 total\nTests:       1 skipped, 40 passed, 41 total", Some(40)),
            ("  12 passing (30ms)\n  1 pending", Some(12)),
            ("# tests 12\n# suites 2\n# pass 11\n# skipped 1", Some(11)),
            ("ℹ tests 12\nℹ pass 12", Some(12)),
            ("12 examples, 0 failures, 1 pending", Some(11)),
            ("12 examples, 1 failure", Some(11)),
            ("Ran 12 tests in 0.001s\n\nFAILED (failures=2, errors=1)", Some(9)),
            ("Tests run: 12, Failures: 3, Errors: 1, Skipped: 1", Some(7)),
            ("12 runs, 30 assertions, 0 failures, 0 errors, 1 skips", Some(11)),
            ("OK (12 tests, 30 assertions)", Some(12)),
            ("Tests: 12, Assertions: 30, Skipped: 1.", Some(11)),
            ("[INFO] Tests run: 12, Failures: 0, Errors: 0, Skipped: 1", Some(11)),
            ("Passed!  - Failed:     0, Passed:    11, Skipped:     1, Total:    12", Some(11)),
            ("Executed 12 tests, with 0 failures (0 unexpected)", Some(12)),
            ("ok | 12 passed | 0 failed (30ms)", Some(12)),
            ("ok  \texample.com/a\t0.1s\nBUILD SUCCESSFUL in 3s", None),
            ("9223372036854775808 passed", None),
            ("-3 passed, 4 passing", Some(4)),
            ("", None),
        ] {
            assert_eq!(ran(output.as_bytes()), wanted, "{output}");
        }
        ran(&b"99999999999999999999999 passed = : ( 7 passed".repeat(10_000));
    }

    #[test]
    fn telling_drops_separator_bars_and_caps_lines() {
        let mut raw = String::new();
        for i in 0..8 {
            raw += &format!("{}\nFAIL: test_{i}\n{}\nTraceback:\n  File \"t.py\", line {i}\nAssertionError: bad {i}\n", "=".repeat(70), "-".repeat(70));
        }
        let out = telling(raw.as_bytes(), Path::new("/tmp/x"));
        assert!(!out.contains("======") && !out.contains("------"), "{out}");
        assert!(out.contains("FAIL: test_0") && out.contains("AssertionError: bad 0"), "{out}");
        assert!(out.lines().count() <= LINES + 4, "{out}");
    }

    // --- Verbatim reference implementations for differential equivalence testing ---

    fn ref_plain(line: &str) -> String {
        let line = line.trim_end();
        let line = line.rsplit('\r').next().unwrap_or(line);
        let mut out = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' if chars.next_if_eq(&'[').is_some() => _ = chars.find(|c| c.is_ascii_alphabetic()),
                '\x1b' if chars.next_if_eq(&']').is_some() => _ = chars.find(|c| *c == '\x07' || *c == '\\'),
                '\x1b' => _ = chars.next(),
                '\t' => out.push('\t'),
                c if c.is_control() => {}
                c => out.push(c),
            }
            if out.len() > 2000 {
                break;
            }
        }
        short(out.trim_end(), 220)
    }

    fn ref_telling(output: &[u8], dir: &Path) -> String {
        let dir = format!("{}/", dir.display());
        let text = String::from_utf8_lossy(output).replace(&format!("file://{dir}"), "").replace(&dir, "");
        let foreign = |line: &str| line.trim_start().starts_with("at ") && FOREIGN.iter().any(|place| line.contains(place));
        let is_rule = |line: &str| line.len() >= 8 && line.bytes().all(|b| matches!(b, b'=' | b'-' | b'_' | b'*'));
        let mut lines: Vec<String> = text.split('\n').filter(|line| !foreign(line)).map(ref_plain).map(|line| if is_rule(&line) { String::new() } else { line }).collect();
        lines.dedup_by(|a, b| a == b && a.is_empty());
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let weight = |line: &String| {
            let low = line.to_lowercase();
            let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
            if has(&FINE) { 0 } else if has(&STRONG) { 2 } else { has(&WEAK) as u8 }
        };
        let mut keep = vec![lines.len() <= LINES; lines.len()];
        let mut left = LINES;
        let mut add = |range: std::ops::Range<usize>| {
            let end = range.end.min(keep.len());
            for keep in keep[range.start..end].iter_mut().filter(|keep| !**keep).take(left) {
                *keep = true;
                left -= 1;
            }
        };
        if lines.len() > LINES {
            add(lines.len() - 6..lines.len());
            let weights: Vec<u8> = lines.iter().map(weight).collect();
            for wanted in [2, 1] {
                let mut room = 9;
                for i in (0..lines.len()).filter(|i| weights[*i] == wanted) {
                    add(i.saturating_sub(1)..i + room);
                    room = 4;
                }
            }
            (0..lines.len()).rev().for_each(|i| add(i..i + 1));
        }
        let mut out = String::new();
        let mut gap = 0;
        for (line, keep) in lines.iter().zip(keep) {
            if !keep {
                gap += 1;
                continue;
            }
            if gap > 0 {
                out += &format!("[{gap} lines]\n");
                gap = 0;
            }
            out += line;
            out.push('\n');
        }
        out.truncate(out.trim_end().len());
        out
    }

    fn ref_last_number(output: &[u8]) -> Option<f64> {
        let text = String::from_utf8_lossy(output);
        let lines = text.lines().rev().map(ref_plain);
        lines.into_iter().find_map(|line| {
            line.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).rev().find_map(|word| word.trim_end_matches('.').parse().ok().filter(|n: &f64| n.is_finite()))
        })
    }

    fn ref_beside(line: &str, names: &[&str]) -> Option<i64> {
        let words: Vec<&str> = line.split([' ', ',', ';', '(', ')', '|', '\t']).filter(|w| !w.is_empty()).collect();
        let count = |word: &str| word.parse::<u32>().ok().map(i64::from);
        let number = |at: usize| count(words.get(at)?.trim_end_matches('.'));
        words.iter().enumerate().find_map(|(i, word)| {
            let (name, value) = word.split_once(['=', ':']).unwrap_or((word, ""));
            if !names.contains(&name.trim_end_matches('.')) {
                return None;
            }
            let behind = || count(value).or_else(|| number(i + 1));
            if name.len() < word.len() { behind() } else { i.checked_sub(1).and_then(number).or_else(behind) }
        })
    }

    fn ref_ran(output: &[u8]) -> Option<i64> {
        let text = String::from_utf8_lossy(output).to_lowercase();
        let (mut passed, mut all, mut left_out) = (None, None, 0);
        let add = |sum: &mut Option<i64>, more: Option<i64>| *sum = more.map(|n| sum.unwrap_or(0) + n).or(*sum);
        for line in text.lines().filter(|l| l.len() < 300 && !["files", "suites", "running", "collected"].iter().any(|w| l.contains(w))) {
            let line = ref_plain(line);
            add(&mut passed, ref_beside(&line, &["passed", "passing", "pass"]));
            add(&mut all, ref_beside(&line, &["tests", "test", "examples", "runs", "run"]));
            left_out += ref_beside(&line, &["skipped", "pending", "ignored", "skips", "disabled", "incomplete"]).unwrap_or(0);
            if line.contains("fail") {
                left_out += ref_beside(&line, &["failures", "failure"]).unwrap_or(0) + ref_beside(&line, &["errors", "error"]).unwrap_or(0);
            }
        }
        passed.or(all.map(|n| (n - left_out).max(0)))
    }

    fn assert_same_f64(actual: Option<f64>, expected: Option<f64>, ctx: &str) {
        assert_eq!(actual.map(f64::to_bits), expected.map(f64::to_bits), "{ctx}: actual={actual:?} expected={expected:?}");
    }

    #[test]
    fn plain_matches_reference_on_escapes_controls_and_boundaries() {
        let cases: Vec<String> = vec![
            "".into(),
            "   \t\x0b\x0c\r\u{00a0}".into(),
            "plain ascii line".into(),
            "tab\tkept\there".into(),
            "progress 10%\rprogress 50%\rprogress 100%".into(),
            "trailing cr\r".into(),
            "trailing cr and spaces\r   \t\u{00a0}".into(),
            "before\r\x1b[32mafter\x1b[0m   ".into(),
            "\x1b[1;38;5;208mcolored\x1b[0m text".into(),
            "\x1b[12345unterminated".into(),
            "\x1b[12345".into(),
            "\x1b[é31mhi".into(),
            "\x1b]0;window title\x07visible".into(),
            "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\".into(),
            "\x1b]0;unterminated osc".into(),
            "\x1bMtwo-byte escape".into(),
            "\x1b\x1b[31mdouble esc".into(),
            "lone esc at end\x1b".into(),
            "\x1béafter multibyte esc".into(),
            "ctrl\x00\x01\x07\x08\x0b\x0c\x7f\u{0080}\u{0085}\u{009f}end".into(),
            "spaces before ctrl   \x00".into(),
            "spaces before ansi   \x1b[0m".into(),
            "a".repeat(219),
            "a".repeat(220),
            "a".repeat(221),
            "ä".repeat(219),
            "ä".repeat(220),
            "ä".repeat(221),
            "🦀".repeat(219),
            "🦀".repeat(220),
            "🦀".repeat(221),
            "a".repeat(1999),
            "a".repeat(2000),
            "a".repeat(2001),
            "a".repeat(2002),
            format!("{}{}tail", "hello", " ".repeat(2000)),
            format!("{}{}tail", "hello", " ".repeat(1995)),
            format!("{}{}\x1b[31mred", "a".repeat(2001), "b".repeat(50)),
            format!("{}\rshort", "a".repeat(2500)),
            format!("{}€€", "a".repeat(1999)),
            format!("{}   €", "a".repeat(1999)),
            format!("{}\x1b[32m{}", "a".repeat(150), "b".repeat(100)),
        ];
        for line in &cases {
            assert_eq!(plain(line), ref_plain(line), "line={line:?}");
        }
    }

    #[test]
    fn last_number_matches_reference_on_edge_cases() {
        let cases: Vec<&[u8]> = vec![
            b"",
            b"\n",
            b"\r\n",
            b"\n\n\r\n",
            b"no numbers here\nat all\n",
            b"123",
            b"123\n",
            b"123\r",
            b"123\r\n",
            b"123\r\r\n",
            b"123\n\n",
            b"p99: 4.25 ms\n",
            b"delta: -0.005s\n",
            b"trailing dots: 42...\n",
            b"leading dot: .5\n",
            b"neg leading dot: -.25\n",
            b"not numbers: ... --- -. 1.2.3\n",
            b"99\n1.2.3 --- ...\n",
            b"42\n\x1b[32mhello\x1b[0m\n",
            b"10\r20\rdone\n",
            b"42\r\xc2\xa0\n",
            b"1e400 1.2.3\n",
            b"999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999\n",
            b"7.5\n999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999999\n",
            b"-0.0\n",
            b"123\xff\n\x80\xfe\r\n",
            b"\xe2\x80\n45.6\xe2\x80\r\n\xff",
            b"100\xff\r\n\x1b[31mnope\x1b[0m\r\n",
        ];
        for raw in cases {
            assert_same_f64(last_number(raw), ref_last_number(raw), &format!("raw={raw:?}"));
        }
    }

    #[test]
    fn ran_matches_reference_on_edge_cases() {
        let kelvin_line = format!("{} 5 tests\n", "K".repeat(100)); // 300 raw bytes -> 100 lowercase bytes (< 300)
        let dotted_i_line = format!("{} 5 passed\n", "İ".repeat(145)); // 290 raw bytes -> 435 lowercase bytes (>= 300)
        let exact_299 = format!("{} 5 passed\n", "a".repeat(290));
        let exact_300 = format!("{} 5 passed\n", "a".repeat(291));
        let exact_301 = format!("{} 5 passed\n", "a".repeat(292));
        let cr_299 = format!("{} 5 passed\r", "a".repeat(290));
        let cases: Vec<&[u8]> = vec![
            b"",
            b"\n\r\n",
            b"4294967295 passed\n",
            b"4294967296 passed\n",
            b"+5 passed\n",
            b"-3 passed, 4 passing\n",
            b"10 tests, skipped=3.\n",
            b"10 tests, skipped: 3.\n",
            b"10 tests, 2 skipped:\n",
            b"10 tests, 2 skipped: 3\n",
            b"10 tests, skipped= 4\n",
            b"test foo test 5\n",
            b"5 tests, 2 errors\n",
            b"5 tests, failed, 2 errors, 1 failure\n",
            b"5 tests, fail, errors=2, failures=1\n",
            b"5 tests, 10 skipped\n",
            b"57 pa\x1b[0mssed\n",
            b"5\x1b[32m7\x1b[0m passed\n",
            b"files\r57 passed\n",
            b"57 passed\rfiles\n",
            b"RUNNING 7 tests\n",
            b"Test Suites: 3 passed\n",
            b"collected 12 items\n",
            b"12 tests, 2 s\xe2\x84\xaaipped\n", // Kelvin U+212A -> 'k'
            b"\xff\xfe 12 passed \x80\n",
            b"12\r\n5 passed\r",
            kelvin_line.as_bytes(),
            dotted_i_line.as_bytes(),
            exact_299.as_bytes(),
            exact_300.as_bytes(),
            exact_301.as_bytes(),
            cr_299.as_bytes(),
        ];
        for raw in cases {
            assert_eq!(ran(raw), ref_ran(raw), "raw={raw:?}");
        }
    }

    #[test]
    fn telling_matches_reference_on_edge_cases() {
        let mut many_clean = String::new();
        for i in 0..80 {
            many_clean += &format!("line {i} normal output\n");
        }
        let mut many_with_weights = String::new();
        for i in 0..100 {
            match i {
                10 => many_with_weights += "warning: error: 0 failures\n",
                20 => many_with_weights += "something expected here\n",
                35 => many_with_weights += "error[E0308]: mismatched types\n",
                50 => many_with_weights += "✗ test_unicode_cross\n",
                55 => many_with_weights += "0 failed ✕ should be fine\n",
                60 => many_with_weights += "not oK kelvin strong\n",
                70 => many_with_weights += "... oK kelvin fine error:\n",
                _ => many_with_weights += &format!("step {i} ok\n"),
            }
        }
        let mut foreign_and_rules = String::new();
        for i in 0..40 {
            foreign_and_rules += &format!(
                "========\n-------\n________\n********\n=-_*=-_*\n\x1b[33m========\x1b[0m\n  at foo (node:internal/a.js:{i})\n\tat bar (/tmp/work/node_modules/x.js:{i})\n/tmp/work/at baz (/rustc/abc/lib.rs:{i})\n\x1b[31m  at ansi (/rustc/abc/lib.rs:{i})\x1b[0m\n  at cr (/rustc/abc/lib.rs:{i})\rimportant {i}\nfile:///tmp/work/src/a.rs:{i}: error: boom\n/tmp/work/src/b.rs:{i}\n\n\n"
            );
        }
        let overlap_dir = b"afile://ab/b/\nfile://ab/x\nab/y\nerror: file://ab/z\n";
        let newline_dir_log = b"line1 /tmp/a\nb/foo.rs\nfile:///tmp/a\nb/bar.rs\nerror: bad\n";
        let invalid_utf8: &[u8] = b"\xff\xfe\nerror: bad \x80\xe2\x80\n\x1b[31mfail:\x1b[0m \xf0\x9f\n\n\n";
        let only_blanks = b"\n\n   \n\t\n========\n\n";
        let trailing_empty_after_many = format!("{}error: first\n{}{}", "ok\n".repeat(30), "tail\n".repeat(10), "\n\n========\n");
        let many_strongs = (0..120).map(|i| format!("error: fail {i}\n")).collect::<String>();
        let many_weaks = (0..120).map(|i| format!("cannot open {i}\n")).collect::<String>();
        let strong_at_very_end = format!("{}error: last\n", "ok\n".repeat(40));
        let all_keywords = format!(
            "{}{}\n{}\n{}\n{}",
            "ok\n".repeat(30),
            STRONG.join("\n"),
            WEAK.join("\n"),
            FINE.join("\n"),
            "tail\n".repeat(10),
        );

        let ansi_dir_edge = format!(
            "{}\x1b[32mhello /tmp/work/error: tail\x1b[123\n\x1b[32/tmp/work/merror: split\n\x1b[31m  /tmp/work/er/tmp/work/ror: glued\n{}",
            "ok\n".repeat(35),
            "end\n".repeat(10),
        );
        let hostile_repeat_dir = format!("{}/", "a".repeat(200));
        let hostile_repeat_log = format!("{}\nerror: {}\n", "a".repeat(50_000), "a".repeat(500));
        let esc_boundary_dir_log = format!("{}\x1b[32m/tmp/work/error: inside esc end\n{}", "ok\n".repeat(35), "end\n".repeat(10));
        let hostile_csi_dir = "1".repeat(500);
        let hostile_csi_log = format!("\x1b[{}\nerror: after csi\n", "1".repeat(50_000));

        let dir_cases: Vec<(&[u8], &Path)> = vec![
            (b"", Path::new("/tmp/work")),
            (only_blanks, Path::new("/tmp/work")),
            (many_clean.as_bytes(), Path::new("/tmp/work")),
            (many_with_weights.as_bytes(), Path::new("/tmp/work")),
            (foreign_and_rules.as_bytes(), Path::new("/tmp/work")),
            (overlap_dir, Path::new("ab")),
            (newline_dir_log, Path::new("/tmp/a\nb")),
            (b"a/b/c\nerror: /x/y\n", Path::new("")),
            (invalid_utf8, Path::new("/tmp/work")),
            (trailing_empty_after_many.as_bytes(), Path::new("/tmp/work")),
            (many_strongs.as_bytes(), Path::new("/tmp/work")),
            (many_weaks.as_bytes(), Path::new("/tmp/work")),
            (strong_at_very_end.as_bytes(), Path::new("/tmp/work")),
            (all_keywords.as_bytes(), Path::new("/tmp/work")),
            (ansi_dir_edge.as_bytes(), Path::new("/tmp/work")),
            (hostile_repeat_log.as_bytes(), Path::new(&hostile_repeat_dir)),
            (esc_boundary_dir_log.as_bytes(), Path::new("m/tmp/work")),
            (hostile_csi_log.as_bytes(), Path::new(&hostile_csi_dir)),
        ];
        for (raw, dir) in dir_cases {
            assert_eq!(telling(raw, dir), ref_telling(raw, dir), "dir={dir:?} len={}", raw.len());
        }
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn usize(&mut self, max: usize) -> usize {
            (self.next() as usize) % max
        }
    }

    #[test]
    fn random_and_hostile_logs_match_reference_byte_for_byte() {
        const SEED: u64 = 0x5EED_C4EC_4500_2027;
        let mut rng = Rng(SEED);
        let fragments: &[&[u8]] = &[
            b"normal log line ",
            b"ERROR: ",
            b"error[E0001] ",
            b"Error TS2304 ",
            b"panicked at ",
            b"Assertion ",
            b"assert ",
            b"FAILED: ",
            b"fail ",
            b"fail:",
            b"FATAL ",
            b"Exception ",
            b"Traceback ",
            b"not ok ",
            b"undefined reference ",
            b"segmentation ",
            "✗ ".as_bytes(),
            "✕ ".as_bytes(),
            b"error ",
            b"fail",
            b"expected ",
            b"actual ",
            b"cannot ",
            b"can't ",
            b"not found ",
            b"denied ",
            b"not permitted ",
            b"no such ",
            b"0 failed ",
            b"0 failures ",
            b"0 errors ",
            b"no errors ",
            b"... ok ",
            b"Warning ",
            b"  at fn (node:internal/a.js:1) ",
            b"\tat fn (/rustc/abc/a.rs:1) ",
            b"  at fn (/tmp/work/node_modules/a.js:1) ",
            b"==========",
            b"----------",
            b"________",
            b"********",
            b"file:///tmp/work/src/a.rs ",
            b"/tmp/work/src/b.rs ",
            b"afile://ab/b/ ",
            b"\x1b[31m",
            b"\x1b[0m",
            b"\x1b[1;32m",
            b"\x1b]0;title\x07",
            b"\x1b]8;;url\x1b\\",
            b"\x1bM",
            b"\x1b",
            b"\r",
            b"\r\n",
            b"\n",
            b"\t",
            b"\x00\x08\x0b\x0c\x7f",
            "\u{0085}\u{009f}\u{00a0}".as_bytes(),
            "İKẞΣΑΣäöü🦀".as_bytes(),
            b"\xff\xfe\x80\xc2\xe2\x80\xf0\x9f",
            b"57 passed, ",
            b"12 tests ",
            b"skipped=3 ",
            b"Skipped: 2. ",
            b"failures=1, errors=2 ",
            b"4294967295 passing ",
            b"4294967296 passed ",
            b"+7 pass ",
            b"-4.25 ms ",
            b"0.001s ",
            b"1.2.3 ",
            b"files ",
            b"suites ",
            b"running ",
            b"collected ",
        ];
        let dirs = [Path::new("/tmp/work"), Path::new("ab"), Path::new("/tmp/a\nb"), Path::new("")];

        for case in 0..500 {
            let lines = rng.usize(45);
            let mut raw = Vec::with_capacity(lines * 40);
            for _ in 0..lines {
                let parts = rng.usize(6);
                for _ in 0..parts {
                    raw.extend_from_slice(fragments[rng.usize(fragments.len())]);
                }
                match rng.usize(5) {
                    0 => raw.push(b'\n'),
                    1 => raw.extend_from_slice(b"\r\n"),
                    2 => raw.push(b'\r'),
                    3 => raw.extend_from_slice(b"\n\n"),
                    _ => {}
                }
            }
            let dir = dirs[case % dirs.len()];
            assert_eq!(telling(&raw, dir), ref_telling(&raw, dir), "seed={SEED:#x} case={case} telling");
            assert_same_f64(last_number(&raw), ref_last_number(&raw), &format!("seed={SEED:#x} case={case} last_number"));
            assert_eq!(ran(&raw), ref_ran(&raw), "seed={SEED:#x} case={case} ran");
            let lossy = String::from_utf8_lossy(&raw);
            if let Some(first_line) = lossy.split('\n').next() {
                assert_eq!(plain(first_line), ref_plain(first_line), "seed={SEED:#x} case={case} plain");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_output_hot_paths() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let dir = Path::new("/Users/dev/workspace/knujia");

        // 1. ~2 MiB cargo/test log with compiler output, ANSI colors, paths in `dir`, stack traces, failure in middle
        let mut cargo_log = Vec::with_capacity(2_200_000);
        for i in 0..30_000usize {
            if i == 15_000 {
                cargo_log.extend_from_slice(b"\x1b[1;31merror[E0308]\x1b[0m: mismatched types at /Users/dev/workspace/knujia/crates/checks/src/output.rs:42:9\n");
                cargo_log.extend_from_slice(b"  at check (file:///Users/dev/workspace/knujia/crates/checks/src/output.rs:42)\n");
                cargo_log.extend_from_slice(b"  at core::ops::function::FnOnce::call_once (/rustc/abcdef123/library/core/src/ops/function.rs:250)\n");
            } else if i % 6 == 0 {
                cargo_log.extend_from_slice(format!("\x1b[1;32m   Compiling\x1b[0m crate_{i:05} v0.1.0 (/Users/dev/workspace/knujia/crates/c_{i:05})\n").as_bytes());
            } else if i % 6 == 1 {
                cargo_log.extend_from_slice(format!("  at helper (/rustc/abcdef123/library/std/src/panicking.rs:{})\n", i % 500).as_bytes());
            } else if i % 6 == 2 {
                cargo_log.extend_from_slice(format!("\x1b[36m    Checking\x1b[0m module_{:03}::unit_{:05} in /Users/dev/workspace/knujia/crates/checks\n", i % 100, i).as_bytes());
            } else {
                cargo_log.extend_from_slice(format!("   --> src/module_{:03}/case_{:05}.rs:{}:12: compiling target artifact cleanly\n", i % 100, i, i % 997).as_bytes());
            }
        }

        // 2. ~2 MiB clean ASCII log with 1 error line in the middle
        let mut plain_log = Vec::with_capacity(2_200_000);
        for i in 0..30_000usize {
            if i == 15_000 {
                plain_log.extend_from_slice(b"error: assertion failed in worker step 15000: expected 42, got 0\n");
            } else {
                plain_log.extend_from_slice(format!("info worker step {i:05} completed processing batch item alpha beta gamma\n").as_bytes());
            }
        }

        // 3. ~2 MiB mixed pytest/cargo test log with summary lines
        let mut test_log = Vec::with_capacity(2_200_000);
        for i in 0..32_000usize {
            if i == 0 {
                test_log.extend_from_slice(b"running 15000 tests\ncollected 15000 items\n");
            } else if i == 15_999 {
                test_log.extend_from_slice(b"test result: ok. 14990 passed; 0 failed; 10 ignored; 0 measured; 0 filtered out\n");
            } else if i == 31_999 {
                test_log.extend_from_slice(b"\x1b[32m===== 14995 passed, 5 skipped in 12.34s =====\x1b[0m\n");
            } else if i % 3 == 0 {
                test_log.extend_from_slice(b"   Compiling workspace check target helper module without warnings or notes\n");
            } else if i % 3 == 1 {
                test_log.extend_from_slice(format!("test suite_{:03}::module_{:02}::case_{:05} ... ok\n", i % 200, i % 50, i).as_bytes());
            } else {
                test_log.extend_from_slice(format!("tests/test_mod_{:03}.py::test_case_{:05} PASSED [ {:02}%] (0.001s) duration ok\n", i % 200, i, i % 100).as_bytes());
            }
        }

        // 4. ~2 MiB bench log ending with "p99: 4.25 ms\n"
        let mut bench_log = Vec::with_capacity(2_200_000);
        for i in 0..31_000usize {
            bench_log.extend_from_slice(format!("warmup sample iteration {i:05} throughput nominal latency stable ok\n").as_bytes());
        }
        bench_log.extend_from_slice(b"p99: 4.25 ms\n");

        assert_eq!(telling(&cargo_log, dir), ref_telling(&cargo_log, dir));
        assert_eq!(telling(&plain_log, dir), ref_telling(&plain_log, dir));
        assert_eq!(ran(&test_log), ref_ran(&test_log));
        assert_same_f64(last_number(&bench_log), ref_last_number(&bench_log), "bench_log");

        fn measure<R>(name: &str, bytes: usize, mut before: impl FnMut() -> R, mut after: impl FnMut() -> R) {
            black_box(before());
            black_box(after());
            let mut ref_times: Vec<Duration> = (0..5)
                .map(|_| {
                    let t0 = Instant::now();
                    black_box(before());
                    t0.elapsed()
                })
                .collect();
            ref_times.sort();
            let mut opt_times: Vec<Duration> = (0..5)
                .map(|_| {
                    let t0 = Instant::now();
                    black_box(after());
                    t0.elapsed()
                })
                .collect();
            opt_times.sort();
            let b = ref_times[2].as_secs_f64() * 1e6;
            let a = opt_times[2].as_secs_f64() * 1e6;
            eprintln!("BENCH {name:<28} size={bytes:>7} B  before={b:>10.3} us  after={a:>10.3} us  speedup={:>7.1}x", b / a);
        }

        measure("telling_2mb_cargo_log", cargo_log.len(), || ref_telling(&cargo_log, dir), || telling(&cargo_log, dir));
        measure("telling_2mb_plain_ascii", plain_log.len(), || ref_telling(&plain_log, dir), || telling(&plain_log, dir));
        measure("ran_2mb_pytest_cargo_log", test_log.len(), || ref_ran(&test_log), || ran(&test_log));
        measure("last_number_2mb_bench_log", bench_log.len(), || ref_last_number(&bench_log), || last_number(&bench_log));
    }
}
