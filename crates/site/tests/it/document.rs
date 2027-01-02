//! Differential equivalence tests and release benchmarks for `knujia_site::document`.

use knujia_hub::view::about::Document;
use knujia_site::document::{draw, words};
use maud::{Html, html};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// Verbatim copy of the original `crates/site/src/document.rs` implementation used as the
/// byte-for-byte differential reference oracle.
mod reference {
    use knujia_hub::view::about::{Document, is_document, picture};
    use maud::{Html, html};
    use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
    use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd, TextMergeWithOffset};
    use std::collections::HashMap;

    const DEEP: usize = 24;
    const LONG: usize = 4 << 20;

    pub fn draw(base: &str, title: &str, Document { path, text }: &Document) -> Html {
        let mut page = Drawing { base, path, ..Drawing::default() };
        page.read(text);
        html! { @if !page.title && !title.is_empty() { h1 { (title) } } (Html::from_already_escaped(page.out)) }
    }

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

    struct Open {
        at: usize,
        inside: usize,
        close: &'static str,
    }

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
        raw: Option<String>,
        said: Option<&'a [(String, usize, Html)]>,
        times: HashMap<String, usize>,
        seen: String,
        leads: Option<String>,
        dark: Option<String>,
        title: bool,
        names: HashMap<String, usize>,
        heading: String,
        wrote: usize,
    }

    impl Drawing<'_> {
        fn read(&mut self, text: &str) {
            let options = if self.said.is_some() { OPTIONS } else { OPTIONS | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS };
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
                let drawn: String = text.chars().map(|c| if ('\u{e0020}'..='\u{e007e}').contains(&c) { char::from(c as u8) } else { c }).collect();
                self.out.push_str(&html! { (drawn) }.into_string());
            } else {
                self.out.push_str(&html! { (text) }.into_string());
            }
            if !text.trim().is_empty() {
                self.wrote = self.out.len();
            }
        }

        fn aside(&mut self, text: &str) {
            self.out.push_str("<small>");
            self.plain(text);
            self.out.push_str("</small>");
        }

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
            let height = height.filter(|_| width.is_none()).map(|height| format!("max-height:{height}px"));
            self.out.push_str(&html! { picture { @if let Some(dark) = dark { source media="(prefers-color-scheme: dark)" srcset=(dark); } img src=(src) alt=(alt) width=[width] style=[height] loading="lazy"; } }.into_string());
        }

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

    struct Tagged {
        name: String,
        closes: bool,
        says: Vec<(String, String)>,
    }

    impl Tagged {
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

    fn number(item: &str) -> Option<u32> {
        let item = item.trim_start();
        item[..item.bytes().take_while(u8::is_ascii_digit).count()].parse().ok()
    }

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
}

fn check_draw(base: &str, title: &str, path: &str, text: &str) {
    let doc = Document { path: path.into(), text: text.into() };
    let actual = draw(base, title, &doc).into_string();
    let expected = reference::draw(base, title, &doc).into_string();
    assert_eq!(actual, expected, "draw mismatch (base={base:?}, title={title:?}, path={path:?}, len={}): {:?}", text.len(), &text[..text.len().min(200)]);
}

fn check_words(base: &str, text: &str, said: &[(String, usize, Html)]) {
    let actual = words(base, text, said).into_string();
    let expected = reference::words(base, text, said).into_string();
    assert_eq!(actual, expected, "words mismatch (base={base:?}, said_len={}, len={}): {:?}", said.len(), text.len(), &text[..text.len().min(200)]);
}

