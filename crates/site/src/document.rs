//! A project's own words: Markdown becomes a page.
//!
//! Strangers write it. So nothing of theirs is ever HTML here: every tag and every address is made in this
//! file, and it takes as long as the text is.

use knujia_hub::view::about::{Document, is_document, picture};
use maud::{Html, ToHtml};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write;

/// Nobody writes deeper lists, and a browser gives up at some depth.
const DEEP: usize = 24;
/// A few lines can make a table without an end. No page is that long.
const LONG: usize = 4 << 20;

/// Draws a document of the project whose pages are below `base`. If it has no headline, `title` is it, unless
/// that is empty.
pub fn draw(base: &str, title: &str, Document { path, text }: &Document) -> Html {
    let cap = (text.len() + text.len() / 2).min(LONG);
    let mut page = Drawing {
        base,
        path,
        out: String::with_capacity(cap),
        open: Vec::with_capacity(8),
        ..Drawing::default()
    };
    page.read(text);
    if page.title || title.is_empty() {
        return Html::from_already_escaped(page.out);
    }
    let mut out = String::with_capacity(page.out.len() + title.len() + 9);
    out.push_str("<h1>");
    push_escaped(&mut out, title);
    out.push_str("</h1>");
    out.push_str(&page.out);
    Html::from_already_escaped(out)
}

/// A message, where a line is a line, and nothing is a headline. Whatever stands in `said`, such as
/// "@ben" or "land.rs:12", is shown as what stands beside it, but only one of the same words: the number says which, from
/// 0 on. In code nobody is addressed.
///
/// Agents read the text itself, so it must not tell them anything that no person sees. Markdown has many
/// ways to leave something out. If one letter or digit isn't drawn, or in another order, the whole message
/// stands there as it was written.
pub fn words(base: &str, text: &str, said: &[(String, usize, Html)]) -> Html {
    let mut index = SaidIndex::new(said);
    let out_cap = (text.len() + text.len() / 4 + 32).min(LONG);
    // Single-line messages with no Markdown syntax always render as a single `<p>` whose visible
    // characters equal `text`, so skip `pulldown-cmark`, `seen`, and `letters_eq` completely.
    if let Some(trimmed) = plain_paragraph(text) {
        let mut page = Drawing {
            base,
            is_words: true,
            track_seen: false,
            said: index.as_mut(),
            out: String::with_capacity(out_cap),
            open: Vec::with_capacity(4),
            ..Drawing::default()
        };
        page.begin("<p>", "</p>");
        page.words(trimmed, false);
        page.end();
        return Html::from_already_escaped(page.out);
    }
    let seen_cap = text.len().min(LONG);
    let mut page = Drawing {
        base,
        is_words: true,
        track_seen: true,
        said: index.as_mut(),
        out: String::with_capacity(out_cap),
        seen: String::with_capacity(seen_cap),
        open: Vec::with_capacity(8),
        ..Drawing::default()
    };
    page.read(text);
    if !letters_eq(&page.seen, text) {
        page.reset_for_fallback();
        page.begin("<p class=\"written\">", "</p>");
        page.words(text, false);
        page.end();
    }
    Html::from_already_escaped(page.out)
}

/// ASCII bytes that may trigger Markdown syntax inside a single line under `OPTIONS`.
const PLAIN_FORBIDDEN: [bool; 128] = {
    let mut table = [false; 128];
    let mut b = 0usize;
    while b < 0x20 {
        table[b] = true;
        b += 1;
    }
    table[0x7F] = true;
    table[b'*' as usize] = true;
    table[b'_' as usize] = true;
    table[b'`' as usize] = true;
    table[b'~' as usize] = true;
    table[b'[' as usize] = true;
    table[b']' as usize] = true;
    table[b'!' as usize] = true;
    table[b'<' as usize] = true;
    table[b'>' as usize] = true;
    table[b'&' as usize] = true;
    table[b'\\' as usize] = true;
    table[b'|' as usize] = true;
    table
};

/// Returns `Some(trimmed)` if `text` is guaranteed to parse under `OPTIONS` as a single plain
/// paragraph with no Markdown constructs.
fn plain_paragraph(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && bytes[start] == b' ' {
        start += 1;
        if start > 3 {
            return None;
        }
    }
    let mut end = bytes.len();
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    if start == end {
        return None;
    }
    let first = bytes[start];
    if first.is_ascii_digit() || matches!(first, b'#' | b'-' | b'+') {
        return None;
    }
    for &b in &bytes[start..end] {
        if b < 0x80 && PLAIN_FORBIDDEN[b as usize] {
            return None;
        }
    }
    Some(&text[start..end])
}

fn next_letter(s: &str, i: &mut usize) -> Option<char> {
    let bytes = s.as_bytes();
    while *i < bytes.len() {
        let b = bytes[*i];
        if b < 0x80 {
            *i += 1;
            if b.is_ascii_alphanumeric() {
                return Some(b as char);
            }
        } else {
            let c = s[*i..].chars().next()?;
            *i += c.len_utf8();
            if c.is_alphanumeric() {
                return Some(c);
            }
        }
    }
    None
}

/// Checks whether `a` and `b` contain the exact same sequence of alphanumeric characters.
fn letters_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut ia, mut ib) = (0usize, 0usize);
    loop {
        // Identical ASCII bytes contribute identical alphanumeric (or non-alphanumeric) characters.
        while ia < ab.len() && ib < bb.len() && ab[ia] == bb[ib] && ab[ia] < 0x80 {
            ia += 1;
            ib += 1;
        }
        match (next_letter(a, &mut ia), next_letter(b, &mut ib)) {
            (Some(ca), Some(cb)) if ca == cb => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

const OPTIONS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Other,
    Paragraph,
    Link,
    CodeBlock,
    Heading,
}

/// What was begun and has to be closed.
struct Open {
    /// Where it begins, and what is in it.
    at: usize,
    inside: usize,
    close: &'static str,
    kind: OpenKind,
}

/// A picture that is being described, and how much is inside of it.
#[derive(Default)]
struct Alt {
    address: String,
    title: String,
    words: String,
    inside: usize,
}

const ASCII_WORD: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0usize;
    while b < 128 {
        let c = b as u8;
        table[b] = c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
        b += 1;
    }
    table
};

const ASCII_BLOCKING: [bool; 256] = {
    let mut table = ASCII_WORD;
    table[b'@' as usize] = true;
    table[b'/' as usize] = true;
    table[b'.' as usize] = true;
    table
};

fn is_blocking(c: char) -> bool {
    if c.is_ascii() { ASCII_BLOCKING[c as usize] } else { c.is_alphanumeric() }
}

