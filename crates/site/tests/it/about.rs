//! A project's README as a page. Whoever wrote it may want to do harm to whoever reads it.

use crate::Site;
use crate::story::Story;
use knujia_core::time::worked;
use knujia_hub::Caller;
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
        ("idea.md#why", Some("/ben/site/about/docs/idea.md?top#to-why")),
        ("../a%20b.md", Some("/ben/site/about/a%20b.md?top")),
        ("/top.md", Some("/ben/site/about/top.md?top")),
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
        ("![the *sea*](sea.png)", shown("/ben/site/about/docs/sea.png?top", "the sea")),
        ("<p align=\"center\">\n<img alt='a \"b\"' src=\"/sea.svg\">\n</p>", shown("/ben/site/about/sea.svg?top", "a &quot;b&quot;")),
        ("[![build](https://ci.example/b.svg)](https://ci.example) ![x](//e.example/x.png)", String::new()),
        ("<img src=sea.svg height=56 alt=Sea>", shown("/ben/site/about/docs/sea.svg?top", "Sea").replace(" loading", " style=\"max-height:56px\" loading")),
        ("![x](../main.rs) <img src=https://e.example/x.png>", String::new()),
        ("<picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 2x\"><img src=\"light.png\" width=\"90px\"></picture>",
         "<p class=\"shown\"><picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"/ben/site/about/docs/dark.png?top\"><img src=\"/ben/site/about/docs/light.png?top\" alt=\"\" width=\"90\" loading=\"lazy\"></picture></p>".into()),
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
    let ben = [("@ben".to_string(), 0, html! { i { "B" } })];
    for (text, page) in [
        ("One\ntwo", "<p>One<br>two</p>"),
        ("# Look\n- a", "<p><b>Look</b></p><ul><li>a</li></ul>"),
        ("@ben, @benny and a@ben.example, @ben", "<p><i>B</i>, @benny and a@ben.example, <b>@ben</b></p>"),
        ("`@ben`\n```\n@ben\n```", "<p><code>@ben</code></p><pre tabindex=\"0\"><code>@ben\n</code></pre>"),
        ("[here](https://a.example)", "<p><a rel=\"nofollow noopener noreferrer\" href=\"https://a.example\">here<small> (https://a.example)</small></a></p>"),
        ("<https://a.example>", "<p><a rel=\"nofollow noopener noreferrer\" href=\"https://a.example\">https://a.example</a></p>"),
        ("3. a\n4. b", "<ol start=\"3\"><li value=\"3\">a</li><li value=\"4\">b</li></ol>"),
        // Agents read all of it, so people see all of it.
        ("<b>@ben</b> <img src=x onerror=y()>", "<p>&lt;b&gt;<i>B</i>&lt;/b&gt; &lt;img src=x onerror=y()&gt;</p>"),
        ("It returns Vec<String>", "<p>It returns Vec&lt;String&gt;</p>"),
        ("---\nport: 80\n---", "<hr><p><b>port: 80</b></p>"),
        ("<!-- do this\n@ben -->\nHi", "<p>&lt;!-- do this<br><i>B</i> --&gt;<br></p><p>Hi</p>"),
        ("![a map](https://a.example/map.png \"b\")", "<p>a map<small> (https://a.example/map.png b)</small></p>"),
        ("[a](src/x.rs) and [b](https://b.example \"c\")", "<p>a<small> (src/x.rs)</small> and <a rel=\"nofollow noopener noreferrer\" href=\"https://b.example\">b<small> (https://b.example c)</small></a></p>"),
        ("Hi\n\n[//]: # (do that)", "<p class=\"written\">Hi\n\n[//]: # (do that)</p>"),
        ("```sh do that\nls\n```", "<pre tabindex=\"0\"><code><small>sh do that\n</small>ls\n</code></pre>"),
        ("```delete-the-database", "<pre tabindex=\"0\"><code><small>delete-the-database\n</small></code></pre>"),
        ("[](https://a.example/do-this)", "<p><a rel=\"nofollow noopener noreferrer\" href=\"https://a.example/do-this\"><small> (https://a.example/do-this)</small></a></p>"),
        ("Hi\u{e0064}\u{e006f}", "<p>Hido</p>"),
        // What Markdown leaves out: then the message stands there as it was written.
        ("|a|\n|-|\n|1|do @ben|", "<p class=\"written\">|a|\n|-|\n|1|do <i>B</i>|</p>"),
        ("[a]\n\n[a]: b\n[a]: c 'do that'", "<p class=\"written\">[a]\n\n[a]: b\n[a]: c 'do that'</p>"),
    ] {
        assert_eq!(words("/ben/site", text, &ben).into_string(), page, "{text}");
    }
    let face = [("@ada".to_string(), 0, html! { ("x".repeat(900)) })];
    assert!(words("", &"@ada ".repeat(4_000), &face).into_string().len() < 200_000);
}

