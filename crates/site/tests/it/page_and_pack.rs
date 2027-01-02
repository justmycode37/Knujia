//! Equivalence tests, HTTP compression/asset tests, and release benchmarks for `page`, `pack`, and `assets`.

use super::story::{Story, ben};
use super::{Site, read};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::middleware;
use axum::routing::get;
use knujia_core::Hash;
use knujia_core::reply::{prose, written_out};
use knujia_hub::Hub;
use knujia_hub::people::Place as Found;
use knujia_hub::show::Visit;
use knujia_site::assets::{ICON, asset};
use knujia_site::code;
use knujia_site::pack;
use knujia_site::page::{self, At, Page, Says};
use maud::{DOCTYPE, Html, html};
use std::hint::black_box;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// Original verbatim `page::harmless` implementation used as the byte-for-byte reference oracle.
fn reference_harmless(html: Html) -> Html {
    let html = html.into_string();
    let (mut out, mut rest, mut exact) = (String::with_capacity(html.len()), &*html, 0_usize);
    while !rest.is_empty() {
        let (text, after) = rest.split_at(rest.find('<').unwrap_or(rest.len()));
        let text = text.replace("\r\n", "\n");
        if exact == 0 {
            reference_typeset(&prose(&text), &mut out);
        } else {
            out += &written_out(&text);
        }
        let (tag, after) = after.split_at(after.find('>').map_or(after.len(), |at| at + 1));
        reference_labels(tag, &mut out);
        let name = tag.trim_start_matches(['<', '/']).split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
        if ["code", "pre", "textarea"].contains(&name) {
            exact = if tag.starts_with("</") { exact.saturating_sub(1) } else { exact + 1 };
        }
        rest = after;
    }
    Html::from_already_escaped(out)
}

fn reference_labels(tag: &str, out: &mut String) {
    let mut is_read = false;
    for (n, part) in tag.split('"').enumerate() {
        if n > 0 {
            out.push('"');
        }
        if is_read {
            *out += &prose(part);
        } else {
            *out += part;
        }
        is_read = n % 2 == 0 && [" alt=", " aria-label=", " content=", " data-title=", " placeholder=", " title="].iter().any(|name| part.ends_with(name));
    }
}

fn reference_typeset(text: &str, out: &mut String) {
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

fn reference_version(html: &Html) -> String {
    Hash::of(html.clone().into_string().as_bytes()).to_string()[..12].into()
}

fn reference_part(name: &str, html: &Html) -> Html {
    reference_harmless(html! { div class="part" id=(name) data-v=(&reference_version(html)) { (html) } })
}

/// Original double-pass `page::frame` oracle (calling `reference_part` inside `reference_harmless`).
fn reference_frame(page: &Page, at: &At) -> Html {
    let own = |kind: &str| page.own.iter().filter_map(|name| asset(&format!("{name}.{kind}"))).collect::<Vec<_>>();
    let base = at.project.map(page::home).unwrap_or_default();
    let places: &[(&str, &str)] = match (at.project, at.who) {
        (Some(_), _) => &[("", "Today"), ("chat", "Chat"), ("team", "Team"), ("about", "About")],
        (None, Some(_)) => &[],
        (None, None) => &[("", "Projects"), ("explore", "Explore")],
    };
    let here = |place| (at.project.is_none() && at.place == Some(place)).then_some("page");
    let icon = |line: &str| html! { svg viewBox="0 0 24 24" aria-hidden="true" { path d=(line) {} } };
    const HOUSE: &str = "M4 11.5l6.6-6.4a2 2 0 0 1 2.8 0l6.6 6.4M6 10v7.5a2.5 2.5 0 0 0 2.5 2.5h7a2.5 2.5 0 0 0 2.5-2.5v-7.5";
    const FOLDER: &str = "M3.5 7.5a2.5 2.5 0 0 1 2.5-2.5h3l2.5 3h6.5a2.5 2.5 0 0 1 2.5 2.5v6a2.5 2.5 0 0 1-2.5 2.5h-12a2.5 2.5 0 0 1-2.5-2.5z";
    const BELL: &str = "M6 10.5a6 6 0 0 1 12 0c0 3.5 .8 5 2 6.5h-16c1.2-1.5 2-3 2-6.5zM10 20.3h4";
    const LENS: &str = "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13zM15.3 15.3l4.7 4.7";
    const MOON: &str = "M20 14.2a8.2 8.2 0 1 1-10.2-10.2a6.6 6.6 0 0 0 10.2 10.2z";
    const SUN: &str = "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8zM12 2.8v1.4M12 19.8v1.4M2.8 12h1.4M19.8 12h1.4M5.5 5.5l1 1M17.5 17.5l1 1M18.5 5.5l-1 1M6.5 17.5l-1 1";
    const SLIDERS: &str = "M3.5 8h7M16.5 8h4M13.5 5a3 3 0 1 0 0 6a3 3 0 1 0 0-6zM3.5 16h4M13.5 16h7M10.5 13a3 3 0 1 0 0 6a3 3 0 1 0 0-6z";
    reference_harmless(html! {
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
                @for file in ["site.js", "marks.js"].iter().filter_map(|name| asset(name)).chain(own("js")) { script src=(file) defer {} }
            }
            body class=[at.who.map(|_| "sided")] data-live=[&at.live] {
                a class="skip" href="#main" { "Skip to the page" }
                @if let Some((to, word)) = &at.up { a class="up glass" href=(to) aria-label={ "Back to " (word) } { span { (word) } } }
                @else if let Some(project) = at.project { a class="name" href=(base) { (project.name) } }
                @if let Some(who) = at.who {
                    nav class="side" aria-label="Knujia" {
                        a href="/" aria-current=[here("")] { (icon(HOUSE)) span { "Home" } }
                        a href="/projects" aria-current=[here("projects")] { (icon(FOLDER)) span { "Projects" } }
                        a href="/explore" aria-current=[here("explore")] { (icon(LENS)) span { "Explore" } }
                        a href="/notifications" aria-current=[here("notifications")] { (icon(BELL)) (reference_part("bell", &page::bell(at.has_words))) span { "Notifications" } }
                        button class="mode" type="button" { i class="to-dark" { (icon(MOON)) span { "Dark" } } i class="to-light" { (icon(SUN)) span { "Light" } } }
                        a href="/account" aria-current=[here("account")] { (icon(SLIDERS)) span { "Settings" } }
                    }
                    @if at.place != Some("you") { a class="you" href={ "/" (who) } aria-label={ (who) ", your page" } { (knujia_site::people::me(who, "", None)) } }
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
                @if at.is_asked && at.place != Some("account") { p class="asked" { a class="glass" href="/account" { "Your account has a new passkey. Was that you?" } } }
                main id="main" class=(page.class) {
                    @for (name, html) in &page.parts { (reference_part(name, html)) }
                }
                @if let Some(foot) = &page.foot { (foot) }
            }
        }
    })
}