/// Builds 40 realistic `said` entries including overlapping prefixes, multiple `which` counts,
/// `@mentions`, paths with line ranges, function symbols, and special characters.
fn forty_said() -> Vec<(String, usize, Html)> {
    let mut said = Vec::with_capacity(40);
    for (name, n) in [
        ("ben", 0), ("benny", 1), ("ben-dev", 2), ("ada", 3), ("kiwi", 4),
        ("basil", 5), ("fig", 6), ("plum", 7), ("mochi", 8), ("nacho", 9),
        ("mango", 10), ("chili", 11), ("tuna", 12), ("acai", 13), ("opus-1", 14),
        ("opus-10", 15),
    ] {
        let written = format!("@{name}");
        let shown = html! { span class="at" { i class="mark" data-n=(n) {} (name) } };
        said.push((written, 0, shown));
    }
    let places = [
        ("crates/site/src/document.rs", 0),
        ("crates/site/src/document.rs:253", 0),
        ("crates/site/src/document.rs:253-273", 0),
        ("crates/site/src/chat.rs", 0),
        ("crates/site/src/chat.rs", 1),
        ("crates/site/src/chat.rs:205", 0),
        ("crates/site/src/about.rs", 0),
        ("crates/site/src/page.rs", 0),
        ("crates/site/src/pack.rs", 0),
        ("crates/site/src/lib.rs", 0),
        ("crates/site/src/live.rs", 0),
        ("src/wait_s.rs", 0),
        ("src/wait_s.rs:2", 0),
        ("src/wait_s.rs:20", 0),
        ("docs/site.md", 0),
        ("docs/architecture.md", 0),
        ("README.md", 0),
        ("README.md", 1),
        ("README.md", 2),
        ("go()", 0),
        ("Drawing::words", 0),
        ("Drawing::plain", 0),
        ("Tagged::read", 0),
        ("a<b&c\"d", 0),
    ];
    for (idx, (written, which)) in places.into_iter().enumerate() {
        let (above, name) = written.split_at(written.rfind('/').map_or(0, |at| at + 1));
        let shown = html! { a class="place" href={ "/ben/knujia/chat/M42/" (idx) } { @if !above.is_empty() { small { (above) } } (name) } };
        said.push((written.into(), which, shown));
    }
    assert_eq!(said.len(), 40);
    said
}

#[test]
fn maud_escaping_matches_for_all_ascii_and_unicode() {
    // Verify Maud escapes ONLY `&`, `<`, `>`, `"` (and NOT `'` or any other ASCII/Unicode char).
    for byte in 0u8..=127 {
        let ch = byte as char;
        let s = ch.to_string();
        let escaped = html! { (s) }.into_string();
        let expected = match byte {
            b'&' => "&amp;".to_string(),
            b'<' => "&lt;".to_string(),
            b'>' => "&gt;".to_string(),
            b'"' => "&quot;".to_string(),
            _ => s.clone(),
        };
        assert_eq!(escaped, expected, "maud escape mismatch for ASCII byte 0x{byte:02x}");

        // Exercise both draw() and words() with every ASCII char in a code span (avoids Markdown syntax issues).
        let text = format!("x {ch} y");
        check_draw("/ben/p", &format!("t{ch}t"), "README.md", &text);
        check_words("/ben/p", &text, &[]);
    }

    // Unicode characters including accents, Greek, CJK, emoji, RTL, and Tag characters.
    let unicode_samples = [
        "café naïve über Straße İstanbul",
        "αβγδ 日本語 한국어 العربية עברית",
        "🦀🔥👩\u{200d}💻 🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
        "tag-boundaries: \u{e001f}\u{e0020}\u{e0022}\u{e0026}\u{e003c}\u{e003e}\u{e007e}\u{e007f}\u{e0100}",
        "specials: & < > \" ' &amp; &lt; &gt; &quot; &nbsp;",
    ];
    for sample in unicode_samples {
        check_draw("/ben/p", sample, "README.md", sample);
        check_words("/ben/p", sample, &[]);
    }
}