fn starts_with_word(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    if at >= bytes.len() {
        return false;
    }
    let b = bytes[at];
    if b < 0x80 { ASCII_WORD[b as usize] } else { text[at..].chars().next().is_some_and(char::is_alphanumeric) }
}

const fn splat(b: u8) -> u64 {
    u64::from_ne_bytes([b; 8])
}

#[inline(always)]
fn byte_mask(word: u64, mask: u64) -> u64 {
    let x = word ^ mask;
    x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080
}

const SPLAT_AMP: u64 = splat(b'&');
const SPLAT_LT: u64 = splat(b'<');
const SPLAT_GT: u64 = splat(b'>');
const SPLAT_QUOT: u64 = splat(b'"');
const SPLAT_F3: u64 = splat(0xF3);

#[inline]
fn is_blank(text: &str) -> bool {
    if text.as_bytes().first().is_some_and(|&b| b > 0x20 && b < 0x80) {
        return false;
    }
    text.trim().is_empty()
}

/// Appends `text` to `out` with Maud's exact HTML escaping (`&`, `<`, `>`, `"`).
fn push_escaped(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < len {
        let (chunks, _) = bytes[i..].as_chunks::<8>();
        for &chunk in chunks {
            let word = u64::from_le_bytes(chunk);
            let hit = byte_mask(word, SPLAT_AMP) | byte_mask(word, SPLAT_LT) | byte_mask(word, SPLAT_GT) | byte_mask(word, SPLAT_QUOT);
            if hit != 0 {
                i += (hit.trailing_zeros() >> 3) as usize;
                break;
            }
            i += 8;
        }
        if i >= len {
            break;
        }
        let esc = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => {
                i += 1;
                continue;
            }
        };
        if start < i {
            out.push_str(&text[start..i]);
        }
        out.push_str(esc);
        i += 1;
        start = i;
    }
    if start < len {
        out.push_str(&text[start..]);
    }
}

