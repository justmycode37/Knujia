//! The frame around every page, and what several of them have in common.

use crate::assets::{ICON, asset};
use crate::people::me;
use knujia_core::Hash;
use knujia_core::reply::{prose, written_out};
use knujia_core::time::{self, Millis, now};
use knujia_hub::people::Place as Found;
use knujia_hub::view::clock;
use maud::{DOCTYPE, Html, ToHtml, html, html_lazy};
use std::cell::RefCell;

/// A page, before it is put into its frame.
#[derive(Clone)]
pub struct Page {
    pub title: String,
    /// The layout: wide, room or front.
    pub class: &'static str,
    /// The names of its own CSS and scripts.
    pub own: &'static [&'static str],
    /// What can change while somebody looks at it, by name. Each is replaced on its own.
    pub parts: Vec<(&'static str, Html)>,
    /// What stays below them.
    pub foot: Option<Html>,
}

/// Where a page is.
#[derive(Clone)]
pub struct At<'a> {
    /// Who looks at it, if they are signed in.
    pub who: Option<&'a str>,
    /// There is a passkey for their account that they haven't agreed to.
    pub is_asked: bool,
    /// Somebody has said something to them that they haven't read.
    pub has_words: bool,
    pub project: Option<&'a Found>,
    /// "", "team", or nothing for a page that is none of the places. Outside of a project there are other ones, and "you"
    /// is one's own page.
    pub place: Option<&'a str>,
    /// The page that this one lies below, and its name. If somebody came from another one of ours, the script leads there.
    pub up: Option<(String, String)>,
    /// Where changes come from.
    pub live: Option<String>,
    /// Only what everybody may see says something about itself.
    pub says: Option<Says>,
}

/// What other programs show of a link to a page.
#[derive(Clone)]
pub struct Says {
    pub title: String,
    pub text: String,
    /// Where the picture is, with the address of the hub.
    pub picture: String,
}

/// Where the pages of a project begin.
pub fn home(project: &Found) -> String {
    format!("/{}", project.address())
}

pub fn frame(page: &Page, at: &At) -> Html {
    let own = |kind: &str| page.own.iter().filter_map(|name| asset(&format!("{name}.{kind}"))).collect::<Vec<_>>();
    let base = at.project.map(home).unwrap_or_default();
    let places: &[(&str, &str)] = match (at.project, at.who) {
        (Some(_), _) => &[("", "Today"), ("chat", "Chat"), ("team", "Team"), ("about", "About")],
        // Whoever is signed in has them on the side.
        (None, Some(_)) => &[],
        (None, None) => &[("", "Projects"), ("explore", "Explore")],
    };
    harmless(html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                title { (page.title) }
                @if let Some(says) = &at.says {
                    @if !says.text.is_empty() { meta name="description" content=(says.text); meta property="og:description" content=(says.text); }
                    meta property="og:title" content=(says.title);
                    meta property="og:image" content=(says.picture);
                    meta name="twitter:card" content="summary_large_image";
                }
                link rel="icon" href=(*ICON);
                link rel="apple-touch-icon" href="/icon.png";
                @if let Some(file) = asset("mode.js") { script src=(file) {} }
                @for file in ["style.css", "marks.css"].iter().filter_map(|name| asset(name)).chain(own("css")) { link rel="stylesheet" href=(file); }
                // site.js first: it looks at what the hub has sent, before the faces move.
                @for file in ["site.js", "marks.js"].iter().filter_map(|name| asset(name)).chain(own("js")) { script src=(file) defer {} }
            }
            body class=[at.who.map(|_| "sided")] data-live=[&at.live] {
                a class="skip" href="#main" { "Skip to the page" }
                // Below another page, the way back stands where the name would be.
                @if let Some((to, word)) = &at.up { a class="up glass" href=(to) aria-label={ "Back to " (word) } { span { (word) } } }
                @else if let Some(project) = at.project { a class="name" href=(base) { (project.name) } }
                @if let Some(who) = at.who {
                    (side(at))
                    // There they are on the page itself.
                    @if at.place != Some("you") { a class="you" href={ "/" (who) } aria-label={ (who) ", your page" } { (me(who, "", None)) } }
                }
                @if let Some(place) = at.place.filter(|_| !places.is_empty()) {
                    header class="top" {
                        nav class="glass places" aria-label="Places" {
                            @for &(to, word) in places {
                                a href={ (base) @if !to.is_empty() || base.is_empty() { "/" (to) } } aria-current=[(place == to).then_some("page")] { (word) }
                            }
                        }
                    }
                }
                // It may be somebody else's, so they hear of it wherever they are.
                @if at.is_asked && at.place != Some("account") { p class="asked" { a class="glass" href="/account" { "Your account has a new passkey. Was that you?" } } }
                main id="main" class=(page.class) {
                    @for (name, html) in &page.parts { (part_raw(name, html)) }
                }
                @if let Some(foot) = &page.foot { (foot) }
            }
        }
    })
}

