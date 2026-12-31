//! A project's README as a page. Whoever wrote it may want to do harm to whoever reads it.

use crate::Site;
use crate::story::Story;
use knujia_hub::view::about::Document;
use knujia_site::document::{draw, words};
use maud::html;
use std::time::{Duration, Instant};

fn drawn(text: &str) -> String {
    draw("/ben/site", "site", &Document { path: "docs/README.md".into(), text: text.into() }).into_string()
}

#[test]
fn a_readme_becomes_a_page() {
    for (text, page) in [
        ("# Tide\n\nWhen *can* I **swim**?", "<h1 id=\"to-tide\">Tide</h1><p>When <em>can</em> I <b>swim</b>?</p>"),
        ("No headline.", "<h1>site</h1><p>No headline.</p>"),
        ("# A\n# B b!\n### B b", "<h1 id=\"to-a\">A</h1><h2 id=\"to-b-b\">B b!</h2><h3 id=\"to-b-b-1\">B b</h3>"),
        ("# A\n- [x] done\n- [ ] `a<b`", "<h1 id=\"to-a\">A</h1><ul><li>☑ done</li><li>☐ <code>a&lt;b</code></li></ul>"),
        ("# A\n3. c", "<h1 id=\"to-a\">A</h1><ol start=\"3\"><li>c</li></ol>"),
        ("# A\n> [!NOTE]\n> b", "<h1 id=\"to-a\">A</h1><blockquote><p><b>Note</b></p><p>b</p></blockquote>"),
        ("---\na: b\n---\n# A", "<h1 id=\"to-a\">A</h1>"),
    ] {
        assert_eq!(drawn(text), page, "{text}");
    }
    assert!(drawn("a|b\n-|-\n1|2").contains("<table><tr class=\"head\"><td>a</td><td>b</td></tr><tr><td>1</td><td>2</td></tr></table>"));
}

#[test]
fn links_lead_to_the_web_or_to_another_document() {
    for (address, to) in [
        ("https://a.example/?b&c", Some("https://a.example/?b&amp;c")),
        ("MAILTO:a@b.example", Some("MAILTO:a@b.example")),
        ("#Zwei Wörter", Some("#to-zwei-wörter")),
        ("idea.md#why", Some("/ben/site/about/docs/idea.md#to-why")),
        ("../a%20b.md", Some("/ben/site/about/a%20b.md")),
        ("/top.md", Some("/ben/site/about/top.md")),
        // Nobody sees code here, and nothing lies above the project.
        ("../src/main.rs", None),
        ("../../secret.md", None),
        ("javascript:alert(1)//.md", None),
        ("JaVaScRiPt&#58;alert(1)", None),
        ("data:text/html,a.md", None),
        ("//a.example/b.md", None),
        ("%6aavascript:alert(1)", None),
    ] {
        let page = drawn(&format!("# A\n[b](<{address}>)"));
        let expected = to.map_or("<p>b</p>".into(), |to| format!("<p><a rel=\"nofollow noopener noreferrer\" href=\"{to}\">b</a></p>"));
        assert_eq!(page.strip_prefix("<h1 id=\"to-a\">A</h1>").unwrap(), expected, "{address}");
    }
}

#[test]
fn pictures_come_from_the_project_and_from_nowhere_else() {
    let shown = |src: &str, alt: &str| format!("<p class=\"shown\"><picture><img src=\"{src}\" alt=\"{alt}\" loading=\"lazy\"></picture></p>");
    for (text, page) in [
        ("![the *sea*](sea.png)", shown("/ben/site/about/docs/sea.png", "the sea")),
        ("<p align=\"center\">\n<img alt='a \"b\"' src=\"/sea.svg\">\n</p>", shown("/ben/site/about/sea.svg", "a &quot;b&quot;")),
        ("[![build](https://ci.example/b.svg)](https://ci.example) ![x](//e.example/x.png)", String::new()),
        ("<img src=sea.svg height=56 alt=Sea>", shown("/ben/site/about/docs/sea.svg", "Sea").replace(" loading", " style=\"max-height:56px\" loading")),
        ("![x](../main.rs) <img src=https://e.example/x.png>", String::new()),
        ("<picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 2x\"><img src=\"light.png\" width=\"90px\"></picture>",
         "<p class=\"shown\"><picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"/ben/site/about/docs/dark.png\"><img src=\"/ben/site/about/docs/light.png\" alt=\"\" width=\"90\" loading=\"lazy\"></picture></p>".into()),
    ] {
        assert_eq!(drawn(&format!("# A\n\n{text}")).strip_prefix("<h1 id=\"to-a\">A</h1>").unwrap(), page, "{text}");
    }
}

#[test]
fn html_is_only_its_words() {
    for (text, page) in [
        ("<h1 align=center>The &amp; sea</h1>\n<p>One<br>two</p>", "<h1 id=\"to-the--sea\">The &amp; sea</h1>\n<p>One<br>two</p>"),
        ("# A\na <b onclick=x>b</b> <script>c()</script>", "<h1 id=\"to-a\">A</h1><p>a b c()</p>"),
        ("# A\n<div onclick=x>\n<script>a()</SCRIPT><style>b</style><!-- c -->d < e\n</div>", "<h1 id=\"to-a\">A</h1><p>d &lt; e\n</p>"),
        ("# A\n<div><iframe src=\"a", "<h1 id=\"to-a\">A</h1>"),
    ] {
        let page = page.replace('\n', "");
        assert_eq!(drawn(text).replace('\n', ""), page, "{text}");
    }
}