/// Appends `text` to `out` with HTML escaping, converting invisible Unicode Tag characters
/// (`U+E0020..=U+E007E`) to their visible ASCII counterparts before escaping.
fn push_escaped_tags(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < len {
        let (chunks, _) = bytes[i..].as_chunks::<8>();
        for &chunk in chunks {
            let word = u64::from_le_bytes(chunk);
            let hit = byte_mask(word, SPLAT_AMP)
                | byte_mask(word, SPLAT_LT)
                | byte_mask(word, SPLAT_GT)
                | byte_mask(word, SPLAT_QUOT)
                | byte_mask(word, SPLAT_F3);
            if hit != 0 {
                i += (hit.trailing_zeros() >> 3) as usize;
                break;
            }
            i += 8;
        }
        if i >= len {
            break;
        }
        match bytes[i] {
            b'&' => {
                if start < i {
                    out.push_str(&text[start..i]);
                }
                out.push_str("&amp;");
                i += 1;
                start = i;
            }
            b'<' => {
                if start < i {
                    out.push_str(&text[start..i]);
                }
                out.push_str("&lt;");
                i += 1;
                start = i;
            }
            b'>' => {
                if start < i {
                    out.push_str(&text[start..i]);
                }
                out.push_str("&gt;");
                i += 1;
                start = i;
            }
            b'"' => {
                if start < i {
                    out.push_str(&text[start..i]);
                }
                out.push_str("&quot;");
                i += 1;
                start = i;
            }
            // UTF-8 of U+E0020..=U+E007E:
            //   0xF3 0xA0 0x80 0xA0..=0xBF -> ASCII 0x20..=0x3F
            //   0xF3 0xA0 0x81 0x80..=0xBE -> ASCII 0x40..=0x7E
            0xF3 => {
                let mut matched_tag = false;
                while i + 3 < len
                    && bytes[i] == 0xF3
                    && bytes[i + 1] == 0xA0
                    && ((bytes[i + 2] == 0x80 && bytes[i + 3] >= 0xA0)
                        || (bytes[i + 2] == 0x81 && bytes[i + 3] <= 0xBE))
                {
                    if start < i {
                        out.push_str(&text[start..i]);
                    }
                    let mapped = ((bytes[i + 2] & 1) << 6) | (bytes[i + 3] & 0x3F);
                    match mapped {
                        b'&' => out.push_str("&amp;"),
                        b'<' => out.push_str("&lt;"),
                        b'>' => out.push_str("&gt;"),
                        b'"' => out.push_str("&quot;"),
                        b => out.push(b as char),
                    }
                    i += 4;
                    start = i;
                    matched_tag = true;
                }
                if !matched_tag {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    if start < len {
        out.push_str(&text[start..]);
    }
}

const NO_SHOWN: u32 = u32::MAX;

/// A deduplicated `written` key in `said`, with its `which == 0` hit inline and any higher `which`
/// entries stored contiguously in `SaidIndex::extras`.
struct SaidKey<'a> {
    written: &'a str,
    times: usize,
    first_shown: u32,
    extra_start: u32,
    extra_len: u32,
    second: u8,
    ends_ok: bool,
}

/// First-byte bucketed index over `said`, sorted longest-first per bucket so the first match wins.
struct SaidIndex<'a> {
    said: &'a [(String, usize, Html)],
    keys: Vec<SaidKey<'a>>,
    extras: Vec<(usize, usize)>,
    /// Separate compact second-byte bloom table (1 KB total, 384 B for printable ASCII) so misses
    /// never touch `ranges`. `0` = empty bucket, `u32::MAX` = bucket contains a 1-byte key.
    bloom: [u32; 256],
    ranges: [(u32, u32); 256],
    empty: Option<SaidKey<'a>>,
}

impl<'a> SaidIndex<'a> {
    fn new(said: &'a [(String, usize, Html)]) -> Option<Self> {
        if said.is_empty() {
            return None;
        }
        // Build `keys` in a single allocation: temporarily store `which` in `times` and `orig_idx`
        // in `extra_start`, sort, then compact duplicate `written` keys in place.
        let mut keys: Vec<SaidKey<'a>> = Vec::with_capacity(said.len());
        let mut empty_entries: Vec<(usize, usize)> = Vec::new();
        for (idx, (written, which, _)) in said.iter().enumerate() {
            if written.is_empty() {
                empty_entries.push((*which, idx));
            } else {
                keys.push(SaidKey {
                    written: written.as_str(),
                    times: *which,
                    first_shown: NO_SHOWN,
                    extra_start: idx as u32,
                    extra_len: 0,
                    second: 0,
                    ends_ok: false,
                });
            }
        }
        // Group by first byte, longest first so the first prefix match is guaranteed longest, then
        // group identical `written` strings together with `(which, orig_idx)` ascending so the
        // first entry in `said` wins for duplicate `(written, which)`.
        if keys.len() > 1 {
            keys.sort_unstable_by(|a, b| {
                a.written.as_bytes()[0]
                    .cmp(&b.written.as_bytes()[0])
                    .then_with(|| b.written.len().cmp(&a.written.len()))
                    .then_with(|| a.written.cmp(b.written))
                    .then_with(|| a.times.cmp(&b.times))
                    .then_with(|| a.extra_start.cmp(&b.extra_start))
            });
        }

        let mut extras = Vec::new();
        let mut bloom = [0u32; 256];
        let mut ranges = [(0u32, 0u32); 256];
        let mut write = 0usize;
        let mut read = 0usize;
        let total = keys.len();
        while read < total {
            let written = keys[read].written;
            let wb = written.as_bytes();
            let b0 = wb[0] as usize;
            if ranges[b0].1 == 0 {
                ranges[b0].0 = write as u32;
            }
            ranges[b0].1 += 1;
            let second = if wb.len() == 1 {
                bloom[b0] = u32::MAX;
                0
            } else {
                bloom[b0] |= 1u32 << (wb[1] & 31);
                wb[1]
            };

            let mut first_shown = NO_SHOWN;
            let extra_start = extras.len() as u32;
            let mut last_which: Option<usize> = None;
            while read < total && keys[read].written == written {
                let which = keys[read].times;
                let orig_idx = keys[read].extra_start as usize;
                if last_which != Some(which) {
                    last_which = Some(which);
                    if which == 0 {
                        first_shown = orig_idx as u32;
                    } else {
                        extras.push((which, orig_idx));
                    }
                }
                read += 1;
            }
            let extra_len = (extras.len() as u32) - extra_start;
            let ends_ok = written.chars().next_back().is_none_or(|c| !is_blocking(c));
            keys[write] = SaidKey { written, times: 0, first_shown, extra_start, extra_len, second, ends_ok };
            write += 1;
        }
        keys.truncate(write);

        let empty = if empty_entries.is_empty() {
            None
        } else {
            empty_entries.sort_unstable();
            let mut first_shown = NO_SHOWN;
            let extra_start = extras.len() as u32;
            let mut last_which: Option<usize> = None;
            for (which, orig_idx) in empty_entries {
                if last_which != Some(which) {
                    last_which = Some(which);
                    if which == 0 {
                        first_shown = orig_idx as u32;
                    } else {
                        extras.push((which, orig_idx));
                    }
                }
            }
            let extra_len = (extras.len() as u32) - extra_start;
            Some(SaidKey { written: "", times: 0, first_shown, extra_start, extra_len, second: 0, ends_ok: true })
        };

        Some(Self { said, keys, extras, bloom, ranges, empty })
    }

    fn reset_counts(&mut self) {
        for key in &mut self.keys {
            key.times = 0;
        }
        if let Some(empty) = &mut self.empty {
            empty.times = 0;
        }
    }

    fn take_shown(&mut self, key_idx: Option<usize>) -> Option<&'a Html> {
        let key = match key_idx {
            Some(idx) => &mut self.keys[idx],
            None => self.empty.as_mut()?,
        };
        let t = key.times;
        key.times += 1;
        let orig_idx = if t == 0 {
            (key.first_shown != NO_SHOWN).then_some(key.first_shown as usize)
        } else if key.extra_len == 0 {
            None
        } else {
            let start = key.extra_start as usize;
            let slice = &self.extras[start..start + key.extra_len as usize];
            slice.binary_search_by_key(&t, |&(which, _)| which).ok().map(|pos| slice[pos].1)
        };
        orig_idx.map(|idx| &self.said[idx].2)
    }
}

#[derive(Default)]
struct Drawing<'a, 's> {
    base: &'a str,
    path: &'a str,
    out: String,
    open: Vec<Open>,
    /// Number of open `</a>` tags currently on `open`.
    in_link: usize,
    /// True while collecting alt text for an open image tag.
    in_alt: bool,
    /// Reused storage for image alt attributes and text.
    alt: Alt,
    /// True while collecting an HTML block in document mode.
    in_raw: bool,
    /// True while skipping a YAML metadata block in document mode.
    in_metadata: bool,
    /// Reused buffer for HTML block content.
    raw_buf: String,
    /// True when drawing a chat message (`words()`), false when drawing a document (`draw()`).
    is_words: bool,
    /// True while collecting visible text in `seen` for the `letters_eq` check (disabled on
    /// fallback and on the plain-paragraph fast path).
    track_seen: bool,
    /// Pre-indexed references for a chat message.
    said: Option<&'s mut SaidIndex<'a>>,
    /// Scratch buffer reused for `Html` extraction, heading `id` assembly, and dark image paths.
    scratch: String,
    /// Scratch buffer reused when resolving relative project paths in `own_into`.
    path_buf: String,
    /// All the words of a message that a person sees.
    seen: String,
    /// Where a link in a message leads. One wouldn't see it.
    leads: Option<String>,
    /// The next picture when it is dark.
    dark: Option<String>,
    /// There is a headline already. A page has one.
    title: bool,
    /// How often a heading was there.
    names: HashMap<String, usize>,
    /// The words of the heading that is being written.
    heading: String,
    /// True while inside a non-deep document heading so `plain` only collects heading text then.
    in_heading: bool,
    /// Up to where there are words, and not only pictures.
    wrote: usize,
}

impl<'a> Drawing<'a, '_> {
    fn reset_for_fallback(&mut self) {
        self.out.clear();
        self.open.clear();
        self.in_link = 0;
        self.in_alt = false;
        self.alt.address.clear();
        self.alt.title.clear();
        self.alt.words.clear();
        self.alt.inside = 0;
        self.in_raw = false;
        self.in_metadata = false;
        self.raw_buf.clear();
        self.seen.clear();
        self.track_seen = false;
        self.leads = None;
        self.dark = None;
        self.title = false;
        self.names.clear();
        self.heading.clear();
        self.in_heading = false;
        self.wrote = 0;
        if let Some(said) = &mut self.said {
            said.reset_counts();
        }
    }

    fn push_html(&mut self, html: &Html) {
        let buf = html.to_html_with_buffer(std::mem::take(&mut self.scratch)).into_string();
        self.out.push_str(&buf);
        self.scratch = buf;
    }

    fn read(&mut self, text: &str) {
        if !self.is_words {
            // Document mode needs neither source offsets nor merged `Event::Text` buffers; keep
            // the `LONG` cutoff identical to `TextMergeWithOffset` by checking once per text run.
            let parser = Parser::new_ext(text, OPTIONS | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
            let mut in_text_run = false;
            for event in parser {
                if let Event::Text(piece) = event {
                    if !in_text_run && self.out.len() > LONG {
                        break;
                    }
                    in_text_run = true;
                    self.text_event(&piece);
                } else {
                    in_text_run = false;
                    if self.out.len() > LONG {
                        break;
                    }
                    self.event(event, "");
                }
            }
        } else if self.said.is_none() {
            let mut in_text_run = false;
            for (event, span) in Parser::new_ext(text, OPTIONS).into_offset_iter() {
                if let Event::Text(piece) = event {
                    if !in_text_run && self.out.len() > LONG {
                        break;
                    }
                    in_text_run = true;
                    self.text_event(&piece);
                } else {
                    in_text_run = false;
                    if self.out.len() > LONG {
                        break;
                    }
                    self.event(event, &text[span]);
                }
            }
        } else {
            // Otherwise `wait_s` comes in pieces. Contiguous borrowed slices from `text` are
            // coalesced by range with zero copies; only non-contiguous runs spill into `merged`.
            let mut iter = Parser::new_ext(text, OPTIONS).into_offset_iter();
            let mut merged = String::new();
            let mut pending = iter.next();
            let text_bytes = text.as_bytes();
            let is_slice_of_text = |piece: &CowStr<'_>, span: &std::ops::Range<usize>| -> bool {
                matches!(piece, CowStr::Borrowed(s) if s.len() == span.len() && span.end <= text_bytes.len() && std::ptr::eq(s.as_ptr(), text_bytes[span.start..].as_ptr()))
            };
            while let Some((event, span)) = pending.take() {
                if let Event::Text(first) = event {
                    if self.out.len() > LONG {
                        break;
                    }
                    match iter.next() {
                        Some((Event::Text(second), span2)) => {
                            if is_slice_of_text(&first, &span) && span.end == span2.start && is_slice_of_text(&second, &span2) {
                                let run_start = span.start;
                                let mut run_end = span2.end;
                                let mut spilled = false;
                                loop {
                                    match iter.next() {
                                        Some((Event::Text(more), span_m)) => {
                                            if !spilled && run_end == span_m.start && is_slice_of_text(&more, &span_m) {
                                                run_end = span_m.end;
                                            } else {
                                                if !spilled {
                                                    merged.clear();
                                                    merged.push_str(&text[run_start..run_end]);
                                                    spilled = true;
                                                }
                                                merged.push_str(&more);
                                            }
                                        }
                                        other => {
                                            pending = other;
                                            break;
                                        }
                                    }
                                }
                                if spilled {
                                    if !merged.is_empty() {
                                        self.text_event(&merged);
                                    }
                                } else if run_start < run_end {
                                    self.text_event(&text[run_start..run_end]);
                                }
                            } else {
                                merged.clear();
                                merged.push_str(&first);
                                merged.push_str(&second);
                                loop {
                                    match iter.next() {
                                        Some((Event::Text(more), _)) => merged.push_str(&more),
                                        other => {
                                            pending = other;
                                            break;
                                        }
                                    }
                                }
                                if !merged.is_empty() {
                                    self.text_event(&merged);
                                }
                            }
                        }
                        other => {
                            pending = other;
                            self.text_event(&first);
                        }
                    }
                } else {
                    if self.out.len() > LONG {
                        break;
                    }
                    self.event(event, &text[span]);
                    pending = iter.next();
                }
            }
        }
        while !self.open.is_empty() {
            self.end();
        }
    }

    #[inline]
    fn text_event(&mut self, text: &str) {
        if self.in_metadata {
            return;
        }
        if self.in_raw {
            self.raw_buf.push_str(text);
        } else if self.in_alt {
            self.alt.words.push_str(text);
        } else if !self.is_words || self.open.last().is_some_and(|open| open.kind == OpenKind::CodeBlock) {
            self.plain(text);
        } else {
            self.words(text, false);
        }
    }

    fn event(&mut self, event: Event, written: &str) {
        if self.in_metadata {
            if matches!(event, Event::End(TagEnd::MetadataBlock(_))) {
                self.in_metadata = false;
            }
            return;
        }
        if self.in_raw {
            return match event {
                Event::Html(text) | Event::Text(text) => self.raw_buf.push_str(&text),
                Event::End(TagEnd::HtmlBlock) => {
                    self.in_raw = false;
                    let raw = std::mem::take(&mut self.raw_buf);
                    self.html(&raw);
                    self.raw_buf = raw;
                    self.raw_buf.clear();
                }
                Event::End(TagEnd::MetadataBlock(_)) => {
                    self.in_raw = false;
                    self.raw_buf.clear();
                }
                _ => {}
            };
        }
        if self.in_alt {
            match event {
                Event::Text(text) | Event::Code(text) => self.alt.words.push_str(&text),
                Event::SoftBreak | Event::HardBreak => self.alt.words.push(' '),
                Event::Start(_) => self.alt.inside += 1,
                Event::End(_) if self.alt.inside > 0 => self.alt.inside -= 1,
                Event::End(_) => {
                    self.in_alt = false;
                    let mut alt = std::mem::take(&mut self.alt);
                    self.picture(&alt.address, None, &alt.words, (None, None));
                    if self.is_words {
                        self.plain(&alt.words);
                        self.aside_pair(&alt.address, &alt.title);
                    }
                    alt.address.clear();
                    alt.title.clear();
                    alt.words.clear();
                    alt.inside = 0;
                    self.alt = alt;
                }
                _ => {}
            }
            return;
        }
        match event {
            Event::Html(text) | Event::InlineHtml(text) if self.is_words => {
                for (i, line) in text.split('\n').enumerate() {
                    if i > 0 {
                        self.out.push_str("<br>");
                    }
                    self.words(line, false);
                }
            }
            Event::End(TagEnd::Link) if self.leads.is_some() => {
                let leads = self.leads.take().unwrap_or_default();
                self.aside_wrapped(&leads);
                self.end();
            }
            Event::Start(tag) => self.start(tag, written),
            Event::End(TagEnd::Heading(_)) => self.end_heading(),
            Event::End(_) => self.end(),
            Event::Text(text) if !self.is_words || self.open.last().is_some_and(|open| open.kind == OpenKind::CodeBlock) => self.plain(&text),
            Event::Text(text) => self.words(&text, false),
            Event::Code(text) => {
                self.begin("<code>", "</code>");
                self.words(&text, true);
                self.end();
            }
            Event::SoftBreak if self.is_words => self.out.push_str("<br>"),
            Event::SoftBreak => self.out.push('\n'),
            Event::HardBreak => self.out.push_str("<br>"),
            Event::Rule => self.out.push_str("<hr>"),
            Event::TaskListMarker(done) => {
                self.out.push_str(if done { "☑ " } else { "☐ " });
                if self.track_seen {
                    self.seen.push_str(written);
                }
            }
            // In the middle of a sentence only a picture counts, or a new line. The words between two tags come by themselves.
            Event::InlineHtml(tag) => {
                let Some((tag, _)) = Tagged::read(&tag) else { return };
                self.tag(&tag);
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag, written: &str) {
        match tag {
            Tag::Paragraph => self.begin("<p>", "</p>"),
            Tag::Heading { level, .. } => self.begin_heading(level),
            Tag::BlockQuote(kind) => {
                self.begin("<blockquote>", "</blockquote>");
                let heading = kind.map(|kind| match kind {
                    BlockQuoteKind::Note => "<p><b>Note</b></p>",
                    BlockQuoteKind::Tip => "<p><b>Tip</b></p>",
                    BlockQuoteKind::Important => "<p><b>Important</b></p>",
                    BlockQuoteKind::Warning => "<p><b>Warning</b></p>",
                    BlockQuoteKind::Caution => "<p><b>Careful</b></p>",
                });
                if let Some(heading) = heading {
                    self.out.push_str(heading);
                }
            }
            Tag::CodeBlock(kind) => {
                self.begin("<pre tabindex=\"0\"><code>", "</code></pre>");
                if let CodeBlockKind::Fenced(language) = kind && self.is_words && !language.is_empty() {
                    self.out.push_str("<small>");
                    self.plain(&language);
                    self.plain("\n");
                    self.out.push_str("</small>");
                }
            }
            Tag::HtmlBlock if self.is_words => self.begin("<p>", "</p>"),
            Tag::HtmlBlock => {
                self.in_raw = true;
                self.raw_buf.clear();
            }
            Tag::MetadataBlock(_) => self.in_metadata = true,
            Tag::List(Some(first)) => self.begin_with("</ol>", |out| _ = write!(out, "<ol start=\"{first}\">")),
            Tag::List(None) => self.begin("<ul>", "</ul>"),
            Tag::Item => match number(written).filter(|_| self.is_words && self.open.len() < DEEP) {
                Some(n) => {
                    self.begin_with("</li>", |out| _ = write!(out, "<li value=\"{n}\">"));
                    if self.track_seen {
                        _ = write!(self.seen, "{n}");
                    }
                }
                None => self.begin("<li>", "</li>"),
            },
            // A wide one moves by itself, and not the whole page.
            Tag::Table(_) => self.begin("<div class=\"scrolls\" tabindex=\"0\"><table>", "</table></div>"),
            Tag::TableHead => self.begin("<tr class=\"head\">", "</tr>"),
            Tag::TableRow => self.begin("<tr>", "</tr>"),
            Tag::TableCell => self.begin("<td>", "</td>"),
            Tag::Emphasis => self.begin("<em>", "</em>"),
            Tag::Strong => self.begin("<b>", "</b>"),
            Tag::Strikethrough => self.begin("<s>", "</s>"),
            Tag::Link { link_type, dest_url, title, .. } => {
                let is_bare = matches!(link_type, LinkType::Autolink | LinkType::Email);
                self.leads = (self.is_words && !is_bare).then(|| {
                    if title.is_empty() {
                        dest_url.trim().to_string()
                    } else {
                        format!("{dest_url} {title}").trim().to_string()
                    }
                });
                self.begin_link(&dest_url);
            }
            Tag::Image { dest_url, title, .. } => {
                self.in_alt = true;
                self.alt.address.clear();
                self.alt.address.push_str(&dest_url);
                self.alt.title.clear();
                self.alt.title.push_str(&title);
                self.alt.words.clear();
                self.alt.inside = 0;
            }
            _ => self.begin("", ""),
        }
    }

    fn begin(&mut self, open: &str, close: &'static str) {
        let at = self.out.len();
        let is_deep = self.open.len() >= DEEP;
        if !is_deep {
            self.out.push_str(open);
        }
        let (close, kind) = if is_deep {
            ("", OpenKind::Other)
        } else {
            (close, open_kind(close))
        };
        if kind == OpenKind::Link {
            self.in_link += 1;
        }
        self.open.push(Open { at, inside: self.out.len(), close, kind });
    }

    fn begin_with(&mut self, close: &'static str, write_open: impl FnOnce(&mut String)) {
        let at = self.out.len();
        let is_deep = self.open.len() >= DEEP;
        if !is_deep {
            write_open(&mut self.out);
        }
        let (close, kind) = if is_deep {
            ("", OpenKind::Other)
        } else {
            (close, open_kind(close))
        };
        if kind == OpenKind::Link {
            self.in_link += 1;
        }
        self.open.push(Open { at, inside: self.out.len(), close, kind });
    }

    /// Writes the opening `<a>` tag directly into `self.out` if `address` is an allowed link.
    fn begin_link(&mut self, address: &str) {
        let trimmed = address.trim();
        if let Some(name) = trimmed.strip_prefix('#') {
            self.begin_with("</a>", |out| {
                out.push_str("<a rel=\"nofollow noopener noreferrer\" href=\"#to-");
                let decoded = percent_decode_str(name).decode_utf8_lossy();
                push_slug(out, &decoded);
                out.push_str("\">");
            });
            return;
        }
        if ["https://", "http://", "mailto:"].iter().any(|scheme| trimmed.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme))) {
            self.begin_with("</a>", |out| {
                out.push_str("<a rel=\"nofollow noopener noreferrer\" href=\"");
                push_escaped(out, trimmed);
                out.push_str("\">");
            });
            return;
        }
        let mut path_buf = std::mem::take(&mut self.path_buf);
        let ok = own_into(self.path, trimmed, &mut path_buf) && is_document(&path_buf);
        if ok {
            let base = self.base;
            let frag = trimmed.split_once('#').map(|(_, name)| name);
            self.begin_with("</a>", |out| {
                out.push_str("<a rel=\"nofollow noopener noreferrer\" href=\"");
                push_escaped(out, base);
                out.push_str("/about/");
                push_escaped(out, &encoded(&path_buf));
                out.push_str("?top");
                if let Some(name) = frag {
                    out.push_str("#to-");
                    push_slug(out, name);
                }
                out.push_str("\">");
            });
        } else {
            self.begin("", "");
        }
        self.path_buf = path_buf;
    }

    fn end(&mut self) {
        let Some(Open { at, inside, close, kind }) = self.open.pop() else { return };
        if kind == OpenKind::Link {
            self.in_link -= 1;
        }
        // A picture from elsewhere isn't shown, and then nothing is left of the link or the line it was in.
        if (kind == OpenKind::Paragraph || kind == OpenKind::Link) && is_blank(&self.out[inside..]) {
            return self.out.truncate(at);
        }
        if kind == OpenKind::Paragraph && self.wrote <= inside {
            self.out.insert_str(at + 2, " class=\"shown\"");
        }
        self.out.push_str(close);
    }

    fn begin_heading(&mut self, level: HeadingLevel) {
        let (open, close) = match level {
            _ if self.is_words => ("<p><b>", "</b></p>"),
            HeadingLevel::H1 if !self.title => ("<h1>", "</h1>"),
            HeadingLevel::H1 | HeadingLevel::H2 => ("<h2>", "</h2>"),
            _ => ("<h3>", "</h3>"),
        };
        self.title |= close == "</h1>";
        self.heading.clear();
        self.in_heading = !self.is_words && self.open.len() < DEEP;
        self.begin(open, close);
    }

    /// A heading has a name that links in the text lead to, as on GitHub. It never is one of ours.
    fn end_heading(&mut self) {
        let Some(heading) = self.open.last() else { return };
        let (at, is_deep) = (heading.at, heading.close.is_empty());
        self.in_heading = false;
        self.end();
        if !is_deep && !self.is_words {
            self.scratch.clear();
            self.scratch.push_str(" id=\"to-");
            let name_start = self.scratch.len();
            push_slug(&mut self.scratch, &self.heading);
            self.heading.clear();
            if self.scratch.len() > name_start {
                if let Some(times) = self.names.get_mut(&self.scratch[name_start..]) {
                    let n = *times;
                    *times += 1;
                    _ = write!(self.scratch, "-{n}");
                } else {
                    self.names.insert(self.scratch[name_start..].to_string(), 1);
                }
                self.scratch.push('"');
                self.out.insert_str(at + 3, &self.scratch);
            }
        } else {
            self.heading.clear();
        }
    }

    #[inline]
    fn words(&mut self, text: &str, is_code: bool) {
        // A link in a link leads nowhere.
        if self.in_link > 0 || self.said.is_none() || text.is_empty() {
            self.plain(text);
            return;
        }
        self.words_indexed(text, is_code);
    }

    fn words_indexed(&mut self, text: &str, is_code: bool) {
        let Some(index) = self.said.take() else {
            self.plain(text);
            return;
        };
        let has_empty = index.empty.is_some();
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut from = 0usize;
        let mut i = 0usize;
        let mut prev_ok = true;

        while i < len {
            if !prev_ok {
                while i < len {
                    let b = bytes[i];
                    if b < 0x80 {
                        i += 1;
                        if !ASCII_BLOCKING[b as usize] {
                            prev_ok = true;
                            break;
                        }
                    } else if let Some(c) = text[i..].chars().next() {
                        i += c.len_utf8();
                        if !c.is_alphanumeric() {
                            prev_ok = true;
                            break;
                        }
                    } else {
                        break;
                    }
                }
                continue;
            }

            let b = bytes[i];
            let mut matched: Option<(Option<usize>, &'a str, bool)> = None;
            if !(is_code && b == b'@') {
                let b_bloom = index.bloom[b as usize];
                let next_bit = if i + 1 < len { 1u32 << (bytes[i + 1] & 31) } else { 1u32 };
                if (b_bloom & next_bit) != 0 {
                    let (start, count) = index.ranges[b as usize];
                    let rest_bytes = &bytes[i..];
                    let rest_len = rest_bytes.len();
                    let start = start as usize;
                    for (offset, key) in index.keys[start..start + count as usize].iter().enumerate() {
                        let kb = key.written.as_bytes();
                        if rest_len >= kb.len()
                            && (kb.len() == 1 || bytes[i + 1] == key.second)
                            && &rest_bytes[..kb.len()] == kb
                            && !starts_with_word(text, i + kb.len())
                        {
                            matched = Some((Some(start + offset), key.written, key.ends_ok));
                            break;
                        }
                    }
                }
                if has_empty && matched.is_none() && !starts_with_word(text, i) {
                    matched = Some((None, "", true));
                }
            }

            if let Some((key_idx, written, ends_ok)) = matched {
                if from < i {
                    self.plain(&text[from..i]);
                }
                if self.track_seen {
                    self.seen.push_str(written);
                }
                if let Some(shown) = index.take_shown(key_idx) {
                    self.push_html(shown);
                } else if b == b'@' {
                    self.out.push_str("<b>");
                    push_escaped(&mut self.out, written);
                    self.out.push_str("</b>");
                } else {
                    push_escaped(&mut self.out, written);
                }
                self.wrote = self.out.len();
                if !written.is_empty() {
                    from = i + written.len();
                    i = from;
                    prev_ok = ends_ok;
                } else {
                    from = i;
                    if b < 0x80 {
                        i += 1;
                        prev_ok = !ASCII_BLOCKING[b as usize];
                    } else if let Some(c) = text[i..].chars().next() {
                        i += c.len_utf8();
                        prev_ok = !c.is_alphanumeric();
                    } else {
                        break;
                    }
                }
            } else if b < 0x80 {
                i += 1;
                prev_ok = !ASCII_BLOCKING[b as usize];
            } else if let Some(c) = text[i..].chars().next() {
                i += c.len_utf8();
                prev_ok = !c.is_alphanumeric();
            } else {
                break;
            }
        }

        self.said = Some(index);
        if from < len {
            self.plain(&text[from..]);
        }
    }

    fn plain(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.in_heading {
            self.heading.push_str(text);
        }
        if self.is_words {
            if self.track_seen {
                self.seen.push_str(text);
            }
            push_escaped_tags(&mut self.out, text);
        } else {
            push_escaped(&mut self.out, text);
        }
        if !is_blank(text) {
            self.wrote = self.out.len();
        }
    }

    /// Writes `<small> ({text})</small>` without an intermediate `format!` allocation.
    fn aside_wrapped(&mut self, text: &str) {
        self.out.push_str("<small>");
        self.plain(" (");
        self.plain(text);
        self.plain(")");
        self.out.push_str("</small>");
    }

    /// Writes `<small> ({trimmed(a b)})</small>` without intermediate allocations.
    fn aside_pair(&mut self, a: &str, b: &str) {
        self.out.push_str("<small>");
        self.plain(" (");
        if b.trim().is_empty() {
            self.plain(a.trim());
        } else if a.trim().is_empty() {
            self.plain(b.trim());
        } else {
            self.plain(a.trim_start());
            self.plain(" ");
            self.plain(b.trim_end());
        }
        self.plain(")");
        self.out.push_str("</small>");
    }

    /// What counts of a tag, wherever it stands.
    fn tag(&mut self, tag: &Tagged<'_>) {
        match &*tag.name {
            "br" => self.out.push_str("<br>"),
            "source" if tag.alt_or_media().contains("dark") => self.dark = tag.src_or_srcset().split([' ', ',']).next().map(String::from),
            "img" => {
                let dark = self.dark.take();
                self.picture(tag.src_or_srcset(), dark.as_deref(), tag.alt_or_media(), (tag.size(tag.width.as_deref()), tag.size(tag.height.as_deref())));
            }
            _ => {}
        }
    }

    fn picture(&mut self, address: &str, dark: Option<&str>, alt: &str, (width, height): (Option<u32>, Option<u32>)) {
        let mut src_buf = std::mem::take(&mut self.path_buf);
        if !own_into(self.path, address, &mut src_buf) || picture(&src_buf).is_none() {
            self.path_buf = src_buf;
            return;
        }
        let mut dark_buf = std::mem::take(&mut self.scratch);
        let has_dark = dark.is_some_and(|d| own_into(self.path, d, &mut dark_buf) && picture(&dark_buf).is_some());

        self.out.push_str("<picture>");
        if has_dark {
            self.out.push_str("<source media=\"(prefers-color-scheme: dark)\" srcset=\"");
            push_escaped(&mut self.out, self.base);
            self.out.push_str("/about/");
            push_escaped(&mut self.out, &encoded(&dark_buf));
            self.out.push_str("?top\">");
        }
        self.out.push_str("<img src=\"");
        push_escaped(&mut self.out, self.base);
        self.out.push_str("/about/");
        push_escaped(&mut self.out, &encoded(&src_buf));
        self.out.push_str("?top\" alt=\"");
        push_escaped(&mut self.out, alt);
        self.out.push('"');
        // It keeps its shape, so of two sizes one is enough.
        if let Some(width) = width {
            _ = write!(self.out, " width=\"{width}\"");
        } else if let Some(height) = height {
            _ = write!(self.out, " style=\"max-height:{height}px\"");
        }
        self.out.push_str(" loading=\"lazy\"></picture>");

        self.path_buf = src_buf;
        self.scratch = dark_buf;
    }

    /// What was written as HTML: its words, its headings, and the project's own pictures.
    fn html(&mut self, mut text: &str) {
        let depth = self.open.len();
        while !text.is_empty() {
            let tag = text.find('<').unwrap_or(text.len());
            let words = unescape_html_entities(&text[..tag]);
            if !is_blank(&words) {
                self.line(depth);
                self.plain(&words);
            }
            text = &text[tag..];
            if let Some(comment) = text.strip_prefix("<!--") {
                text = comment.split_once("-->").map_or("", |(_, rest)| rest);
                continue;
            }
            if text.is_empty() {
                break;
            }
            if !text[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)) {
                self.line(depth);
                self.plain("<");
                text = &text[1..];
                continue;
            }
            // What never ends isn't a tag, and what comes behind it can't be read either.
            let Some((tag, rest)) = Tagged::read(text) else { break };
            text = rest;
            match &*tag.name {
                "script" | "style" | "svg" | "title" | "textarea" if !tag.closes => {
                    let end = text.match_indices("</").find(|(at, _)| text.get(at + 2..at + 2 + tag.name.len()).is_some_and(|name| name.eq_ignore_ascii_case(&tag.name)));
                    text = end.map_or("", |(at, _)| &text[at..]);
                }
                "img" => {
                    self.line(depth);
                    self.tag(&tag);
                }
                "br" if self.open.len() == depth => {}
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    self.over(depth);
                    if !tag.closes {
                        self.begin_heading(match &*tag.name { "h1" => HeadingLevel::H1, "h2" => HeadingLevel::H2, _ => HeadingLevel::H3 });
                    }
                }
                "p" | "div" | "center" | "table" | "tr" | "ul" | "ol" | "li" | "dl" | "dt" | "dd" | "summary" | "details" | "blockquote" | "pre" | "hr" | "section" => self.over(depth),
                _ => self.tag(&tag),
            }
        }
        self.over(depth);
    }

    fn line(&mut self, depth: usize) {
        if self.open.len() == depth {
            self.begin("<p>", "</p>");
        }
    }

    fn over(&mut self, depth: usize) {
        if self.open.len() > depth {
            if self.open.last().is_some_and(|open| open.kind == OpenKind::Heading) { self.end_heading() } else { self.end() }
        }
    }
}