/// The places that belong to no project. They are icons, and have their names when somebody points at one.
fn side<'a>(at: &'a At<'a>) -> impl ToHtml + 'a {
    let here = |place| (at.project.is_none() && at.place == Some(place)).then_some("page");
    let icon = |line: &'static str| html_lazy! { svg viewBox="0 0 24 24" aria-hidden="true" { path d=(line) {} } };
    let words = bell(at.has_words);
    html_lazy! {
        nav class="side" aria-label="Knujia" {
            a href="/" aria-current=[here("")] { (icon(HOUSE)) span { "Home" } }
            a href="/projects" aria-current=[here("projects")] { (icon(FOLDER)) span { "Projects" } }
            a href="/explore" aria-current=[here("explore")] { (icon(LENS)) span { "Explore" } }
            a href="/notifications" aria-current=[here("notifications")] { (icon(BELL)) (part_raw("bell", &words)) span { "Notifications" } }
            // Which of the two it says is for the browser, because nobody else knows how it looks there.
            button class="mode" type="button" { i class="to-dark" { (icon(MOON)) span { "Dark" } } i class="to-light" { (icon(SUN)) span { "Light" } } }
            a href="/account" aria-current=[here("account")] { (icon(SLIDERS)) span { "Settings" } }
        }
    }
}

/// What is on the bell while something is new.
pub fn bell(has_words: bool) -> Html {
    html! { @if has_words { i class="dot" {} span class="unseen" { "There are new ones: " } } }
}

const HOUSE: &str = "M4 11.5l6.6-6.4a2 2 0 0 1 2.8 0l6.6 6.4M6 10v7.5a2.5 2.5 0 0 0 2.5 2.5h7a2.5 2.5 0 0 0 2.5-2.5v-7.5";
const FOLDER: &str = "M3.5 7.5a2.5 2.5 0 0 1 2.5-2.5h3l2.5 3h6.5a2.5 2.5 0 0 1 2.5 2.5v6a2.5 2.5 0 0 1-2.5 2.5h-12a2.5 2.5 0 0 1-2.5-2.5z";
const BELL: &str = "M6 10.5a6 6 0 0 1 12 0c0 3.5 .8 5 2 6.5h-16c1.2-1.5 2-3 2-6.5zM10 20.3h4";
pub(crate) const LENS: &str = "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13zM15.3 15.3l4.7 4.7";
const MOON: &str = "M20 14.2a8.2 8.2 0 1 1-10.2-10.2a6.6 6.6 0 0 0 10.2 10.2z";
const SUN: &str = "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM12 2.8v1.4M12 19.8v1.4M2.8 12h1.4M19.8 12h1.4M5.5 5.5l1 1M17.5 17.5l1 1M18.5 5.5l-1 1M6.5 17.5l-1 1";
const SLIDERS: &str = "M3.5 8h7M16.5 8h4M13.5 5a3 3 0 1 0 0 6a3 3 0 1 0 0-6zM3.5 16h4M13.5 16h7M10.5 13a3 3 0 1 0 0 6a3 3 0 1 0 0-6z";

/// Printable ASCII plus `\n` and `\t` is untouched by both `prose` and `written_out`, and has no `\r`.
#[inline]
fn is_plain_ascii_byte(b: u8) -> bool {
    (b.wrapping_sub(0x20) < 0x5f) | (b == b'\n') | (b == b'\t')
}

#[inline]
fn is_plain_ascii(bytes: &[u8]) -> bool {
    let (chunks, tail) = bytes.as_chunks::<16>();
    for chunk in chunks {
        let mut ok = true;
        for &b in chunk {
            ok &= is_plain_ascii_byte(b);
        }
        if !ok {
            return false;
        }
    }
    tail.iter().all(|&b| is_plain_ascii_byte(b))
}