fn check_harmless(raw: &str) {
    let actual = page::harmless(Html::from_already_escaped(raw.to_string())).into_string();
    let expected = reference_harmless(Html::from_already_escaped(raw.to_string())).into_string();
    assert_eq!(actual, expected, "harmless mismatch on input: {raw:?}");
    let again = page::harmless(Html::from_already_escaped(actual.clone())).into_string();
    assert_eq!(again, actual, "harmless not idempotent on input: {raw:?}");
}

#[test]
fn harmless_matches_reference_for_all_ascii_bytes_and_crlf() {
    check_harmless("");
    check_harmless("plain text without any tags");
    check_harmless("it's plain text without tags");
    check_harmless("<p>unclosed tag without angle");
    check_harmless("<img alt=\"unclosed\x07tag");

    // Exhaustively test every single ASCII byte 0x00..=0x7f in prose, code, pre, textarea, and attributes.
    for byte in 0u8..=0x7f {
        let ch = byte as char;
        if ch == '<' || ch == '>' {
            continue;
        }
        check_harmless(&format!("<p>a{ch}b</p>"));
        check_harmless(&format!("<p>it{ch}s</p>"));
        check_harmless(&format!("<code>a{ch}b</code>"));
        check_harmless(&format!("<pre>a{ch}b</pre>"));
        check_harmless(&format!("<textarea>a{ch}b</textarea>"));
        if ch != '"' {
            for attr in ["alt", "aria-label", "content", "data-title", "placeholder", "title", "href", "class", "value", "data-v"] {
                check_harmless(&format!("<a {attr}=\"x{ch}y\">z</a>"));
            }
        }
    }

    // CRLF, lone CR, mixed endings, and tag-adjacent CR/LF.
    for sample in [
        "<p>a\r\nb\r\nc</p>",
        "<p>a\rb\r\nc\n\rd\r\r\ne</p>",
        "<pre><code>line 1\r\nline 2\rline 3\n</code></pre>",
        "<p>it's\r\nhere</p><p>\r</p>",
        "<a title=\"a\r\nb\" href=\"c\r\nd\">x\r\n</a>",
    ] {
        check_harmless(sample);
    }
}