#[inline]
fn open_kind(close: &str) -> OpenKind {
    match close {
        "</p>" => OpenKind::Paragraph,
        "</a>" => OpenKind::Link,
        "</code></pre>" => OpenKind::CodeBlock,
        "</h1>" | "</h2>" | "</h3>" => OpenKind::Heading,
        _ => OpenKind::Other,
    }
}

/// Resolves a relative or root-anchored project path into `out`, returning `false` if it escapes
/// the project or points elsewhere.
fn own_into(doc_path: &str, address: &str, out: &mut String) -> bool {
    out.clear();
    let address = address.trim().split(['?', '#']).next().unwrap_or_default();
    let is_elsewhere = address.starts_with("//") || address.split('/').next().is_some_and(|start| start.contains(':'));
    if address.is_empty() || is_elsewhere {
        return false;
    }
    let decoded: Cow<'_, str> = if address.as_bytes().contains(&b'%') {
        let Ok(decoded) = percent_decode_str(address).decode_utf8() else { return false };
        decoded
    } else {
        Cow::Borrowed(address)
    };
    if !decoded.starts_with('/')
        && let Some((above, _)) = doc_path.rsplit_once('/')
    {
        for part in above.split('/') {
            if !part.is_empty() {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(part);
            }
        }
    }
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.is_empty() {
                    return false;
                }
                if let Some(slash) = out.rfind('/') {
                    out.truncate(slash);
                } else {
                    out.clear();
                }
            }
            part => {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(part);
            }
        }
    }
    true
}