/// Index of the first byte in `bytes[from..]` that is not plain ASCII, scanned in 16-byte SIMD-friendly blocks.
#[inline]
fn next_odd_byte(bytes: &[u8], from: usize) -> usize {
    let slice = &bytes[from..];
    let (chunks, tail) = slice.as_chunks::<16>();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut ok = true;
        for &b in chunk {
            ok &= is_plain_ascii_byte(b);
        }
        if !ok {
            let pos = chunk.iter().position(|&b| !is_plain_ascii_byte(b)).unwrap_or(0);
            return from + i * 16 + pos;
        }
    }
    let offset = chunks.len() * 16;
    from + offset + tail.iter().position(|&b| !is_plain_ascii_byte(b)).unwrap_or(tail.len())
}

/// Whether a tag opens or closes `code`, `pre`, or `textarea`.
#[inline]
fn is_exact_tag_bytes(tag: &[u8]) -> bool {
    let mut i = 0;
    while i < tag.len() && matches!(tag[i], b'<' | b'/') {
        i += 1;
    }
    let rest = &tag[i..];
    let after = match rest.first() {
        Some(b'c') => rest.strip_prefix(b"code"),
        Some(b'p') => rest.strip_prefix(b"pre"),
        Some(b't') => rest.strip_prefix(b"textarea"),
        _ => return false,
    };
    after.is_some_and(|tail| tail.first().is_none_or(|b| !b.is_ascii_alphanumeric()))
}

#[inline]
fn has_typeset_apostrophe(text: &str) -> bool {
    text.match_indices('\'').any(|(at, _)| text[..at].ends_with(char::is_alphabetic) && text[at + 1..].starts_with(char::is_alphabetic))
}

/// Much of a page is written by others. Whatever in it isn't seen or would turn the direction of a text
/// around is written out, so that no title, message or name looks like another one. Except in code,
/// Hebrew and Arabic keep their marks, and a text gets our apostrophes. Everything that leaves goes through here: a page,
/// and a part that is sent alone.
pub fn harmless(html: Html) -> Html {
    let html = html.into_string();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut next_odd = next_odd_byte(bytes, 0);
    if next_odd == len && !html.contains('\'') {
        return Html::from_already_escaped(html);
    }
    let (mut out, mut copied, mut pos, mut exact) = (None::<String>, 0_usize, 0_usize, 0_usize);
    while pos < len {
        let text_end = if bytes[pos] == b'<' { pos } else { html[pos..].find('<').map_or(len, |i| pos + i) };
        if text_end > pos {
            if text_end <= next_odd {
                if exact == 0 {
                    let text = &html[pos..text_end];
                    if text.contains('\'') && has_typeset_apostrophe(text) {
                        let buf = out.get_or_insert_with(|| String::with_capacity(len));
                        buf.push_str(&html[copied..pos]);
                        typeset(text, buf);
                        copied = text_end;
                    }
                }
            } else {
                let text = &html[pos..text_end];
                let cleaned = if text.contains('\r') {
                    let lf = text.replace("\r\n", "\n");
                    if exact == 0 { prose(&lf) } else { written_out(&lf) }
                } else if exact == 0 {
                    prose(text)
                } else {
                    written_out(text)
                };
                if cleaned != text || (exact == 0 && cleaned.contains('\'') && has_typeset_apostrophe(&cleaned)) {
                    let buf = out.get_or_insert_with(|| String::with_capacity(len));
                    buf.push_str(&html[copied..pos]);
                    if exact == 0 { typeset(&cleaned, buf) } else { buf.push_str(&cleaned) }
                    copied = text_end;
                }
                next_odd = next_odd_byte(bytes, text_end);
            }
        }
        if text_end == len {
            break;
        }
        let tag_end = html[text_end + 1..].find('>').map_or(len, |i| text_end + i + 2);
        if tag_end > next_odd {
            let tag = &html[text_end..tag_end];
            if tag.contains('"')
                && let Some(rewritten) = labels(tag)
            {
                let buf = out.get_or_insert_with(|| String::with_capacity(len));
                buf.push_str(&html[copied..text_end]);
                buf.push_str(&rewritten);
                copied = tag_end;
            }
            next_odd = next_odd_byte(bytes, tag_end);
        }
        let tag_bytes = &bytes[text_end..tag_end];
        if is_exact_tag_bytes(tag_bytes) {
            exact = if tag_bytes.starts_with(b"</") { exact.saturating_sub(1) } else { exact + 1 };
        }
        pos = tag_end;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&html[copied..]);
            Html::from_already_escaped(buf)
        }
        None => Html::from_already_escaped(html),
    }
}

const READABLE: [&str; 6] = [" alt=", " aria-label=", " content=", " data-title=", " placeholder=", " title="];