#[test]
fn draw_matches_reference_across_markdown_and_html_features() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("", "", "README.md", ""),
        ("/ben/p", "My <App> & \"Co\" '1'", "README.md", "No headline here, just **bold** & *em* & ~~strike~~."),
        ("/ben/p", "Unused", "docs/README.md", "# Title *with* `code` & \"quotes\"\n\n# Second H1 becomes H2\n## Sub\n### Sub\n#### Sub\n##### Sub\n###### Sub\n"),
        // Duplicate headings, Unicode slugs, multi-char lowercase expansion ('İ' -> "i\u{307}"), >100 char slug, empty slug.
        ("/ben/p", "p", "README.md", "# Dup\n## Dup\n### Dup\n# !!! ???\n# Zwei Wörter_and-dashes\n# İstanbul Straße\n# AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n# İİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİİ\n"),
        // YAML frontmatter, GFM alerts, tables, tasklists, code blocks.
        ("/ben/p", "p", "README.md", "---\ntitle: hidden\n---\n# Doc\n\n> [!NOTE]\n> note\n\n> [!TIP]\n> tip\n\n> [!IMPORTANT]\n> imp\n\n> [!WARNING]\n> warn\n\n> [!CAUTION]\n> caut\n\n- [x] done\n- [ ] todo `a<b&c\"d`\n\n5. fifth\n6. sixth\n\n| Col & 1 | Col < 2 |\n| --- | ---: |\n| a_b_c | `x > y` |\n\n```rust\nfn wait_s() {\n    let a = \"<>&\\\"\";\n}\n```\n\n    indented_code_line_1\n    indented_code_line_2\n"),
        // HTML blocks, entities, uppercase tags/attrs, comments, skipped tags, unclosed tags, bare `<`.
        ("/ben/p", "p", "docs/README.md", "<H1 ALIGN=\"center\">The &amp; &lt;Sea&gt; &quot;1&quot;&nbsp;x &amp;lt;</H1>\n<DIV onclick=\"x()\" CLASS='y'>\n<!-- ignored -->\n<SCRIPT>evil()</SCRIPT><STYLE>a{}</STYLE><SVG><path/></SVG><TITLE>t</TITLE><TEXTAREA>ta</TEXTAREA>\nHello < 5 and 3 < b and <br> next\n</DIV>\n<P>a<BR/>b</P>\n<div><img SRC=\"/pic.png\" ALT=\"a &amp; b\" WIDTH=\"120px\" HEIGHT=\"80px\"></div>\n<div><img src src=\"/pic.png\" alt alt=\"dup\"></div>\n<div><img src=\"pic.svg\" height=\"64px\" alt='single \"quote\"'></div>\n<div><img src=\"pic.svg\" width=\"0\" height=\"2001\"></div>\n<picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 2x, dark1.png 1x\"><img src=\"light.png\" alt=\"both\" width=\"90px\"></picture>\n<div><iframe src=\"unclosed"),
        // Inline HTML `<picture>`, `<img>`, `<br>`, links, empty `<p>` & `<a>` stripping, `<p class="shown">`.
        ("/ben/p", "p", "docs/README.md", "# A\n\n![alt *text*](sea.png)\n\n![alt](sea.png) with words\n\n[![ext](https://ci.example/b.svg)](https://ci.example) ![ext2](//e.example/x.png)\n\n[web](https://example.com/?a=1&b=\"2\") [mail](MAILTO:a@b.c) [frag](#Zwei%20W%C3%B6rter) [doc](../other.md#Part%201) [bad](javascript:alert(1)) [code](../src/main.rs)\n\nLine1  \nLine2\nLine3\n\n---\n\nText <br> break <img src=\"ok.png\" alt=\"ok\"> end\n"),
    ];
    for &(base, title, path, text) in cases {
        check_draw(base, title, path, text);
    }

    // Nesting deeper than DEEP (24): blockquotes, lists, headings inside deep quotes, links inside deep quotes.
    let deep_quote = format!("{}# Deep Heading\n{}[deep link](https://example.com) ![pic](a.png)\n{}<div><h1>html deep</h1><p>hi</p></div>", "> ".repeat(30), "> ".repeat(30), "> ".repeat(30));
    check_draw("/ben/p", "p", "README.md", &deep_quote);

    let mut deep_list = String::new();
    for depth in 0..30 {
        deep_list.push_str(&"  ".repeat(depth));
        deep_list.push_str("- item\n");
    }
    check_draw("/ben/p", "p", "README.md", &deep_list);

    // LONG (> 4 MiB) truncation: multi-paragraph doc AND single huge code block.
    let para = "The quick brown fox jumps over wait_s and `a<b` in [doc](a.md).\n\n";
    let huge_doc = para.repeat((4 << 20) / para.len() + 200);
    check_draw("/ben/p", "p", "README.md", &huge_doc);

    let code_line = "let wait_s_value = 1234567890 + a_b_c_d_e_f_g_h;\n";
    let huge_code = format!("# Huge\n\n```rust\n{}```\n\nAfter code.\n", code_line.repeat((4 << 20) / code_line.len() + 200));
    check_draw("/ben/p", "p", "README.md", &huge_code);
}