/// Single-pass replacement for the five HTML entities decoded in HTML blocks.
fn unescape_html_entities(text: &str) -> Cow<'_, str> {
    if !text.as_bytes().contains(&b'&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(tail) = after.strip_prefix("&nbsp;") {
            out.push(' ');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn lowercase_cow(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b < 0x80 && !b.is_ascii_uppercase()) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.to_lowercase())
    }
}

/// A tag that somebody wrote. Only `img` and `source` attributes are kept, avoiding any `Vec`
/// allocation while preserving exact attribute syntax parsing for every tag.
struct Tagged<'a> {
    name: Cow<'a, str>,
    closes: bool,
    src_or_srcset: Option<Cow<'a, str>>,
    alt_or_media: Option<Cow<'a, str>>,
    width: Option<Cow<'a, str>>,
    height: Option<Cow<'a, str>>,
}

#[inline]
fn skip_ws_or_slash(mut text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() || b == b'/' {
                i += 1;
            } else {
                return &text[i..];
            }
        } else {
            text = &text[i..];
            return text.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        }
    }
    ""
}

#[inline]
fn skip_ws(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() {
                i += 1;
            } else {
                return &text[i..];
            }
        } else {
            return text[i..].trim_start();
        }
    }
    ""
}

#[inline]
fn find_attr_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/') {
                return Some(i);
            }
            i += 1;
        } else {
            return text[i..].find(|c: char| c.is_whitespace() || ['=', '>', '/'].contains(&c)).map(|at| i + at);
        }
    }
    None
}