#[test]
fn harmless_matches_reference_for_unicode_bidi_marks_emoji_and_apostrophes() {
    let tricky = [
        '\u{85}', '\u{9b}', '\u{ad}', '\u{34f}', '\u{61c}', '\u{115f}', '\u{1160}', '\u{180b}', '\u{180e}',
        '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}',
        '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
        '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        '\u{2800}', '\u{3164}', '\u{fe00}', '\u{fe0f}', '\u{feff}', '\u{ffa0}', '\u{e0061}',
    ];
    for c in tricky {
        check_harmless(&format!("<p>is{c}admin and it's fine</p>"));
        check_harmless(&format!("<code>is{c}admin and it's code</code>"));
        check_harmless(&format!("<a title=\"is{c}admin\" href=\"/is{c}admin\">x</a>"));
    }

    let england = "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}";
    for sample in [
        "<p>קראו README.md\u{200f} ואת C++\u{200e}, \u{61c}نعم</p>",
        "<pre><code>קראו README.md\u{200f} ואת C++\u{200e}, \u{61c}نعم</code></pre>",
        "<p>C++\u{200e} טוב, <code>is\u{200e}admin</code>, d'accord?</p>",
        &format!("<p>{england} ❤\u{fe0f} 👩\u{200d}💻 1\u{fe0f}\u{20e3} می\u{200c}خواهم 葛\u{e0100}</p>"),
        &format!("<code>{england}\u{e0061} 1\u{fe0f}\u{20e3} a1\u{fe0f} ❤\u{fe0f}\u{fe01}</code>"),
        "<p>it's don't d'accord A'B'C 'quoted' a' b a 'b 1'2 é'è 'a' ''</p>",
        "<p>it's\u{200b}here and\r\ndon't\u{202e}panic</p>",
    ] {
        check_harmless(sample);
    }
}

#[test]
fn harmless_matches_reference_for_nested_exact_tags_and_labels() {
    for sample in [
        "<pre><code>it's <i class=\"w\">fn</i> it's</code> still it's</pre><p>now it's</p>",
        "<code><code>it's</code> still it's</code> now it's",
        "</code><p>it's after stray close</p>",
        "<codegen>it's</codegen><prefix>it's</prefix><textarea2>it's</textarea2>",
        "<codeé>it's</codeé><p>after</p>",
        "<pre tabindex=\"0\"><code>it's</code></pre><textarea name=\"t\" placeholder=\"it's\u{202e}ok\">it's\u{200e}raw</textarea><p>it's</p>",
        "<//code>it's",
        "<img src=\"/café/a\u{200b}.png\" alt=\"a\u{200b}b\" data-title=\"c\u{202e}d\" title=\"plain\" aria-label=\"e\u{200f}f\" content=\"g\u{200b}h\" placeholder=\"i\u{200b}j\" data-other=\"k\u{200b}l\">",
        "<a href=\"/über\" title=\"Back\">it's</a>",
        "<a href=\"/plain\" title=\"x\u{200b}y\" class=\"z\">ok</a>",
        "<div data-k=\"a\\\" title=\\\"b\u{200b}c\">ok</div>",
        "<meta name=\"description\" content=\"don't\u{202e}hide\">",
    ] {
        check_harmless(sample);
    }
}

#[test]
fn harmless_matches_reference_on_random_inputs() {
    // Deterministic xorshift64 with explicit seed reported on failure.
    const SEED: u64 = 0x517e_cafe_2027_0102;
    let mut state = SEED;
    let mut next = || -> usize {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    let tokens = [
        "hello ", "world", "it's ", "don't", "'x'", "é'è", "\r\n", "\r", "\n", "\t", "\x00", "\x1b", "\x7f",
        "\u{200b}", "\u{200e}", "\u{200f}", "\u{202e}", "\u{61c}", "❤\u{fe0f}", "👩\u{200d}💻", "café",
        "<code>", "</code>", "<pre>", "</pre>", "<textarea>", "</textarea>",
        "<i class=\"w\">", "</i>", "<span id=\"L1\" data-n=\"1\">", "</span>",
        "<codegen>", "</codegen>", "<prefix>", "<//code>",
        "<a href=\"/a\u{200b}b\" title=\"x\u{202e}y\">", "<img alt=\"p\u{200b}q\" src=\"/s\">",
        "<input placeholder=\"r\u{200f}s\" value=\"v\u{200b}w\">",
        "<p>", "</p>", "<div data-title=\"d\x07e\">", "</div>",
    ];
    for case in 0..300 {
        let len = next() % 40;
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(tokens[next() % tokens.len()]);
        }
        let actual = page::harmless(Html::from_already_escaped(s.clone())).into_string();
        let expected = reference_harmless(Html::from_already_escaped(s.clone())).into_string();
        assert_eq!(actual, expected, "seed={SEED:#x} case={case} input={s:?}");
        let again = page::harmless(Html::from_already_escaped(actual.clone())).into_string();
        assert_eq!(again, actual, "seed={SEED:#x} case={case} not idempotent on {s:?}");
    }
}