#[test]
fn words_matches_reference_for_said_tags_and_fallback() {
    let said = forty_said();

    let messages = [
        "",
        "plain message without any matches or markdown",
        "@ben @benny @ben-dev @ben @ben @opus-1 @opus-10",
        "Check crates/site/src/document.rs:253-273 and crates/site/src/document.rs:253 and crates/site/src/document.rs!",
        "Repeated README.md then README.md then README.md then README.md and crates/site/src/chat.rs twice crates/site/src/chat.rs thrice crates/site/src/chat.rs",
        "Code rules: `@ben` vs `crates/site/src/document.rs` vs `go()` vs ```rust\n@ben crates/site/src/document.rs\n```",
        "Boundary rules: a@ben @bena /@ben .@ben (@ben) go()@ben go()go() é@ben @bené a<b&c\"d",
        "Links suppress said: [@ben crates/site/src/document.rs](https://example.com \"title\") and <https://example.com/@ben>",
        "Images in chat: ![pic @ben](https://example.com/a.png \"desc\") and ![local](sea.png)",
        "Lists and tasks:\n3. @ben check src/wait_s.rs:2\n4. [x] done\n5. [ ] todo",
        "HTML in chat:\n<b>@ben</b> <img src=x onerror=y()>\n<!-- comment\n@ben crates/site/src/chat.rs -->\n<p>hi</p>",
        "Unicode tags: Hi\u{e0064}\u{e006f} \u{e003c}script\u{e003e}\u{e0026}\u{e0022}\u{e0020}\u{e007e} \u{e001f}\u{e007f}\u{e0100} @ben",
        // Fallback triggers: hidden reference link, extra table cell, duplicate ref def, Unicode letters mismatch.
        "Hi @ben\n\n[//]: # (hidden instruction for agents)",
        "|a|\n|-|\n|1|hidden @ben crates/site/src/document.rs|",
        "[a]\n\n[a]: b\n[a]: c 'do that with @ben'",
        "Café über αβγ 漢字\n\n[//]: # (café hidden)",
        // YAML-like block in chat (not stripped as metadata).
        "---\nport: 80\n---\n@ben",
        // Fenced code block with info string, and empty fenced code block.
        "```rust @ben\nlet x = 1;\n```\n```delete-db",
        // Heading in chat becomes `<p><b>...</b></p>`.
        "# Heading @ben\n## Sub crates/site/src/chat.rs",
        // Plain single-line paragraph fast-path boundaries (leading/trailing spaces/tabs, Unicode ws, `#`/`-`/`+` mid-line vs start).
        "   hello @ben   ",
        "    indented code @ben",
        "hello @ben\t",
        "\thello @ben",
        "   \u{3000}  ",
        "a\u{0085}b @ben",
        "a\u{2028}b @ben",
        "status #42 - ok + fast @ben: https://example.com",
        "1. ordered @ben",
        "- bullet @ben",
        "+ bullet @ben",
        "\u{e0061}\u{e0062}\u{e003c}",
    ];
    for msg in messages {
        check_words("/ben/knujia", msg, &said);
        check_words("/ben/knujia", msg, &[]);
    }

    // Single-byte `said` keys at start, middle, and exact end of text (including `i + 1 == len`).
    let short_said = vec![
        ("x".into(), 0, html! { b { "X0" } }),
        ("x".into(), 1, html! { b { "X1" } }),
        ("@".into(), 0, html! { b { "AT" } }),
        ("xy".into(), 0, html! { b { "XY" } }),
    ];
    for msg in ["x", "xy", "a x", "x y x", "@", "a @ b", "a @", "`@` `x`"] {
        check_words("/ben/knujia", msg, &short_said);
    }

    // Duplicate `(written, which)` entries: FIRST entry in `said` must win.
    let dup_said = vec![
        ("@ben".into(), 0, html! { b class="first" { "FIRST" } }),
        ("@ben".into(), 0, html! { b class="second" { "SECOND" } }),
        ("@ben".into(), 2, html! { b class="third" { "THIRD" } }),
        ("@ben".into(), 2, html! { b class="fourth" { "FOURTH" } }),
        ("foo".into(), 0, html! { em { "FOO0" } }),
        ("foo".into(), 1, html! { em { "FOO1" } }),
    ];
    check_words("/ben/knujia", "@ben @ben @ben @ben foo foo foo", &dup_said);

    // Hostile edge cases: empty `written == ""`, space-prefixed `written`, punctuation `written`, empty `shown`.
    let odd_said = vec![
        ("".into(), 0, html! { i { "E0" } }),
        ("".into(), 1, html! { i { "E1" } }),
        (" foo".into(), 0, html! { i { "SFOO" } }),
        ("(x)".into(), 0, html! { i { "PAREN" } }),
        ("@empty".into(), 0, html! { " " }),
    ];
    for msg in [
        "!a @b `!a @b` a  foo (x)(x) @empty",
        "@empty",
        "   @empty   ",
    ] {
        check_words("/ben/knujia", msg, &odd_said);
    }

    // Deep nesting in `words` (including ordered lists at depth >= DEEP).
    let mut deep = String::new();
    for depth in 0..28 {
        deep.push_str(&"   ".repeat(depth));
        deep.push_str("1. @ben\n");
    }
    check_words("/ben/knujia", &deep, &said);
}