#[inline]
fn find_unquoted_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() || b == b'>' {
                return Some(i);
            }
            i += 1;
        } else {
            return text[i..].find(|c: char| c.is_whitespace() || c == '>').map(|at| i + at);
        }
    }
    None
}

impl<'a> Tagged<'a> {
    /// Reads one, and what comes behind it.
    fn read(text: &'a str) -> Option<(Tagged<'a>, &'a str)> {
        let text = text.strip_prefix('<')?;
        let (closes, text) = text.strip_prefix('/').map_or((false, text), |text| (true, text));
        let end = text.bytes().take_while(|&b| b.is_ascii_alphanumeric() || b == b'-').count();
        let name = lowercase_cow(&text[..end]);
        let is_img = &*name == "img";
        let is_source = !is_img && &*name == "source";
        let mut text = &text[end..];
        let mut src_or_srcset = None;
        let mut alt_or_media = None;
        let mut width = None;
        let mut height = None;
        loop {
            text = skip_ws_or_slash(text);
            if let Some(rest) = text.strip_prefix('>') {
                return Some((Tagged { name, closes, src_or_srcset, alt_or_media, width, height }, rest));
            }
            let end = find_attr_end(text)?;
            let raw_word = &text[..end];
            text = skip_ws(&text[end..]);
            let Some(value) = text.strip_prefix('=') else {
                if is_img {
                    if raw_word.eq_ignore_ascii_case("src") && src_or_srcset.is_none() {
                        src_or_srcset = Some(Cow::Borrowed(""));
                    } else if raw_word.eq_ignore_ascii_case("alt") && alt_or_media.is_none() {
                        alt_or_media = Some(Cow::Borrowed(""));
                    } else if raw_word.eq_ignore_ascii_case("width") && width.is_none() {
                        width = Some(Cow::Borrowed(""));
                    } else if raw_word.eq_ignore_ascii_case("height") && height.is_none() {
                        height = Some(Cow::Borrowed(""));
                    }
                } else if is_source {
                    if raw_word.eq_ignore_ascii_case("srcset") && src_or_srcset.is_none() {
                        src_or_srcset = Some(Cow::Borrowed(""));
                    } else if raw_word.eq_ignore_ascii_case("media") && alt_or_media.is_none() {
                        alt_or_media = Some(Cow::Borrowed(""));
                    }
                }
                continue;
            };
            let value = skip_ws(value);
            let (value, rest) = match value.as_bytes().first().copied()? {
                b'"' => value[1..].split_once('"')?,
                b'\'' => value[1..].split_once('\'')?,
                _ => value.split_at(find_unquoted_end(value)?),
            };
            let decode = |v: &'a str| -> Cow<'a, str> {
                if v.contains("&amp;") { Cow::Owned(v.replace("&amp;", "&")) } else { Cow::Borrowed(v) }
            };
            if is_img {
                if raw_word.eq_ignore_ascii_case("src") && src_or_srcset.is_none() {
                    src_or_srcset = Some(decode(value));
                } else if raw_word.eq_ignore_ascii_case("alt") && alt_or_media.is_none() {
                    alt_or_media = Some(decode(value));
                } else if raw_word.eq_ignore_ascii_case("width") && width.is_none() {
                    width = Some(decode(value));
                } else if raw_word.eq_ignore_ascii_case("height") && height.is_none() {
                    height = Some(decode(value));
                }
            } else if is_source {
                if raw_word.eq_ignore_ascii_case("srcset") && src_or_srcset.is_none() {
                    src_or_srcset = Some(decode(value));
                } else if raw_word.eq_ignore_ascii_case("media") && alt_or_media.is_none() {
                    alt_or_media = Some(decode(value));
                }
            }
            text = rest;
        }
    }

