//! A project's own words: Markdown becomes a page.
//!
//! Strangers write it. So nothing of theirs is ever HTML here: every tag and every address is made in this
//! file, and it takes as long as the text is.

use knujia_hub::view::about::{Document, is_document, picture};
use maud::{Html, ToHtml, html};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd, TextMergeWithOffset};
use std::collections::HashMap;

/// Nobody writes deeper lists, and a browser gives up at some depth.
const DEEP: usize = 24;
/// A few lines can make a table without an end. No page is that long.
const LONG: usize = 4 << 20;

/// Draws a document of the project whose pages are below `base`. If it has no headline, `title` is it, unless
/// that is empty.
pub fn draw(base: &str, title: &str, Document { path, text }: &Document) -> Html {
    let cap = (text.len() + text.len() / 4).min(LONG);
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
    let seen_cap = text.len().min(LONG);
    let mut page = Drawing {
        base,
        is_words: true,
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

/// What was begun and has to be closed.
struct Open {
    /// Where it begins, and what is in it.
    at: usize,
    inside: usize,
    close: &'static str,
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
fn has_byte(word: u64, mask: u64) -> bool {
    let x = word ^ mask;
    (x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080) != 0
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
        while i + 8 <= len {
            let chunk: [u8; 8] = [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]];
            let word = u64::from_ne_bytes(chunk);
            if has_byte(word, SPLAT_AMP) | has_byte(word, SPLAT_LT) | has_byte(word, SPLAT_GT) | has_byte(word, SPLAT_QUOT) {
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
        while i + 8 <= len {
            let chunk: [u8; 8] = [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]];
            let word = u64::from_ne_bytes(chunk);
            if has_byte(word, SPLAT_AMP)
                | has_byte(word, SPLAT_LT)
                | has_byte(word, SPLAT_GT)
                | has_byte(word, SPLAT_QUOT)
                | has_byte(word, SPLAT_F3)
            {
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
            0xF3 if i + 3 < len
                && bytes[i + 1] == 0xA0
                && ((bytes[i + 2] == 0x80 && bytes[i + 3] >= 0xA0)
                    || (bytes[i + 2] == 0x81 && bytes[i + 3] <= 0xBE)) =>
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
            }
            _ => i += 1,
        }
    }
    if start < len {
        out.push_str(&text[start..]);
    }
}

/// A deduplicated `written` key in `said`, with its `which == 0` hit inline and any higher `which`
/// entries stored contiguously in `SaidIndex::extras`.
struct SaidKey<'a> {
    written: &'a str,
    first_shown: Option<usize>,
    extra_start: u32,
    extra_len: u32,
    times: usize,
    ends_ok: bool,
}

/// First-byte bucketed index over `said`, sorted longest-first per bucket so the first match wins.
struct SaidIndex<'a> {
    said: &'a [(String, usize, Html)],
    keys: Vec<SaidKey<'a>>,
    extras: Vec<(usize, usize)>,
    buckets: [(u32, u32); 256],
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
                    first_shown: None,
                    extra_start: idx as u32,
                    extra_len: 0,
                    times: *which,
                    ends_ok: false,
                });
            }
        }
        // Group by first byte, longest first so the first prefix match is guaranteed longest, then
        // group identical `written` strings together with `(which, orig_idx)` ascending so the
        // first entry in `said` wins for duplicate `(written, which)`.
        keys.sort_unstable_by(|a, b| {
            a.written.as_bytes()[0]
                .cmp(&b.written.as_bytes()[0])
                .then_with(|| b.written.len().cmp(&a.written.len()))
                .then_with(|| a.written.cmp(b.written))
                .then_with(|| a.times.cmp(&b.times))
                .then_with(|| a.extra_start.cmp(&b.extra_start))
        });

        let mut extras = Vec::new();
        let mut buckets = [(0u32, 0u32); 256];
        let mut write = 0usize;
        let mut read = 0usize;
        let total = keys.len();
        while read < total {
            let written = keys[read].written;
            let first_byte = written.as_bytes()[0] as usize;
            if buckets[first_byte].1 == 0 {
                buckets[first_byte].0 = write as u32;
            }
            buckets[first_byte].1 += 1;

            let mut first_shown = None;
            let extra_start = extras.len() as u32;
            let mut last_which: Option<usize> = None;
            while read < total && keys[read].written == written {
                let which = keys[read].times;
                let orig_idx = keys[read].extra_start as usize;
                if last_which != Some(which) {
                    last_which = Some(which);
                    if which == 0 {
                        first_shown = Some(orig_idx);
                    } else {
                        extras.push((which, orig_idx));
                    }
                }
                read += 1;
            }
            let extra_len = (extras.len() as u32) - extra_start;
            let ends_ok = written.chars().next_back().is_none_or(|c| !is_blocking(c));
            keys[write] = SaidKey { written, first_shown, extra_start, extra_len, times: 0, ends_ok };
            write += 1;
        }
        keys.truncate(write);

        let empty = if empty_entries.is_empty() {
            None
        } else {
            empty_entries.sort_unstable();
            let mut first_shown = None;
            let extra_start = extras.len() as u32;
            let mut last_which: Option<usize> = None;
            for (which, orig_idx) in empty_entries {
                if last_which != Some(which) {
                    last_which = Some(which);
                    if which == 0 {
                        first_shown = Some(orig_idx);
                    } else {
                        extras.push((which, orig_idx));
                    }
                }
            }
            let extra_len = (extras.len() as u32) - extra_start;
            Some(SaidKey { written: "", first_shown, extra_start, extra_len, times: 0, ends_ok: true })
        };

        Some(Self { said, keys, extras, buckets, empty })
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
            key.first_shown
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
    alt: Option<Alt>,
    /// HTML that isn't over yet, or something that nobody reads.
    raw: Option<String>,
    /// True when drawing a chat message (`words()`), false when drawing a document (`draw()`).
    is_words: bool,
    /// Pre-indexed references for a chat message.
    said: Option<&'s mut SaidIndex<'a>>,
    /// Scratch buffer reused when copying pre-rendered `Html` out of `said`.
    scratch: String,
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
        self.alt = None;
        self.raw = None;
        self.seen.clear();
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
        let options = if self.is_words { OPTIONS } else { OPTIONS | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS };
        // Otherwise wait_s comes in pieces.
        for (event, span) in TextMergeWithOffset::new(Parser::new_ext(text, options).into_offset_iter()) {
            if self.out.len() > LONG {
                break;
            }
            self.event(event, &text[span]);
        }
        while !self.open.is_empty() {
            self.end();
        }
    }

    fn event(&mut self, event: Event, written: &str) {
        if self.raw.is_some() {
            return match event {
                Event::Html(text) | Event::Text(text) => self.raw.iter_mut().for_each(|raw| raw.push_str(&text)),
                Event::End(TagEnd::HtmlBlock) => {
                    let raw = self.raw.take().unwrap_or_default();
                    self.html(&raw);
                }
                Event::End(TagEnd::MetadataBlock(_)) => self.raw = None,
                _ => {}
            };
        }
        if let Some(Alt { words, inside, .. }) = &mut self.alt {
            match event {
                Event::Text(text) | Event::Code(text) => words.push_str(&text),
                Event::SoftBreak | Event::HardBreak => words.push(' '),
                Event::Start(_) => *inside += 1,
                Event::End(_) if *inside > 0 => *inside -= 1,
                Event::End(_) => {
                    if let Some(Alt { address, title, words, .. }) = self.alt.take() {
                        self.picture(&address, None, &words, (None, None));
                        if self.is_words {
                            self.plain(&words);
                            self.aside(&format!(" ({})", format!("{address} {title}").trim()));
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        match event {
            Event::Html(text) | Event::InlineHtml(text) if self.is_words => {
                for (i, line) in text.split('\n').enumerate() {
                    self.out.push_str(if i > 0 { "<br>" } else { "" });
                    self.words(line, false);
                }
            }
            Event::End(TagEnd::Link) if self.leads.is_some() => {
                let leads = self.leads.take().unwrap_or_default();
                self.aside(&format!(" ({leads})"));
                self.end();
            }
            Event::Start(tag) => self.start(tag, written),
            Event::End(TagEnd::Heading(_)) => self.end_heading(),
            Event::End(_) => self.end(),
            Event::Text(text) if !self.is_words || self.open.last().is_some_and(|open| open.close == "</code></pre>") => self.plain(&text),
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
                if self.is_words {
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
                let kind = kind.map(|kind| match kind {
                    BlockQuoteKind::Note => "Note",
                    BlockQuoteKind::Tip => "Tip",
                    BlockQuoteKind::Important => "Important",
                    BlockQuoteKind::Warning => "Warning",
                    BlockQuoteKind::Caution => "Careful",
                });
                if let Some(kind) = kind {
                    self.out.push_str(&html! { p { b { (kind) } } }.into_string());
                }
            }
            Tag::CodeBlock(kind) => {
                self.begin("<pre tabindex=\"0\"><code>", "</code></pre>");
                if let CodeBlockKind::Fenced(language) = kind && self.is_words && !language.is_empty() {
                    self.aside(&format!("{language}\n"));
                }
            }
            Tag::HtmlBlock if self.is_words => self.begin("<p>", "</p>"),
            Tag::HtmlBlock | Tag::MetadataBlock(_) => self.raw = Some(String::new()),
            Tag::List(Some(first)) => self.begin(&format!("<ol start=\"{first}\">"), "</ol>"),
            Tag::List(None) => self.begin("<ul>", "</ul>"),
            Tag::Item => match number(written).filter(|_| self.is_words && self.open.len() < DEEP) {
                Some(n) => {
                    self.begin(&format!("<li value=\"{n}\">"), "</li>");
                    self.seen.push_str(&n.to_string());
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
                self.leads = (self.is_words && !is_bare).then(|| format!("{dest_url} {title}").trim().to_string());
                match self.link(&dest_url) {
                    Some(to) => self.begin(&format!("<a rel=\"nofollow noopener noreferrer\" href=\"{}\">", html! { (to) }.into_string()), "</a>"),
                    None => self.begin("", ""),
                }
            }
            Tag::Image { dest_url, title, .. } => self.alt = Some(Alt { address: dest_url.into_string(), title: title.into_string(), ..Alt::default() }),
            _ => self.begin("", ""),
        }
    }

    fn begin(&mut self, open: &str, close: &'static str) {
        let at = self.out.len();
        let is_deep = self.open.len() >= DEEP;
        self.out.push_str(if is_deep { "" } else { open });
        let close = if is_deep { "" } else { close };
        if close == "</a>" {
            self.in_link += 1;
        }
        self.open.push(Open { at, inside: self.out.len(), close });
    }

    fn end(&mut self) {
        let Some(Open { at, inside, close, .. }) = self.open.pop() else { return };
        if close == "</a>" {
            self.in_link -= 1;
        }
        // A picture from elsewhere isn't shown, and then nothing is left of the link or the line it was in.
        if (close == "</p>" || close == "</a>") && is_blank(&self.out[inside..]) {
            return self.out.truncate(at);
        }
        if close == "</p>" && self.wrote <= inside {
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
            let mut name = slug(&self.heading);
            self.heading.clear();
            if !name.is_empty() {
                let times = self.names.entry(name.clone()).or_default();
                if *times > 0 {
                    name = format!("{name}-{times}");
                }
                *times += 1;
                self.out.insert_str(at + 3, &format!(" id=\"to-{name}\""));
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
            if !(is_code && b == b'@')
                && let Some(index) = &self.said
            {
                let (start, count) = index.buckets[b as usize];
                if count > 0 {
                    let rest_bytes = &bytes[i..];
                    let start = start as usize;
                    for (offset, key) in index.keys[start..start + count as usize].iter().enumerate() {
                        let kb = key.written.as_bytes();
                        if rest_bytes.starts_with(kb) && !starts_with_word(text, i + kb.len()) {
                            matched = Some((Some(start + offset), key.written, key.ends_ok));
                            break;
                        }
                    }
                }
                if matched.is_none() && index.empty.is_some() && !starts_with_word(text, i) {
                    matched = Some((None, "", true));
                }
            }

            if let Some((key_idx, written, ends_ok)) = matched {
                if from < i {
                    self.plain(&text[from..i]);
                }
                self.seen.push_str(written);
                let shown = self.said.as_mut().and_then(|index| index.take_shown(key_idx));
                if let Some(shown) = shown {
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
            self.seen.push_str(text);
            push_escaped_tags(&mut self.out, text);
        } else {
            push_escaped(&mut self.out, text);
        }
        if !is_blank(text) {
            self.wrote = self.out.len();
        }
    }

    /// What nobody has to read, but everybody can.
    fn aside(&mut self, text: &str) {
        self.out.push_str("<small>");
        self.plain(text);
        self.out.push_str("</small>");
    }

    /// What counts of a tag, wherever it stands.
    fn tag(&mut self, tag: &Tagged) {
        match &*tag.name {
            "br" => self.out.push_str("<br>"),
            "source" if tag.get("media").contains("dark") => self.dark = tag.get("srcset").split([' ', ',']).next().map(String::from),
            "img" => {
                let dark = self.dark.take();
                self.picture(tag.get("src"), dark.as_deref(), tag.get("alt"), (tag.size("width"), tag.size("height")));
            }
            _ => {}
        }
    }

    fn picture(&mut self, address: &str, dark: Option<&str>, alt: &str, (width, height): (Option<u32>, Option<u32>)) {
        let own = |address: &str| self.own(address).filter(|path| picture(path).is_some()).map(|path| format!("{}/about/{}?top", self.base, encoded(&path)));
        let Some(src) = own(address) else { return };
        let dark = dark.and_then(own);
        // It keeps its shape, so of two sizes one is enough.
        let height = height.filter(|_| width.is_none()).map(|height| format!("max-height:{height}px"));
        self.out.push_str(&html! { picture { @if let Some(dark) = dark { source media="(prefers-color-scheme: dark)" srcset=(dark); } img src=(src) alt=(alt) width=[width] style=[height] loading="lazy"; } }.into_string());
    }

    /// Where a link leads: elsewhere, to another document of the project, or to a heading.
    fn link(&self, address: &str) -> Option<String> {
        let address = address.trim();
        if let Some(name) = address.strip_prefix('#') {
            return Some(format!("#to-{}", slug(&percent_decode_str(name).decode_utf8_lossy())));
        }
        if ["https://", "http://", "mailto:"].iter().any(|scheme| address.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme))) {
            return Some(address.into());
        }
        let name = address.split_once('#').map(|(_, name)| format!("#to-{}", slug(name))).unwrap_or_default();
        self.own(address).filter(|path| is_document(path)).map(|path| format!("{}/about/{}?top{name}", self.base, encoded(&path)))
    }

    /// The path of something in this project, seen from where the text lies.
    fn own(&self, address: &str) -> Option<String> {
        let address = address.trim().split(['?', '#']).next().unwrap_or_default();
        let is_elsewhere = address.starts_with("//") || address.split('/').next().is_some_and(|start| start.contains(':'));
        if address.is_empty() || is_elsewhere {
            return None;
        }
        let address = percent_decode_str(address).decode_utf8().ok()?;
        let above = self.path.rsplit_once('/').map_or("", |(above, _)| above);
        let mut path: Vec<&str> = if address.starts_with('/') { vec![] } else { above.split('/').filter(|part| !part.is_empty()).collect() };
        for part in address.split('/') {
            match part {
                "" | "." => {}
                ".." => _ = path.pop()?,
                part => path.push(part),
            }
        }
        Some(path.join("/"))
    }

    /// What was written as HTML: its words, its headings, and the project's own pictures.
    fn html(&mut self, mut text: &str) {
        let depth = self.open.len();
        while !text.is_empty() {
            let tag = text.find('<').unwrap_or(text.len());
            let words = text[..tag].replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
            if !words.trim().is_empty() {
                self.line(depth);
                self.words(&words, false);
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
            if self.open.last().is_some_and(|open| open.close.starts_with("</h")) { self.end_heading() } else { self.end() }
        }
    }
}

/// A tag that somebody wrote.
struct Tagged {
    name: String,
    closes: bool,
    says: Vec<(String, String)>,
}

impl Tagged {
    /// Reads one, and what comes behind it.
    fn read(text: &str) -> Option<(Tagged, &str)> {
        let text = text.strip_prefix('<')?;
        let (closes, text) = text.strip_prefix('/').map_or((false, text), |text| (true, text));
        let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(text.len());
        let (name, mut text) = (text[..end].to_lowercase(), &text[end..]);
        let mut says = vec![];
        loop {
            text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if let Some(rest) = text.strip_prefix('>') {
                return Some((Tagged { name, closes, says }, rest));
            }
            let end = text.find(|c: char| c.is_whitespace() || ['=', '>', '/'].contains(&c))?;
            let word = text[..end].to_lowercase();
            text = text[end..].trim_start();
            let Some(value) = text.strip_prefix('=') else {
                says.push((word, String::new()));
                continue;
            };
            let value = value.trim_start();
            let (value, rest) = match value.chars().next()? {
                quote @ ('"' | '\'') => value[1..].split_once(quote)?,
                _ => value.split_at(value.find(|c: char| c.is_whitespace() || c == '>')?),
            };
            says.push((word, value.replace("&amp;", "&")));
            text = rest;
        }
    }

    fn get(&self, name: &str) -> &str {
        self.says.iter().find(|(word, _)| word == name).map_or("", |(_, value)| value)
    }

    fn size(&self, side: &str) -> Option<u32> {
        self.get(side).trim_end_matches("px").parse().ok().filter(|size| (1..=2000).contains(size))
    }
}

/// The number that an item of a list begins with. Only its beginning is read, because everything below it follows.
fn number(item: &str) -> Option<u32> {
    let item = item.trim_start();
    item[..item.bytes().take_while(u8::is_ascii_digit).count()].parse().ok()
}

/// What GitHub makes of a heading, so that links to it work here too.
fn slug(text: &str) -> String {
    text.trim().chars().filter_map(|c| match c {
        ' ' | '-' => Some('-'),
        '_' => Some('_'),
        c if c.is_alphanumeric() => Some(c),
        _ => None,
    }).flat_map(char::to_lowercase).take(100).collect()
}

fn encoded(path: &str) -> String {
    const SAID: AsciiSet = CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>').add(b'?').add(b'`').add(b'%').add(b'{').add(b'}').add(b'\\');
    utf8_percent_encode(path, &SAID).to_string()
}