#[test]
fn a_message_keeps_its_lines_and_shows_who_is_addressed() {
    let ben = [("@ben".to_string(), html! { i { "B" } })];
    for (text, page) in [
        ("One\ntwo", "<p>One<br>two</p>"),
        ("# Look\n- a", "<p><b>Look</b></p><ul><li>a</li></ul>"),
        ("@ben, @benny and a@ben.example, @ben", "<p><i>B</i>, @benny and a@ben.example, <i>B</i></p>"),
        ("`@ben`\n```\n@ben\n```", "<p><code>@ben</code></p><pre tabindex=\"0\"><code>@ben\n</code></pre>"),
        ("<b>@ben</b> <img src=x onerror=y()>", "<p><i>B</i> </p>"),
    ] {
        assert_eq!(words("/ben/site", text, &ben).into_string(), page, "{text}");
    }
}

/// Whatever somebody writes: there are only our own tags, all are closed in their order, and it doesn't take long.
#[test]
fn nothing_in_a_readme_does_harm() {
    const TAGS: &[&str] = &["h1", "h2", "h3", "p", "em", "b", "s", "a", "ul", "ol", "li", "blockquote", "pre", "code", "div", "table", "tr", "td", "picture"];
    const ALONE: &[&str] = &["br", "hr", "img", "source"];
    let check = |text: &str, seed: u64| {
        let page = drawn(text);
        let mut open = vec![];
        for tag in page.split('<').skip(1) {
            let (tag, _) = tag.split_once('>').unwrap_or_else(|| panic!("seed {seed}: {tag}"));
            let name = tag.split(' ').next().unwrap();
            if let Some(name) = name.strip_prefix('/') {
                assert_eq!(open.pop(), Some(name), "seed {seed}: {text}\n{page}");
            } else if !ALONE.contains(&name) {
                assert!(TAGS.contains(&name), "seed {seed}: {tag}");
                open.push(name);
            }
            // Every value stands in quotes, and none of them does anything.
            for (n, part) in tag.split('"').enumerate() {
                assert!(n % 2 == 1 || !part.contains(" on") && !part.contains("style"), "seed {seed}: {tag}");
            }
            if let Some((_, to)) = tag.split_once("src=\"").or(tag.split_once("srcset=\"")) {
                assert!(to.starts_with("/ben/site/about/"), "seed {seed}: {tag}");
            }
            if let Some((_, to)) = tag.split_once("href=\"") {
                assert!(["/ben/site/about/", "#to-", "https://", "http://", "mailto:"].iter().any(|start| to.starts_with(start)), "seed {seed}: {tag}");
            }
        }
        assert!(open.is_empty(), "seed {seed}: {open:?} stay open in {text}");
    };
    let bits = [
        "\n", "\n\n", " ", "    ", "# ", "> ", "- ", "1. ", "*", "**", "`", "```\n", "~~", "[", "](", ")", "![", "<", ">", "</", "<p>", "</p>", "<h1>", "</h1>", "<img src=", "<img src=\"a.png\" alt='", "\"", "'", "<b onclick=\"x\">",
        "<!--", "-->", "<script>", "</script>", "<div style=\"x\">", "</div>", "a.png", "b.md", "https://e.example/x.png", "javascript:x()", "|", "|-|-|\n", "word", "é", "\u{202e}", "\0", "&lt;script&gt;", "&#60;", "\\", "<br>", "<picture>", "<source media=dark srcset=\"", "---\n",
    ];
    for seed in 1..=1000u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state as usize };
        let text: String = (0..next() % 40).map(|_| bits[next() % bits.len()]).collect();
        check(&text, seed);
    }
    let started = Instant::now();
    for bit in bits {
        check(&bit.repeat(20_000 / bit.len()), 0);
    }
    check(&format!("{}\n{}\n{}", "|a".repeat(2_000), "|-".repeat(2_000), "|b\n".repeat(2_000)), 0);
    for bit in ["<a \"", "<a b=\"", "[a](<", "> - ", "<b>*", "![[", "<h1>a", "<p><h1>"] {
        check(&bit.repeat(5_000), 0);
    }
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_project_tells_what_it_is() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    assert!(site.get("/p/p/about").await.text.contains("Nobody has written about it yet."));
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>x()</script></svg>";
    s.holds(&[("ReadMe.md", b"# Tide\n\n![sea](docs/sea.svg)\n\n[More](docs/more.md)"), ("docs/sea.svg", svg), ("docs/more.md", b"More [sea](../ReadMe.md) \xff"), ("src/a.rs", b"fn a() {}")]);
    let page = site.get("/p/p/about").await.text;
    assert!(page.contains("<h1 id=\"to-tide\">Tide</h1>") && page.contains("aria-current=\"page\">About</a>"), "{page}");
    assert!(page.contains("src=\"/p/p/about/docs/sea.svg\"") && page.contains("href=\"/p/p/about/docs/more.md\""), "{page}");
    assert!(site.get("/p/p/about/docs/more.md").await.text.contains("href=\"/p/p/about/ReadMe.md\""));
    // Whatever is in a picture stays there, also if somebody opens it by itself.
    let picture = site.get("/p/p/about/docs/sea.svg").await;
    let rules = picture.headers["content-security-policy"].to_str().unwrap();
    assert!(picture.headers["content-type"] == "image/svg+xml" && rules.starts_with("sandbox; default-src 'none'"), "{rules}");
    for nothing in ["src/a.rs", "docs/none.svg", "docs/none.md", "../../x.md", "docs"] {
        assert_eq!(site.get(&format!("/p/p/about/{nothing}")).await.status, 404, "{nothing}");
    }
}