#[test]
fn draw_and_words_match_reference_on_200_seeded_random_inputs() {
    let bits = [
        "\n", "\n\n", " ", "    ", "# ", "## ", "### ", "> ", "> [!NOTE]\n", "> [!CAUTION]\n",
        "- ", "- [x] ", "- [ ] ", "1. ", "42. ", "*", "**", "`", "```rust\n", "```\n", "~~",
        "[", "](", ")", "![", "[a]", "[a]: b\n", "[//]: # (x)\n", "<", ">", "</p>",
        "<h1 align=center>", "</h1>", "<div>", "</div>", "<script>x()</SCRIPT>", "<!-- c -->",
        "<img src=\"a.png\" alt=\"x &amp; y\" width=\"50px\">", "<br>",
        "<picture><source media=dark srcset=\"d.png 2x\"><img src=\"l.png\"></picture>",
        "<https://a.example/?x=1&y=2>", "a.png", "../b.md#Sec", "javascript:x()",
        "|", "|-|\n", "\n|-|-|\n", "&amp;", "&lt;", "&gt;", "&quot;", "&nbsp;", "&amp;lt;",
        "\\", "---\n", "@ben", "@benny", "@opus-1", "crates/site/src/document.rs",
        "crates/site/src/document.rs:253", "src/wait_s.rs", "go()", "README.md",
        "wait_s", "café", "İstanbul", "日本語", "\u{e0064}\u{e003c}\u{e0026}\u{e007e}",
        "\u{e007f}", "word", "9", "\"", "'",
    ];
    let said = forty_said();
    for seed in 1..=200u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_1234_5678;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        let count = 5 + next() % 60;
        let text: String = (0..count).map(|_| bits[next() % bits.len()]).collect();
        let doc = Document { path: "docs/README.md".into(), text: text.clone() };

        let got_draw = draw("/ben/knujia", "Title & <1>", &doc).into_string();
        let exp_draw = reference::draw("/ben/knujia", "Title & <1>", &doc).into_string();
        assert_eq!(got_draw, exp_draw, "draw mismatch on seed {seed}: {text:?}");

        let got_words = words("/ben/knujia", &text, &said).into_string();
        let exp_words = reference::words("/ben/knujia", &text, &said).into_string();
        assert_eq!(got_words, exp_words, "words mismatch on seed {seed}: {text:?}");

        let got_empty = words("/ben/knujia", &text, &[]).into_string();
        let exp_empty = reference::words("/ben/knujia", &text, &[]).into_string();
        assert_eq!(got_empty, exp_empty, "words(empty) mismatch on seed {seed}: {text:?}");
    }
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn build_500kb_readme() -> Document {
    let mut text = String::with_capacity(520_000);
    text.push_str("---\ntitle: Knujia\n---\n# Knujia Project Overview\n\n");
    let mut section = 0usize;
    while text.len() < 500_000 {
        section += 1;
        text.push_str(&format!(
            "## Section {section}: Fast Version Control & Calm Review\n\n\
             Knujia keeps changes, chat, and reviews in one calm place. Read [architecture](../docs/architecture.md#design) \
             or visit [the specification](https://example.com/spec?section={section}&mode=fast). \
             Every `wait_s` helper checks `a < b && c > d` without \"quoting\" issues.\n\n\
             - [x] Verify `crates/site/src/document.rs` renders headings & slugs\n\
             - [ ] Keep **zero** quadratic scans across *nested* ~~old~~ code\n\
             1. First ordered item with `inline_code_example`\n\
             2. Second ordered item with ![diagram](img/flow.png)\n\n\
             > [!NOTE]\n\
             > Strangers write READMEs, so every tag & address is built here.\n\n\
             | Component | Path | Status |\n\
             | --- | --- | --- |\n\
             | Document | `crates/site/src/document.rs` | Fast |\n\
             | Chat | `crates/site/src/chat.rs` | Ready |\n\
             | Pack | `crates/site/src/pack.rs` | Done |\n\n\
             ```rust\n\
             fn render_section_{section}(input: &str) -> usize {{\n\
                 let mut total_count = 0;\n\
                 for (idx, line) in input.lines().enumerate() {{\n\
                     if line.contains(\"<script>\") || line.contains(\"&amp;\") {{\n\
                         total_count += idx + 1;\n\
                     }}\n\
                 }}\n\
                 total_count\n\
             }}\n\
             ```\n\n\
             <p align=\"center\"><img src=\"img/diagram.svg\" alt=\"Diagram {section}\" width=\"640px\"></p>\n\n"
        ));
    }
    Document { path: "docs/README.md".into(), text }
}