/// Of what stands in a tag people only get to see or hear a few. All else is read by programs, such as an
/// address or what a form sends back, and stays as it is.
fn labels(tag: &str) -> Option<String> {
    let mut is_read = false;
    let mut out: Option<String> = None;
    let mut pos = 0;
    for (n, part) in tag.split('"').enumerate() {
        if n > 0 {
            if let Some(buf) = &mut out {
                buf.push('"');
            }
            pos += 1;
        }
        if is_read && !is_plain_ascii(part.as_bytes()) {
            let clean = prose(part);
            if clean != part {
                let buf = out.get_or_insert_with(|| {
                    let mut buf = String::with_capacity(tag.len());
                    buf.push_str(&tag[..pos]);
                    buf
                });
                buf.push_str(&clean);
            } else if let Some(buf) = &mut out {
                buf.push_str(part);
            }
        } else if let Some(buf) = &mut out {
            buf.push_str(part);
        }
        pos += part.len();
        is_read = n % 2 == 0 && READABLE.iter().any(|name| part.ends_with(name));
    }
    out
}

/// Agents write "it's", and the site "it’s".
fn typeset(text: &str, out: &mut String) {
    let mut from = 0;
    for (at, _) in text.match_indices('\'') {
        if text[..at].ends_with(char::is_alphabetic) && text[at + 1..].starts_with(char::is_alphabetic) {
            *out += &text[from..at];
            out.push('’');
            from = at + 1;
        }
    }
    *out += &text[from..];
}

/// A part before `harmless` runs on it, written straight into the surrounding page buffer.
fn part_raw<'a>(name: &'a str, html: &'a Html) -> impl ToHtml + 'a {
    html_lazy! { div class="part" id=(name) data-v=(&version(html)) { (html) } }
}

/// A part of a page that can be replaced. Its version tells whether it has to be.
pub fn part(name: &str, html: &Html) -> Html {
    harmless(part_raw(name, html).to_html())
}

/// Cap on the thread-local scratch buffer used to hash `maud::Html` without allocating per call.
const VERSION_SCRATCH_MAX: usize = 2 << 20;

thread_local! {
    static VERSION_SCRATCH: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn version(html: &Html) -> String {
    VERSION_SCRATCH.with(|cell| {
        let buf = cell.try_borrow_mut().ok().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default();
        let s = html.to_html_with_buffer(buf).into_string();
        let out = Hash::of(s.as_bytes()).to_string()[..12].into();
        if s.capacity() <= VERSION_SCRATCH_MAX
            && let Ok(mut b) = cell.try_borrow_mut()
        {
            *b = s;
        }
        out
    })
}

/// Something by itself, a character for example: large, and what there is to say about it.
pub fn alone(figure: &Html, title: &Html, lead: &str) -> Html {
    html! { section class="quiet" { (figure) (title) @if !lead.is_empty() { p class="lead" { (lead) } } } }
}

/// "1,234".
pub fn count(n: usize) -> String {
    let digits = n.to_string();
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|group| std::str::from_utf8(group).unwrap_or_default()).collect();
    groups.join(",")
}

/// "+1,234 −56", in their colours. A sign says it too.
pub fn lines(added: i64, removed: i64) -> Html {
    let count = |n: i64| count(usize::try_from(n).unwrap_or_default());
    html! {
        span class="lines" {
            @if added > 0 { span class="added" { "+" (count(added)) } }
            @if added > 0 && removed > 0 { " " }
            @if removed > 0 { span class="removed" { "−" (count(removed)) } }
        }
    }
}

/// "1 change", "1,234 changes".
pub fn many(n: usize, thing: &str) -> String {
    format!("{} {thing}{}", count(n), if n == 1 { "" } else { "s" })
}

/// "today", "yesterday", "3 days ago".
pub fn day(at: Millis) -> String {
    let day = |at| time::day(at, time::zone(at));
    match day(now()) - day(at) {
        ..1 => "today".into(),
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

/// When something was. The script says how long ago that is, wherever on earth it is read.
pub fn time(at: Millis) -> Html {
    let (hours, minutes) = clock(at);
    let day = day(at);
    html! { time data-at=(at) { @if day == "today" { (format!("{hours}:{minutes:02}")) } @else { (day) } } }
}

/// The same in a column, where the script says "4 min".
pub fn short(at: Millis) -> Html {
    Html::from_already_escaped(time(at).into_string().replacen("<time", "<time class=\"short\"", 1))
}