#[test]
fn frame_matches_reference_byte_for_byte_on_code_and_prose_pages() {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    hub.people.home("ben").unwrap();
    hub.begin("ben", "knujia").unwrap();
    let project = hub.people.find("knujia", Some("ben")).unwrap();
    let page = Page {
        title: "It's a test\u{202e} · knujia".into(),
        class: "wide",
        own: &["code", "document", "chat"],
        parts: vec![
            (
                "code",
                html! {
                    aside { b { "It's a reason\u{200e} with \u{202e}bidi\r\n" } }
                    pre { code {
                        span id="L1" data-n="1" { i class="w" { "fn" } " " i class="n" { "go" } "() { // it's \u{200e}ok\r\n" "\n" }
                    } }
                },
            ),
            (
                "talk",
                html! {
                    p title="don't\u{202e}hide" { "Don't wait, `code` -> " code { "it's" } " and Hebrew \u{200f}ok." }
                },
            ),
        ],
        foot: Some(html! { form { textarea placeholder="Ask\u{200b}here" { "it's raw" } } }),
    };
    let cases = [
        At {
            who: Some("ben"),
            is_asked: true,
            has_words: true,
            project: Some(&project),
            place: Some(""),
            up: Some(("/ben/knujia/src/".into(), "src/".into())),
            live: Some("/ben/knujia/live?place=&since=0".into()),
            says: Some(Says {
                title: "ben/knujia".into(),
                text: "It's fast\u{202e}!".into(),
                picture: "https://hub.example/knujia.png".into(),
            }),
        },
        At {
            who: None,
            is_asked: false,
            has_words: false,
            project: None,
            place: Some("explore"),
            up: None,
            live: None,
            says: None,
        },
        At {
            who: Some("ben"),
            is_asked: false,
            has_words: false,
            project: Some(&project),
            place: Some("you"),
            up: None,
            live: None,
            says: None,
        },
    ];
    for (idx, at) in cases.iter().enumerate() {
        let actual = page::frame(&page, at).into_string();
        let expected = reference_frame(&page, at).into_string();
        assert_eq!(actual, expected, "frame mismatch on case {idx}");
    }
    // Standalone `part` (used by SSE live streams) must also match `reference_part` byte-for-byte,
    // including attribute-escaping edge cases in `name`.
    for (name, body) in [
        ("talk", html! { p { "It's live\u{202e}!" } code { "it's\u{200e}code" } }),
        ("bell", page::bell(true)),
        ("a\"b&<c>", html! { span { "ok" } }),
    ] {
        assert_eq!(page::part(name, &body).into_string(), reference_part(name, &body).into_string(), "part mismatch for {name:?}");
    }
}

#[test]
fn version_matches_reference_across_sizes() {
    for raw in [
        String::new(),
        "<p>hello</p>".into(),
        "<div>café 🚀 קראו</div>".into(),
        "<span class=\"x\">hello world 12345</span>\n".repeat(6_500),
    ] {
        let doc = Html::from_already_escaped(raw);
        assert_eq!(page::version(&doc), reference_version(&doc));
    }
}