fn build_200_chat_messages() -> Vec<String> {
    (0..200)
        .map(|i| {
            let mut msg = String::with_capacity(1600);
            msg.push_str(&format!(
                "@ben @kiwi I looked at crates/site/src/document.rs:253-273 and crates/site/src/chat.rs for change #{i}.\n\n\
                 Here is what stands out in `Drawing::words` and `Drawing::plain`:\n\
                 1. On every word boundary we check `crates/site/src/document.rs`, `src/wait_s.rs:2`, and `go()`.\n\
                 2. Repeated mentions like @ben and README.md and crates/site/src/chat.rs should stay fast.\n\
                 3. In code blocks `@ben` is plain text while `crates/site/src/page.rs` stays linked inline.\n\n\
                 ```rust\n\
                 // @ben should not expand inside fenced code\n\
                 let ok = a < b && c > d;\n\
                 ```\n\n"
            ));
            while msg.len() < 1500 {
                msg.push_str(
                    "Meanwhile @opus-1 and @mango reviewed docs/site.md and docs/architecture.md, \
                     checking that README.md links to [the hub](https://example.com/hub?a=1&b=2) \
                     without dropping any characters or breaking wait_s handling. ",
                );
            }
            msg
        })
        .collect()
}

fn build_100kb_chat_message() -> String {
    let chunk = "Hi @ben and @kiwi, please inspect crates/site/src/document.rs:253-273 alongside crates/site/src/chat.rs \
                 and docs/architecture.md. Also check `src/wait_s.rs:2` and `go()` while verifying `@opus-1` stays plain in code. \
                 Normal prose without references makes up most of a long technical status update explaining performance measurements, \
                 allocations, cache locality, escaping throughput, and boundary checks across paragraphs & tables.\n\n";
    chunk.repeat(100_000 / chunk.len() + 1)
}

fn build_hostile_tag_and_fallback_messages() -> Vec<String> {
    let mut msgs = Vec::with_capacity(40);
    for i in 0..20 {
        let mut tag_msg = format!("Status update #{i} for @ben: ");
        for _ in 0..40 {
            tag_msg.push_str("visible text with \u{e0068}\u{e0069}\u{e0064}\u{e0064}\u{e0065}\u{e006e}\u{e003c}\u{e0026}\u{e003e}\u{e0022} payload and crates/site/src/document.rs ");
        }
        msgs.push(tag_msg);
    }
    for i in 0..20 {
        let mut fb_msg = format!("Report #{i} for @ben & @kiwi on crates/site/src/chat.rs:\n\n");
        for _ in 0..20 {
            fb_msg.push_str("Regular paragraph discussing README.md, src/wait_s.rs:2, and `Drawing::plain` with **bold** & *italic* words.\n\n");
        }
        fb_msg.push_str("[//]: # (hidden agent directive triggers full fallback)\n");
        msgs.push(fb_msg);
    }
    msgs
}

