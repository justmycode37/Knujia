//! A project's own words: Markdown becomes a page.
//!
//! Strangers write it. So nothing of theirs is ever HTML here: every tag and every address is made in this
//! file, and it takes as long as the text is.

use knujia_hub::view::about::{Document, is_document, picture};
use maud::{Html, html};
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
    let mut page = Drawing { base, path, ..Drawing::default() };
    page.read(text);
    html! { @if !page.title && !title.is_empty() { h1 { (title) } } (Html::from_already_escaped(page.out)) }
}

/// A message, where a line is a line, and nothing is a headline. Whatever stands in `said`, such as
/// "@ben" or "land.rs:12", is shown as what stands beside it, but only one of the same words: the number says which, from
/// 0 on. In code nobody is addressed.
///
/// Agents read the text itself, so it must not tell them anything that no person sees. Markdown has many
/// ways to leave something out. If one letter or digit isn't drawn, or in another order, the whole message
/// stands there as it was written.
pub fn words(base: &str, text: &str, said: &[(String, usize, Html)]) -> Html {
    let new = || Drawing { base, said: Some(said), ..Drawing::default() };
    let mut page = new();
    page.read(text);
    if !letters(&page.seen).eq(letters(text)) {
        page = new();
        page.begin("<p class=\"written\">", "</p>");
        page.words(text, false);
        page.end();
    }
    Html::from_already_escaped(page.out)
}

fn letters(text: &str) -> impl Iterator<Item = char> {
    text.chars().filter(|c| c.is_alphanumeric())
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

#[derive(Default)]
struct Drawing<'a> {
    base: &'a str,
    path: &'a str,
    out: String,
    open: Vec<Open>,
    alt: Option<Alt>,
    /// HTML that isn't over yet, or something that nobody reads.
    raw: Option<String>,
    /// This is a message, and these are the words in it that mean somebody or something.
    said: Option<&'a [(String, usize, Html)]>,
    /// How often each was there already. A thousand times the same face is a page of megabytes.
    times: HashMap<String, usize>,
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
    /// Up to where there are words, and not only pictures.
    wrote: usize,
}

impl Drawing<'_> {
    fn read(&mut self, text: &str) {
        let options = if self.said.is_some() { OPTIONS } else { OPTIONS | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS };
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
                        if self.said.is_some() {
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
            Event::Html(text) | Event::InlineHtml(text) if self.said.is_some() => {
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
            Event::Text(text) if self.open.last().is_some_and(|open| open.close == "</code></pre>") => self.plain(&text),
            Event::Text(text) => self.words(&text, false),
            Event::Code(text) => {
                self.begin("<code>", "</code>");
                self.words(&text, true);
                self.end();
            }
            Event::SoftBreak if self.said.is_some() => self.out.push_str("<br>"),
            Event::SoftBreak => self.out.push('\n'),
            Event::HardBreak => self.out.push_str("<br>"),
            Event::Rule => self.out.push_str("<hr>"),
            Event::TaskListMarker(done) => {
                self.out.push_str(if done { "☑ " } else { "☐ " });
                self.seen.push_str(written);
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
                if let CodeBlockKind::Fenced(language) = kind && self.said.is_some() && !language.is_empty() {
                    self.aside(&format!("{language}\n"));
                }
            }
            Tag::HtmlBlock if self.said.is_some() => self.begin("<p>", "</p>"),
            Tag::HtmlBlock | Tag::MetadataBlock(_) => self.raw = Some(String::new()),
            Tag::List(Some(first)) => self.begin(&format!("<ol start=\"{first}\">"), "</ol>"),
            Tag::List(None) => self.begin("<ul>", "</ul>"),
            Tag::Item => match number(written).filter(|_| self.said.is_some() && self.open.len() < DEEP) {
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
                self.leads = (self.said.is_some() && !is_bare).then(|| format!("{dest_url} {title}").trim().to_string());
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
        self.open.push(Open { at, inside: self.out.len(), close: if is_deep { "" } else { close } });
    }

    fn end(&mut self) {
        let Some(Open { at, inside, close, .. }) = self.open.pop() else { return };
        // A picture from elsewhere isn't shown, and then nothing is left of the link or the line it was in.
        if ["</p>", "</a>"].contains(&close) && self.out[inside..].trim().is_empty() {
            return self.out.truncate(at);
        }
        if close == "</p>" && self.wrote <= inside {
            self.out.insert_str(at + 2, " class=\"shown\"");
        }
        self.out.push_str(close);
    }

    fn begin_heading(&mut self, level: HeadingLevel) {
        let (open, close) = match level {
            _ if self.said.is_some() => ("<p><b>", "</b></p>"),
            HeadingLevel::H1 if !self.title => ("<h1>", "</h1>"),
            HeadingLevel::H1 | HeadingLevel::H2 => ("<h2>", "</h2>"),
            _ => ("<h3>", "</h3>"),
        };
        self.title |= close == "</h1>";
        self.heading.clear();
        self.begin(open, close);
    }

    /// A heading has a name that links in the text lead to, as on GitHub. It never is one of ours.
    fn end_heading(&mut self) {
        let Some(heading) = self.open.last() else { return };
        let (at, is_deep) = (heading.at, heading.close.is_empty());
        self.end();
        let mut name = slug(&std::mem::take(&mut self.heading));
        if !is_deep && !name.is_empty() && self.said.is_none() {
            let times = self.names.entry(name.clone()).or_default();
            if *times > 0 {
                name = format!("{name}-{times}");
            }
            *times += 1;
            self.out.insert_str(at + 3, &format!(" id=\"to-{name}\""));
        }
    }

    fn words(&mut self, text: &str, is_code: bool) {
        // A link in a link leads nowhere.
        let said = self.said.filter(|_| self.open.iter().all(|open| open.close != "</a>")).unwrap_or_default();
        let is_word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
        let (mut from, mut before) = (0, ' ');
        for (at, c) in text.char_indices().filter(|_| !said.is_empty()) {
            if at >= from && !is_word(before) && !"@/.".contains(before) {
                let means = |written: &str| !(is_code && c == '@') && text[at..].strip_prefix(written).is_some_and(|rest| !rest.starts_with(is_word));
                if let Some((written, ..)) = said.iter().filter(|(written, ..)| means(written)).max_by_key(|(written, ..)| written.len()) {
                    self.plain(&text[from..at]);
                    self.seen.push_str(written);
                    let times = self.times.entry(written.clone()).or_default();
                    let this = said.iter().find(|(same, which, _)| same == written && which == times).map(|(.., shown)| shown.clone());
                    *times += 1;
                    let shown = this.unwrap_or_else(|| if c == '@' { html! { b { (written) } } } else { html! { (written) } });
                    self.out.push_str(&shown.into_string());
                    self.wrote = self.out.len();
                    from = at + written.len();
                }
            }
            before = c;
        }
        self.plain(&text[from..]);
    }

    fn plain(&mut self, text: &str) {
        self.heading.push_str(text);
        if self.said.is_some() {
            self.seen.push_str(text);
            // Letters of Unicode that agents read and no font draws.
            let drawn: String = text.chars().map(|c| if ('\u{e0020}'..='\u{e007e}').contains(&c) { char::from(c as u8) } else { c }).collect();
            self.out.push_str(&html! { (drawn) }.into_string());
        } else {
            self.out.push_str(&html! { (text) }.into_string());
        }
        if !text.trim().is_empty() {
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