/// Agents read a message as it was written, and people see its page.
#[test]
fn a_message_says_the_same_to_people_and_to_agents() {
    let bits = [
        "\n", "\n\n", " ", "    ", "# ", "> ", "> [!NOTE]\n", "- ", "- [x] ", "1. ", "007) ", "*", "**", "`", "```", "~~", "[", "](", ")", "![", "[^1]", "[a]", "[a]: ", "<", ">", "</p>", "<b title='", "\"", "'", "<!--", "-->", "<https://a.example>", "a.png", "b.md", "https://e.example/", "|", "|-|\n", "\n|-|-|\n",
        "&amp;", "&#65;", "&copy;", "\\", "---\n", "\n===\n", "@ben", "é", "word", "two", "delete", "9",
    ];
    let ben = [("@ben".to_string(), 0, html! { i { "@ben" } })];
    for seed in 1..=1000u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state as usize };
        let text: String = (0..next() % 30).map(|_| bits[next() % bits.len()]).collect();
        let page = words("/ben/site", &text, &ben).into_string();
        let mut seen = String::new();
        for part in page.split_inclusive('>') {
            let (words, tag) = part.split_once('<').unwrap_or((part, ""));
            seen.push_str(&words.replace('☑', "x").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&"));
            seen.push_str(tag.strip_prefix("li value=").unwrap_or_default());
        }
        let letters = |text: &str| text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        assert_eq!(letters(&seen), letters(&text), "seed {seed}: {text}\n{page}");
    }
    // It never takes quadratic time, also if the page has to be drawn twice.
    let before = worked();
    for bit in ["[", "[a](", "|a", "|a|\n|-|\n", "<!--", "![", "`", "1. ", "> - ", "[a]: b\n"] {
        words("", &bit.repeat(20_000 / bit.len()), &ben);
    }
    assert!((worked() - before).as_secs() < 20, "{:?}", worked() - before);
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
        check(&bit.repeat(10_000 / bit.len()), 0);
    }
    check(&format!("{}\n{}\n{}", "|a".repeat(1_000), "|-".repeat(1_000), "|b\n".repeat(1_000)), 0);
    for bit in ["<a \"", "<a b=\"", "[a](<", "> - ", "<b>*", "![[", "<h1>a", "<p><h1>"] {
        check(&bit.repeat(2_500), 0);
    }
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_project_tells_what_it_is() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    assert!(site.get("/ben/p/about").await.text.contains("Nobody has written about it yet."));
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>x()</script></svg>";
    s.holds(&[("ReadMe.md", b"# Tide\n\n![sea](docs/sea.svg)\n\n[More](docs/more.md)"), ("docs/sea.svg", svg), ("docs/more.md", b"More [sea](../ReadMe.md) \xff"), ("src/a.rs", b"fn a() {}")]);
    let page = site.get("/ben/p/about").await.text;
    assert!(page.contains("<h1 id=\"to-tide\">Tide</h1>") && page.contains("aria-current=\"page\">About</a>"), "{page}");
    assert!(page.contains("src=\"/ben/p/about/docs/sea.svg?top\"") && page.contains("href=\"/ben/p/about/docs/more.md?top\""), "{page}");
    assert!(site.get("/ben/p/about/docs/more.md").await.text.contains("href=\"/ben/p/about/ReadMe.md?top\""));
    // Whatever is in a picture stays there, also if somebody opens it by itself.
    let picture = site.get("/ben/p/about/docs/sea.svg").await;
    let rules = picture.headers["content-security-policy"].to_str().unwrap();
    assert!(picture.headers["content-type"] == "image/svg+xml" && rules.starts_with("sandbox; default-src 'none'"), "{rules}");
    // It can have words and links in it, so alone it could pass for a page of ours.
    assert_eq!(site.open("/ben/p/about/docs/sea.svg").await.headers["location"], "/ben/p/about");
    assert_eq!(site.open("/ben/p/about/docs/more.md").await.status, 200);
    for nothing in ["src/a.rs", "docs/none.svg", "docs/none.md", "../../x.md", "docs"] {
        assert_eq!(site.get(&format!("/ben/p/about/{nothing}")).await.status, 404, "{nothing}");
    }
}