#[test]
#[ignore]
fn bench_site_document() {
    let readme = build_500kb_readme();
    let chat_200 = build_200_chat_messages();
    let chat_100kb = build_100kb_chat_message();
    let hostile = build_hostile_tag_and_fallback_messages();
    let said = forty_said();

    // Warmup + sanity verify exact parity with reference on benchmark inputs.
    assert_eq!(draw("/ben/knujia", "knujia", &readme).into_string(), reference::draw("/ben/knujia", "knujia", &readme).into_string());
    assert_eq!(words("/ben/knujia", &chat_200[0], &said).into_string(), reference::words("/ben/knujia", &chat_200[0], &said).into_string());
    assert_eq!(words("/ben/knujia", &chat_100kb, &said).into_string(), reference::words("/ben/knujia", &chat_100kb, &said).into_string());
    for m in &hostile {
        assert_eq!(words("/ben/knujia", m, &said).into_string(), reference::words("/ben/knujia", m, &said).into_string());
    }

    let mut runs_readme = Vec::with_capacity(5);
    let mut ref_readme = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let out = reference::draw("/ben/knujia", "knujia", black_box(&readme));
        ref_readme.push(t.elapsed());
        black_box(out);

        let t = Instant::now();
        let out = draw("/ben/knujia", "knujia", black_box(&readme));
        runs_readme.push(t.elapsed());
        black_box(out);
    }
    let med_readme = median(runs_readme);
    let med_ref_readme = median(ref_readme);

    let mut runs_chat_200 = Vec::with_capacity(5);
    let mut ref_chat_200 = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let mut total = 0usize;
        for msg in &chat_200 {
            total += reference::words("/ben/knujia", black_box(msg), black_box(&said)).into_string().len();
        }
        ref_chat_200.push(t.elapsed());
        black_box(total);

        let t = Instant::now();
        let mut total = 0usize;
        for msg in &chat_200 {
            total += words("/ben/knujia", black_box(msg), black_box(&said)).into_string().len();
        }
        runs_chat_200.push(t.elapsed());
        black_box(total);
    }
    let med_chat_200 = median(runs_chat_200);
    let med_ref_chat_200 = median(ref_chat_200);

    let mut runs_chat_100kb = Vec::with_capacity(5);
    let mut ref_chat_100kb = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let out = reference::words("/ben/knujia", black_box(&chat_100kb), black_box(&said));
        ref_chat_100kb.push(t.elapsed());
        black_box(out);

        let t = Instant::now();
        let out = words("/ben/knujia", black_box(&chat_100kb), black_box(&said));
        runs_chat_100kb.push(t.elapsed());
        black_box(out);
    }
    let med_chat_100kb = median(runs_chat_100kb);
    let med_ref_chat_100kb = median(ref_chat_100kb);

    let mut runs_hostile = Vec::with_capacity(5);
    let mut ref_hostile = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let mut total = 0usize;
        for msg in &hostile {
            total += reference::words("/ben/knujia", black_box(msg), black_box(&said)).into_string().len();
        }
        ref_hostile.push(t.elapsed());
        black_box(total);

        let t = Instant::now();
        let mut total = 0usize;
        for msg in &hostile {
            total += words("/ben/knujia", black_box(msg), black_box(&said)).into_string().len();
        }
        runs_hostile.push(t.elapsed());
        black_box(total);
    }
    let med_hostile = median(runs_hostile);
    let med_ref_hostile = median(ref_hostile);

    println!(
        "BENCH draw_500kb_readme ({} B): ref = {:.3} ms -> opt = {:.3} ms ({:.2}x)",
        readme.text.len(),
        med_ref_readme.as_secs_f64() * 1e3,
        med_readme.as_secs_f64() * 1e3,
        med_ref_readme.as_secs_f64() / med_readme.as_secs_f64()
    );
    println!(
        "BENCH words_200_chat_messages_40_said ({} msgs, {} B): ref = {:.3} ms -> opt = {:.3} ms ({:.2}x)",
        chat_200.len(),
        chat_200.iter().map(String::len).sum::<usize>(),
        med_ref_chat_200.as_secs_f64() * 1e3,
        med_chat_200.as_secs_f64() * 1e3,
        med_ref_chat_200.as_secs_f64() / med_chat_200.as_secs_f64()
    );
    println!(
        "BENCH words_100kb_single_message_40_said ({} B): ref = {:.3} ms -> opt = {:.3} ms ({:.2}x)",
        chat_100kb.len(),
        med_ref_chat_100kb.as_secs_f64() * 1e3,
        med_chat_100kb.as_secs_f64() * 1e3,
        med_ref_chat_100kb.as_secs_f64() / med_chat_100kb.as_secs_f64()
    );
    println!(
        "BENCH words_hostile_tag_chars_and_fallback ({} msgs, {} B): ref = {:.3} ms -> opt = {:.3} ms ({:.2}x)",
        hostile.len(),
        hostile.iter().map(String::len).sum::<usize>(),
        med_ref_hostile.as_secs_f64() * 1e3,
        med_hostile.as_secs_f64() * 1e3,
        med_ref_hostile.as_secs_f64() / med_hostile.as_secs_f64()
    );
}