    fn src_or_srcset(&self) -> &str {
        self.src_or_srcset.as_deref().unwrap_or("")
    }

    fn alt_or_media(&self) -> &str {
        self.alt_or_media.as_deref().unwrap_or("")
    }

    fn size(&self, value: Option<&str>) -> Option<u32> {
        value.unwrap_or("").trim_end_matches("px").parse().ok().filter(|size| (1..=2000).contains(size))
    }
}

/// The number that an item of a list begins with. Only its beginning is read, because everything below it follows.
fn number(item: &str) -> Option<u32> {
    let item = item.trim_start();
    item[..item.bytes().take_while(u8::is_ascii_digit).count()].parse().ok()
}

/// Appends GitHub's heading slug for `text` directly to `out` (at most 100 chars).
fn push_slug(out: &mut String, text: &str) {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut emitted = 0usize;
    while i < bytes.len() && emitted < 100 {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            let mapped = match b {
                b' ' | b'-' => b'-',
                b'_' | b'a'..=b'z' | b'0'..=b'9' => b,
                b'A'..=b'Z' => b + 32,
                _ => continue,
            };
            out.push(mapped as char);
            emitted += 1;
        } else if let Some(c) = trimmed[i..].chars().next() {
            i += c.len_utf8();
            if c.is_alphanumeric() {
                for lc in c.to_lowercase() {
                    out.push(lc);
                    emitted += 1;
                    if emitted >= 100 {
                        break;
                    }
                }
            }
        } else {
            break;
        }
    }
}

fn encoded(path: &str) -> Cow<'_, str> {
    const SAID: AsciiSet = CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>').add(b'?').add(b'`').add(b'%').add(b'{').add(b'}').add(b'\\');
    utf8_percent_encode(path, &SAID).into()
}