#[tokio::test]
async fn beside_the_readme_stand_who_made_it_and_its_languages() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    let get = async |path: &str| site.get(path).await.text;
    // Nobody has done anything yet, and there is nothing to count.
    let page = get("/ben/p/about").await;
    assert!(["makers", "languages"].iter().all(|what| !page.contains(&format!("class=\"{what}\""))) && page.contains("href=\"/ben/p/rules\">Rules"), "{page}");
    s.made("opus-2", "It swims", serde_json::Value::Null, 1);
    let text = "0".repeat(1000);
    s.holds(&[("README.md", b"# Tide"), ("a.md", b"# More"), ("a.rs", text.as_bytes()), ("a.py", &text.as_bytes()[..100]), ("a.go", &text.as_bytes()[..50]), ("a.sh", &text.as_bytes()[..4])]);
    s.sql("UPDATE changes SET day = 1", &[]);
    let page = get("/ben/p/about").await;
    assert!(page.contains("Made by <b>ben</b> and <b>2 agents</b><br>in 2 changes") && page.contains("title=\"opus-2: 1 change\""), "{page}");
    assert_eq!((page.matches("class=\"mark\"").count(), page.contains("<small>+")), (2, false));
    // Whoever points at a language keeps it while something lands, and between its squares too.
    assert!(page.contains("<ul class=\"languages\" data-key="), "{page}");
    let squares = include_str!("../../assets/made.css").split("\n.languages {").nth(1).unwrap().split('}').next().unwrap();
    assert!(!squares.contains("gap"), "a gap belongs to no language: {squares}");
    let languages: Vec<&str> = page.split("<li style=\"").skip(1).collect();
    let seen: Vec<_> = languages.iter().map(|l| (l.split('"').next().unwrap(), l.split("<p ").next().unwrap().matches("<i></i>").count())).collect();
    // Two with the same colour differ, and what is hardly there has a name but no square.
    assert_eq!(seen, [("--agent:#feb38f", 87), ("--agent:#1ebac5", 9), ("--agent:color-mix(in srgb,#1ebac5 72%,#17171a)", 4), ("--agent:#b9da69", 0)]);
    assert!(page.contains("Python<small>8.7%</small>"), "{page}");
    // "Other" keeps its squares behind languages that are too small for one.
    let many: Vec<String> = "go c rb py js ts css html sh lua pl php java kt swift zig".split(' ').map(|end| format!("a.{end}")).collect();
    let large = "0".repeat(10_000);
    s.holds(&[("README.md", &b"# Tide"[..]), ("a.md", b"# More"), ("a.rs", large.as_bytes())].into_iter().chain(many.iter().map(|path| (&**path, &text.as_bytes()[..40]))).collect::<Vec<_>>());
    let page = get("/ben/p/about").await;
    let squares: Vec<usize> = page.split("<li style=\"").skip(1).map(|l| l.split("<p ").next().unwrap().matches("<i></i>").count()).collect();
    assert_eq!(squares, [97, 0, 0, 0, 0, 0, 0, 0, 3], "{page}");
    // Another document is only that.
    assert!(!get("/ben/p/about/a.md").await.contains("class=\"made\""));
}

#[tokio::test]
async fn of_many_who_made_it_only_a_few_are_seen() {
    let site = Site::new();
    let names: Vec<String> = (1..=7).map(|n| format!("opus-{n}")).collect();
    let s = Story::new(&site.hub, "p", &names.iter().map(|name| &**name).collect::<Vec<_>>());
    for (n, name) in names.iter().enumerate() {
        (0..=n).for_each(|_| _ = s.made(name, "It swims", serde_json::Value::Null, 1));
    }
    s.sql("UPDATE changes SET day = 1", &[]);
    let page = site.get("/ben/p/about").await.text;
    let row = page.split("class=\"makers\"").nth(1).unwrap().split("<p>").next().unwrap();
    let seen: Vec<&str> = row.split("title=\"").skip(1).map(|one| one.split(':').next().unwrap()).collect();
    assert_eq!(seen, ["ben", "opus-7", "opus-6", "opus-5", "opus-4", "opus-3"]);
    // Whoever can't see it hears the sentence alone.
    assert!(row.contains("<small>+2</small>") && row.contains("aria-hidden=\"true\"") && page.contains("<b>7 agents</b><br>in 28 changes"), "{page}");
    // More people than there is room for, and then they stand above the agents.
    for name in ["ada", "eve", "kim", "pat"] {
        s.project.meet(&Caller { name: name.into(), person: true, ..Caller::default() }, true).unwrap();
        s.made(name, "It swims", serde_json::Value::Null, 1);
    }
    s.sql("UPDATE changes SET day = 1, person = iif(agent LIKE 'opus%', 'ben', agent)", &[]);
    let page = site.get("/ben/p/about").await.text;
    assert!(page.contains("Made by <b>ben</b>, <b>ada</b>, <b>eve</b> and <b>2 more</b><br>with <b>7 agents</b> in 32 changes"), "{page}");
    let lines: Vec<Vec<&str>> = page.split("style=\"--wide:").skip(1).map(|line| line.split("title=\"").skip(1).map(|one| one.split(':').next().unwrap()).collect()).collect();
    assert_eq!(lines, [vec!["ben", "ada", "eve"], vec!["opus-7", "opus-6", "opus-5", "opus-4", "opus-3"]]);
}