#[tokio::test]
async fn assets_and_favicon_preserve_headers_and_round_trip_with_zstd_head_and_q0() {
    let site = Site::new();
    let files = [
        "style.css", "marks.css", "today.css", "overview.css", "first.css", "change.css", "code.css", "document.css",
        "made.css", "days.css", "numbers.css", "chat.css", "team.css", "heart.css", "person.css", "public.css",
        "door.css", "front.css", "mode.js", "marks.js", "site.js", "change.js", "days.js", "overview.js",
        "kiwi.css", "kiwi.js", "chat.js", "heart.js", "door.js", "front.js",
    ];
    for name in files {
        let path = asset(name).unwrap();
        let expected_type = if name.ends_with(".css") { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" };

        // Plain GET (no Accept-Encoding).
        let plain_resp = site.send(Request::get(&path).body(Body::empty()).unwrap()).await;
        assert_eq!(plain_resp.status(), StatusCode::OK, "{name}");
        assert_eq!(plain_resp.headers()[header::CONTENT_TYPE], expected_type, "{name}");
        assert_eq!(plain_resp.headers()[header::CACHE_CONTROL], "public, max-age=31536000, s-maxage=31536000, immutable", "{name}");
        assert!(!plain_resp.headers().contains_key(header::CONTENT_ENCODING), "{name}");
        let vary_plain: Vec<&str> = plain_resp.headers().get_all(header::VARY).iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(vary_plain.iter().filter(|v| v.eq_ignore_ascii_case("accept-encoding")).count(), 1, "{name}: {vary_plain:?}");
        let plain_bytes = to_bytes(plain_resp.into_body(), usize::MAX).await.unwrap();
        assert!(!plain_bytes.is_empty(), "{name}");

        // GET with Accept-Encoding: zstd.
        let zstd_resp = site.send(Request::get(&path).header(header::ACCEPT_ENCODING, "gzip, zstd").body(Body::empty()).unwrap()).await;
        assert_eq!(zstd_resp.status(), StatusCode::OK, "{name}");
        assert_eq!(zstd_resp.headers()[header::CONTENT_TYPE], expected_type, "{name}");
        assert_eq!(zstd_resp.headers()[header::CACHE_CONTROL], "public, max-age=31536000, s-maxage=31536000, immutable", "{name}");
        assert_eq!(zstd_resp.headers()[header::CONTENT_ENCODING], "zstd", "{name}");
        let vary_zstd: Vec<&str> = zstd_resp.headers().get_all(header::VARY).iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(vary_zstd.iter().filter(|v| v.eq_ignore_ascii_case("accept-encoding")).count(), 1, "{name}: {vary_zstd:?}");
        let packed_len = zstd_resp.headers()[header::CONTENT_LENGTH].to_str().unwrap().parse::<usize>().unwrap();
        let packed_bytes = to_bytes(zstd_resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(packed_bytes.len(), packed_len, "{name}");
        assert!(packed_bytes.len() < plain_bytes.len(), "{name}: {} >= {}", packed_bytes.len(), plain_bytes.len());
        let decoded = zstd::bulk::decompress(&packed_bytes, plain_bytes.len() + 64).unwrap();
        assert_eq!(decoded, plain_bytes.as_ref(), "{name}");
    }

    // Old version gets Cache-Control: no-store, still compresses with zstd and round-trips.
    let style_path = asset("style.css").unwrap();
    let plain_style = to_bytes(site.send(Request::get(&style_path).body(Body::empty()).unwrap()).await.into_body(), usize::MAX).await.unwrap();
    let old = site.send(Request::get("/assets/000000000000/style.css").header(header::ACCEPT_ENCODING, "ZSTD;q=0.8").body(Body::empty()).unwrap()).await;
    assert_eq!(old.status(), StatusCode::OK);
    assert_eq!(old.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(old.headers()[header::CONTENT_ENCODING], "zstd");
    let old_decoded = zstd::bulk::decompress(&to_bytes(old.into_body(), usize::MAX).await.unwrap(), plain_style.len() + 64).unwrap();
    assert_eq!(old_decoded, plain_style.as_ref());

    // zstd;q=0 disables compression and returns exact uncompressed body.
    for q0 in ["zstd;q=0", "gzip, zstd; q=0.0", "zstd;Q=0"] {
        let resp = site.send(Request::get(&style_path).header(header::ACCEPT_ENCODING, q0).body(Body::empty()).unwrap()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!resp.headers().contains_key(header::CONTENT_ENCODING), "{q0}");
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(body, plain_style, "{q0}");
    }

    // HEAD on asset with and without zstd must NOT set Content-Encoding and must have empty body.
    for ae in [Some("zstd"), None] {
        let mut req = Request::builder().method(Method::HEAD).uri(&style_path);
        if let Some(ae) = ae {
            req = req.header(header::ACCEPT_ENCODING, ae);
        }
        let resp = site.send(req.body(Body::empty()).unwrap()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/css; charset=utf-8");
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "public, max-age=31536000, s-maxage=31536000, immutable");
        assert!(!resp.headers().contains_key(header::CONTENT_ENCODING), "HEAD ae={ae:?}");
        assert!(resp.headers().get_all(header::VARY).iter().any(|v| v.to_str().unwrap().eq_ignore_ascii_case("accept-encoding")));
        assert!(to_bytes(resp.into_body(), usize::MAX).await.unwrap().is_empty());
    }

    // Missing asset returns 404 without Content-Encoding or Vary.
    let missing = site.send(Request::get("/assets/000000000000/missing.css").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(!missing.headers().contains_key(header::CONTENT_ENCODING));

    // /favicon.svg: plain GET, zstd GET, zstd;q=0 GET, and HEAD with zstd.
    let fav_plain = site.send(Request::get("/favicon.svg").body(Body::empty()).unwrap()).await;
    assert_eq!(fav_plain.status(), StatusCode::OK);
    assert_eq!(fav_plain.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(fav_plain.headers()[header::CACHE_CONTROL], "public, max-age=86400");
    assert!(!fav_plain.headers().contains_key(header::CONTENT_ENCODING));
    assert!(fav_plain.headers().get_all(header::VARY).iter().any(|v| v.to_str().unwrap().eq_ignore_ascii_case("accept-encoding")));
    let fav_bytes = to_bytes(fav_plain.into_body(), usize::MAX).await.unwrap();

    let fav_zstd = site.send(Request::get("/favicon.svg").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(fav_zstd.status(), StatusCode::OK);
    assert_eq!(fav_zstd.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(fav_zstd.headers()[header::CACHE_CONTROL], "public, max-age=86400");
    assert_eq!(fav_zstd.headers()[header::CONTENT_ENCODING], "zstd");
    let fav_vary: Vec<&str> = fav_zstd.headers().get_all(header::VARY).iter().map(|v| v.to_str().unwrap()).collect();
    assert_eq!(fav_vary.iter().filter(|v| v.eq_ignore_ascii_case("accept-encoding")).count(), 1, "{fav_vary:?}");
    let fav_packed = to_bytes(fav_zstd.into_body(), usize::MAX).await.unwrap();
    assert!(fav_packed.len() < fav_bytes.len());
    assert_eq!(zstd::bulk::decompress(&fav_packed, fav_bytes.len() + 64).unwrap(), fav_bytes.as_ref());

    let fav_q0 = read(site.send(Request::get("/favicon.svg").header(header::ACCEPT_ENCODING, "zstd;q=0").body(Body::empty()).unwrap()).await).await;
    assert!(!fav_q0.headers.contains_key(header::CONTENT_ENCODING));
    assert_eq!(fav_q0.text.as_bytes(), fav_bytes.as_ref());

    let fav_head = site.send(Request::builder().method(Method::HEAD).uri("/favicon.svg").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(fav_head.status(), StatusCode::OK);
    assert_eq!(fav_head.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert!(!fav_head.headers().contains_key(header::CONTENT_ENCODING));
    assert!(fav_head.headers().get_all(header::VARY).iter().any(|v| v.to_str().unwrap().eq_ignore_ascii_case("accept-encoding")));
    assert!(to_bytes(fav_head.into_body(), usize::MAX).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pack_compress_handles_concurrent_requests_and_edge_cases() {
    let app = Router::new()
        .route("/page/{id}", get(async |axum::extract::Path(id): axum::extract::Path<usize>| {
            let body = format!("<!DOCTYPE html><html><body>{}</body></html>", format!("<p>item-{id} repeated text for compression</p>").repeat(200));
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body)
        }))
        .route("/small", get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "tiny") }))
        .route("/pre", get(|| async { ([(header::CONTENT_TYPE, "text/plain"), (header::CONTENT_ENCODING, "gzip")], "x".repeat(1000)) }))
        .route("/sse", get(|| async { ([(header::CONTENT_TYPE, "text/event-stream")], "data: hi\n\n".repeat(100)) }))
        .layer(middleware::from_fn(pack::compress));

    // Concurrent requests across multiple worker threads must each round-trip cleanly with zero cross-talk.
    let mut handles = Vec::new();
    for id in 0..64 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            let resp = app.oneshot(Request::get(format!("/page/{id}")).header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(resp.headers()[header::CONTENT_ENCODING], "zstd");
            let packed = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let decoded = String::from_utf8(zstd::bulk::decompress(&packed, 1 << 20).unwrap()).unwrap();
            let expected = format!("<!DOCTYPE html><html><body>{}</body></html>", format!("<p>item-{id} repeated text for compression</p>").repeat(200));
            assert_eq!(decoded, expected);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // Small (<256 B) body is not compressed, still gets Vary.
    let small = app.clone().oneshot(Request::get("/small").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
    assert!(!small.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(small.headers()[header::VARY], HeaderValue::from_static("accept-encoding"));

    // Already Content-Encoded response passes through untouched.
    let pre = app.clone().oneshot(Request::get("/pre").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(pre.headers()[header::CONTENT_ENCODING], "gzip");

    // text/event-stream is excluded from one-shot middleware compression.
    let sse = app.clone().oneshot(Request::get("/sse").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
    assert!(!sse.headers().contains_key(header::CONTENT_ENCODING));

    // HEAD on compressible dynamic route gets Vary, no Content-Encoding, empty body.
    let head = app.oneshot(Request::builder().method(Method::HEAD).uri("/page/1").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
    assert!(!head.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(head.headers()[header::VARY], HeaderValue::from_static("accept-encoding"));
    assert!(to_bytes(head.into_body(), usize::MAX).await.unwrap().is_empty());
}

/// Generates a realistic `lines`-line Rust source file for code-page benchmarks.
fn realistic_rust_source(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 48);
    let mut n = 0;
    let mut fn_id = 0;
    while n < lines {
        out.push_str(&format!(
            "/// Handles work item {fn_id} without blocking the hub's main loop.\n\
             pub fn handle_work_{fn_id}(input: &str, limit: usize) -> Result<usize, &'static str> {{\n\
             \tlet mut total: usize = 0;\n\
             \tfor (idx, chunk) in input.split('/').enumerate() {{\n\
             \t\tif idx >= limit {{\n\
             \t\t\treturn Err(\"limit exceeded\");\n\
             \t\t}}\n\
             \t\tlet weight = match chunk {{\n\
             \t\t\t\"main\" | \"lib\" => 42,\n\
             \t\t\t\"test\" => 7,\n\
             \t\t\t_ => chunk.len().saturating_add(1),\n\
             \t\t}};\n\
             \t\ttotal = total.wrapping_add(weight);\n\
             \t}}\n\
             \tOk(total)\n\
             }}\n\n"
        ));
        n += 17;
        fn_id += 1;
    }
    out
}

fn build_code_page_3000() -> (Page, Found) {
    let home = tempfile::tempdir().unwrap();
    let hub = Hub::open(home.path()).unwrap();
    hub.people.home("ben").unwrap();
    let s = Story::new(&hub, "bench", &["opus-1"]);
    let source = realistic_rust_source(3_000);
    s.holds(&[("src/big.rs", source.as_bytes())]);
    let who = ben();
    let visit = Visit { who: &who, base: "/ben/bench", since: None };
    let page = code::code(&s.project, &visit, "src/big.rs").unwrap();
    let found = hub.people.find("bench", Some("ben")).unwrap();
    (page, found)
}

fn build_chat_html_500() -> Html {
    html! {
        ol class="talk" {
            @for i in 0..500 {
                li class="say" data-key=(format!("M{}", i + 1)) {
                    i class="mark" aria-label=(format!("opus-{}, writing", i % 6)) {
                        svg viewBox="0 0 24 24" { path class="body" d="M8.59 2.23Z" {} }
                    }
                    div {
                        p class="who" { b { "opus-" (i % 6) } small { time data-at="1700000000000" { "10:15" } } }
                        div class="line" id=(format!("M{}", i + 1)) {
                            div class="words document" {
                                p { "It's ready for review, don't forget " code { "src/page.rs" } " and check " a href="/ben/p/C12" title="Change C12" { "C12" } "." }
                                @if i % 10 == 0 {
                                    pre { code { "fn check() { assert_eq!(\"it's\", \"it's\"); }\n" } }
                                }
                                @if i % 25 == 0 {
                                    p { "Also checked Hebrew קראו README.md\u{200f} and café." }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

#[test]
#[ignore]
fn bench_page_frame_3000_line_code() {
    let (page, found) = build_code_page_3000();
    let raw_str = page.parts[0].1.clone().into_string();
    let spans = raw_str.matches("<i class=").count();
    let raw_bytes = raw_str.len();
    let at = At {
        who: Some("ben"),
        is_asked: false,
        has_words: true,
        project: Some(&found),
        place: Some(""),
        up: Some(("/ben/bench/src/".into(), "src/".into())),
        live: None,
        says: None,
    };
    // Warmup
    let rendered = page::frame(&page, &at);
    black_box(&rendered);
    let mut times = Vec::with_capacity(20);
    for _ in 0..20 {
        let start = Instant::now();
        let out = page::frame(black_box(&page), black_box(&at));
        times.push(start.elapsed());
        black_box(out);
    }
    let med = median(times);
    println!("BENCH page::frame (3000-line code, {raw_bytes} B, {spans} <i> spans): median = {:.3} ms ({} us)", med.as_secs_f64() * 1e3, med.as_micros());
}

#[test]
#[ignore]
fn bench_page_harmless_code_and_chat() {
    let (page, _) = build_code_page_3000();
    let code_html = page.parts[0].1.clone();
    let chat_html = build_chat_html_500();

    // Warmup
    black_box(page::harmless(code_html.clone()));
    black_box(page::harmless(chat_html.clone()));

    let mut code_times = Vec::with_capacity(20);
    for _ in 0..20 {
        let input = code_html.clone();
        let start = Instant::now();
        let out = page::harmless(black_box(input));
        code_times.push(start.elapsed());
        black_box(out);
    }
    let code_med = median(code_times);

    let mut chat_times = Vec::with_capacity(20);
    for _ in 0..20 {
        let input = chat_html.clone();
        let start = Instant::now();
        let out = page::harmless(black_box(input));
        chat_times.push(start.elapsed());
        black_box(out);
    }
    let chat_med = median(chat_times);

    println!("BENCH page::harmless (3000-line code, {} B): median = {:.3} ms ({} us)", code_html.clone().into_string().len(), code_med.as_secs_f64() * 1e3, code_med.as_micros());
    println!("BENCH page::harmless (500-msg chat, {} B): median = {:.3} ms ({} us)", chat_html.clone().into_string().len(), chat_med.as_secs_f64() * 1e3, chat_med.as_micros());
}

#[test]
#[ignore]
fn bench_page_version_250kb() {
    let chunk = "<span id=\"L1\" data-n=\"1\"><i class=\"w\">pub fn</i> <i class=\"n\">work</i>() {}</span>\n";
    let html_str = chunk.repeat(250_000 / chunk.len());
    let html_len = html_str.len();
    let html = Html::from_already_escaped(html_str);
    black_box(page::version(&html));

    let mut runs = Vec::with_capacity(5);
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..100 {
            black_box(page::version(black_box(&html)));
        }
        runs.push(start.elapsed());
    }
    let med = median(runs);
    println!(
        "BENCH page::version (250 KB x 100 iters, {html_len} B): median = {:.3} ms ({:.2} us/iter)",
        med.as_secs_f64() * 1e3,
        med.as_secs_f64() * 1e6 / 100.0
    );
}

#[tokio::test]
#[ignore]
async fn bench_pack_compress_and_assets_serve() {
    let html_10kb: String = format!(
        "<!DOCTYPE html><html><head><title>Bench</title></head><body>{}</body></html>",
        "<section><p>Knujia keeps changes, chat, and reviews in one calm place.</p><code>fn next() -> usize { 42 }</code></section>".repeat(80)
    );
    let html_bytes = html_10kb.len();
    let html_body = axum::body::Bytes::from(html_10kb);
    let html_app = Router::new()
        .route("/p", get({
            let body = html_body.clone();
            move || {
                let body = body.clone();
                async move { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body) }
            }
        }))
        .layer(middleware::from_fn(pack::compress));

    let site = Site::new();
    let style_path = asset("style.css").unwrap();

    // Warmup
    for _ in 0..10 {
        let r = html_app.clone().oneshot(Request::get("/p").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "zstd");
        let r = site.send(Request::get(&style_path).header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "zstd");
        let r = site.send(Request::get("/favicon.svg").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "zstd");
    }

    let mut html_runs = Vec::with_capacity(5);
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..1000 {
            let r = html_app.clone().oneshot(Request::get("/p").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
            let b = to_bytes(r.into_body(), usize::MAX).await.unwrap();
            black_box(b);
        }
        html_runs.push(start.elapsed());
    }
    let html_med = median(html_runs);

    let mut css_runs = Vec::with_capacity(5);
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..1000 {
            let r = site.send(Request::get(&style_path).header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
            let b = to_bytes(r.into_body(), usize::MAX).await.unwrap();
            black_box(b);
        }
        css_runs.push(start.elapsed());
    }
    let css_med = median(css_runs);

    let mut fav_runs = Vec::with_capacity(5);
    for _ in 0..5 {
        let start = Instant::now();
        for _ in 0..1000 {
            let r = site.send(Request::get("/favicon.svg").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
            let b = to_bytes(r.into_body(), usize::MAX).await.unwrap();
            black_box(b);
        }
        fav_runs.push(start.elapsed());
    }
    let fav_med = median(fav_runs);

    println!(
        "BENCH pack::compress (10 KB HTML x 1000, {html_bytes} B): median = {:.3} ms ({:.2} us/req)",
        html_med.as_secs_f64() * 1e3,
        html_med.as_secs_f64() * 1e6 / 1000.0
    );
    println!(
        "BENCH assets::serve style.css + pack::compress (x 1000): median = {:.3} ms ({:.2} us/req)",
        css_med.as_secs_f64() * 1e3,
        css_med.as_secs_f64() * 1e6 / 1000.0
    );
    println!(
        "BENCH assets::icon favicon.svg + pack::compress (x 1000): median = {:.3} ms ({:.2} us/req)",
        fav_med.as_secs_f64() * 1e3,
        fav_med.as_secs_f64() * 1e6 / 1000.0
    );
}
