//! The site as a browser gets it, over a hub with a night's work in it.

mod doors;
#[allow(dead_code)]
mod story;
mod strangers;
/// The library isn't built a second time for tests, so what this file tests by itself runs here.
#[allow(dead_code)]
#[path = "../../src/marks.rs"]
mod marks;
mod about;
mod days;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use axum::{Extension, Router};
use futures_core::Stream;
use knujia_checks::{Slots, Stop};
use knujia_core::policy::{Check, Policy};
use knujia_core::time::now;
use knujia_hub::{Caller, Hub, Newcomer, Topic};
use knujia_hub::server::Person;
use knujia_site::router;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use story::{HOUR, Story, ben};
use tempfile::TempDir;
use tower::ServiceExt;

struct Site {
    hub: Arc<Hub>,
    app: Router,
    home: TempDir,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Site {
    fn new() -> Site {
        let home = tempfile::tempdir().unwrap();
        let hub = Arc::new(Hub::open(home.path()).unwrap());
        hub.people.home("ben").unwrap();
        Site { app: router(hub.clone()).layer(Extension(Person(Some(ben())))), hub, home }
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, path: &str) -> Answer {
        read(self.send(Request::get(path).body(Body::empty()).unwrap()).await).await
    }

    async fn post(&self, path: &str, words: &str) -> Answer {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(words.to_string()));
        read(self.send(request.unwrap()).await).await
    }
}

async fn read(response: Response) -> Answer {
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, usize::MAX).await.unwrap()).into_owned();
    Answer { status: parts.status, headers: parts.headers, text }
}

/// What somebody sees or hears of a page: its text, and the labels in it.
fn seen(html: &str) -> String {
    let mut out = String::new();
    let mut rest = &html[html.find("<body").unwrap_or(0)..];
    while let Some(at) = rest.find('<') {
        out += &rest[..at];
        let end = at + rest[at..].find('>').unwrap();
        let tag = &rest[at..end];
        for name in ["aria-label", "alt", "title", "data-title"] {
            if let Some((_, value)) = tag.split_once(&format!(" {name}=\"")) {
                out += &format!(" {} ", value.split('"').next().unwrap());
            }
        }
        out.push(' ');
        rest = &rest[end + 1..];
    }
    out + rest
}

/// Where a page leads to inside of the project.
fn links(html: &str) -> Vec<String> {
    html.split("href=\"").skip(1).filter_map(|s| s.split('"').next()).filter(|to| to.starts_with("/ben/")).map(String::from).collect()
}

#[tokio::test]
async fn every_link_leads_somewhere() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    let mut todo = vec!["/".to_string()];
    let mut done: Vec<String> = vec![];
    while let Some(path) = todo.pop() {
        if !done.contains(&path) {
            let page = site.get(&path).await;
            assert_eq!(page.status, 200, "{path}");
            todo.extend(links(&page.text));
            done.push(path);
        }
    }
    assert!(done.contains(&"/ben/knujia/team".into()) && done.iter().filter(|path| path.contains("/change/")).count() == 8, "{done:?}");
}

#[tokio::test]
async fn what_agents_and_people_write_is_never_part_of_the_page() {
    let site = Site::new();
    let evil = "<script>alert(1)</script>\"'><img src=x onerror=alert(1)>";
    let s = Story::new(&site.hub, "evil", &["opus-1", "opus-2"]);
    let made = s.made("opus-1", &format!("{evil}\n{evil}"), json!({ "text": "2 ms" }), now() - HOUR);
    s.sql("UPDATE changes SET why = ?1, ruled_out = ?1 WHERE id = ?2", &[&evil, &made]);
    s.made("opus-1", &format!("{evil} 2"), s.blob(b"x", "image/png"), now() - HOUR);
    s.work("opus-2", Some(s.task(evil)), None);
    s.say("opus-1", "ben", evil);
    s.say("opus-2", "M1", evil);
    for path in ["", "/chat", "/team", &format!("/change/{made}")] {
        let page = site.get(&format!("/ben/evil{path}")).await.text;
        assert!(page.contains("&lt;script&gt;"), "{path} shows nothing of it");
        assert!(!page.contains("<script>") && !page.contains("<img src=x") && !page.contains("\"'>"), "{path}");
    }
}

#[tokio::test]
async fn today_shows_what_landed_and_says_how_much_of_it_is_new() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    assert!(seen(&site.get("/ben/p").await.text).contains("Nothing has landed yet."));
    for i in 1..=80 {
        s.made("opus-1", &format!("Thing {i} works"), Value::Null, now());
    }
    let made = s.made("opus-1", "It is fast\nFor everybody.", json!({ "text": "2 ms", "before": { "text": "1.4 s" } }), now());
    let page = site.get("/ben/p").await.text;
    // The squares above of it name what they stand for.
    let page = page.split_once(">Landed<").unwrap().1;
    assert!(page.contains("Thing 80 works") && !page.contains("Thing 40 works"), "{}", seen(page));
    assert!(page.contains("class=\"card\"") && page.contains("2 ms"));
    let page = seen(&site.get(&format!("/ben/p/change/{made}")).await.text);
    assert!(["It is fast", "For everybody.", "1.4 s", "They asked for it."].iter().all(|what| page.contains(what)), "{page}");
    s.sql("UPDATE looks SET since = ?1, at = ?1", &[&(now() + HOUR)]);
    assert!(!seen(&site.get("/ben/p").await.text).contains("since you were here"));
    s.sql("UPDATE looks SET since = ?1, at = ?2", &[&1, &now()]);
    assert!(seen(&site.get("/ben/p").await.text).contains("81 since you were here"));
}

#[tokio::test]
async fn whoever_is_not_signed_in_sees_what_is_public_and_who_made_it() {
    let site = Site::new();
    let s = Story::new(&site.hub, "tides", &["opus-1"]);
    Story::new(&site.hub, "diary", &[]);
    let made = s.holds(&[("README.md", b"# Tides\n\nWhen to swim, <b>on every</b> beach.\n")]);
    s.sql("UPDATE agents SET owner = 'ben'", &[]);
    s.project.count(&|| false).unwrap();
    let stranger = Site { app: router(site.hub.clone()).layer(Extension(Person(None))), hub: site.hub.clone(), home: tempfile::tempdir().unwrap() };
    let nothing = stranger.get("/ben").await;
    assert_eq!((nothing.status.as_u16(), &nothing.text), (401, &stranger.get("/nobody").await.text), "a stranger hears who is here");
    assert!(seen(&stranger.get("/explore").await.text).contains("Nothing here is public yet."));
    let place = site.hub.people.find("tides", Some("ben")).unwrap();
    site.hub.people.set_public(&place, Some(made)).unwrap();
    s.project.count(&|| false).unwrap();
    assert_eq!(site.post("/ben/tides/heart", "likes=true").await.status, 204);
    assert_eq!(stranger.post("/ben/tides/heart", "likes=true").await.status, 401);

    let page = stranger.get("/explore").await.text;
    assert!(page.contains("ben/tides") && page.contains("When to swim, on every beach<") && !page.contains("diary") && !page.contains("<form") && !page.contains("href=\"/ben\""), "{page}");
    let page = site.get("/explore").await.text;
    assert!(page.contains("action=\"/ben/tides/heart\"") && page.contains("aria-pressed=\"true\"") && page.contains("href=\"/ben\""), "{page}");
    let day = site.hub.people.contributed("ben", Some("ben")).unwrap().0[0].0;
    for (who, sees_all) in [(&stranger, false), (&site, true)] {
        let page = who.get(&format!("/ben?day={day}")).await;
        let text = seen(&page.text);
        assert!(page.status == 200 && text.contains("It has files") && text.contains("one contribution") && text.contains("Likes"), "{text}");
        assert_eq!((page.text.contains("diary"), text.contains("Private")), (sees_all, sees_all), "{text}");
    }
    assert_eq!(site.get("/nobody").await.status, 404);
    // Whatever is no day or year that is shown is as if it wasn't there.
    let plain = site.get("/ben").await.text;
    for odd in ["day=x", "day=", "day=9223372036854775807", "day=-9223372036854775808", "day=0", "day=1&day=2", "day", "%ff=%ff", "year=x", "year=-9223372036854775808", "year=9223372036854775807", "year=1999"] {
        assert_eq!(site.get(&format!("/ben?{odd}")).await.text, plain, "{odd}");
    }
    assert!(!plain.contains("class=\"years\""));
    site.hub.people.write(|db| Ok(db.execute("INSERT INTO days (project, person, day, changes, added, removed) SELECT id, 'ben', 11016, 4, 5, 6 FROM projects WHERE name = 'tides'", ())?)).unwrap();
    let old = site.get("/ben?year=2000&day=11016").await.text;
    for what in ["Contributions in 2000", "<dd>4</dd>", "29 February 2000", "href=\"/ben\" aria-current=\"true\">2000<", "href=\"/ben?year=2000&amp;day=11016#day\""] {
        assert!(old.contains(what), "{what}: {old}");
    }
    // Somebody in the east has begun the next day, and landed more on it than one page shows.
    site.hub.people.write(|db| Ok(db.execute("UPDATE days SET day = day + 1, changes = 153 WHERE day = ?1", (day,))?)).unwrap();
    s.sql("UPDATE changes SET day = day + 1", &[]);
    let next = seen(&site.get(&format!("/ben?day={}", day + 1)).await.text);
    assert!(next.contains("Today  153 contributions") && next.contains("and 152 more") && next.contains("It has files"), "{next}");
}

#[tokio::test]
async fn what_is_in_line_has_a_page_that_goes_on_at_its_change() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    let files: Vec<(String, Vec<u8>)> = (0..12).map(|i| (format!("src/{i:02}.rs"), format!("{i}\n").into())).collect();
    let made = s.holds(&files.iter().map(|(path, data)| (&**path, &**data)).collect::<Vec<_>>());
    let task = s.task("Files");
    let handed = s.handed_in("opus-1", s.work("opus-1", Some(task), None), task, "open");
    s.sql("INSERT INTO reviews VALUES (?1, 'opus-2', 'm', 'approve', 'Fine.', '[]', 1)", &[&handed]);
    let page = seen(&site.get(&format!("/ben/p/{handed}")).await.text);
    assert!(page.contains("It is in line") && page.contains("Looked at by") && page.contains("opus-2"), "{page}");
    s.sql("UPDATE submissions SET state = 'landed', change = ?1 WHERE id = ?2", &[&made, &handed]);
    s.project.count(&|| false).unwrap();
    for path in [handed.to_string(), made.to_string()] {
        let page = seen(&site.get(&format!("/ben/p/{path}")).await.text);
        assert!(["It has files", "+12", "They asked for it.", "src/ 00.rs", "and 4 more", "src/ 11.rs"].iter().all(|what| page.contains(what)) && !page.contains("in line") && !page.contains("−"), "{path}: {page}");
    }
}

#[tokio::test]
async fn a_long_task_is_one_line_that_opens() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2", "opus-3", "opus-4"]);
    let task = s.task("Search finds everything");
    for (who, says) in [("opus-1", "It finds words"), ("opus-2", "It finds names"), ("opus-3", "It is fast"), ("opus-4", "It is faster")] {
        let made = s.made(who, says, Value::Null, now());
        s.sql("UPDATE changes SET task = ?1 WHERE id = ?2", &[&task, &made]);
    }
    let page = site.get("/ben/p").await.text;
    let (line, inside) = page.split_once(">Landed<").unwrap().1.split_once("</summary>").unwrap();
    assert!(line.ends_with("</small>") && line.contains("Search finds everything") && line.contains("opus-4, opus-3 and 2 others · 4 changes"), "{line}");
    assert!(!line.contains("It finds words") && inside.contains("It finds words") && inside.contains("It is faster"), "{inside}");
}

#[test]
fn a_person_is_a_letter_that_is_drawn() {
    let me = |name| knujia_site::people::me(name, "", None).into_string();
    let letter = |name| me(name).split_once("class=\"letter\"").unwrap().1.to_string();
    assert_eq!(letter("ben"), letter("Bob"));
    assert_eq!(letter("ürsula"), letter("ute"));
    assert!(me("-7up").contains("letter") && !me("-7up").contains("<text"));
    assert!(me("语").contains("<text") && me("").contains("<svg") && me("<").contains("<svg"));
}

#[test]
fn a_person_has_one_colour_everywhere_and_is_never_blue() {
    let me = |name: &str| knujia_site::people::me(name, "", None).into_string();
    let colour = |name: &str| me(name).split('"').find(|part| part.starts_with("--agent:")).unwrap().to_string();
    assert_eq!(me("Ben"), me("ben"));
    let all: std::collections::HashSet<_> = (0..500).map(|n| colour(&format!("b{n}"))).collect();
    assert_eq!(all.len(), 13, "{all:?}");
    assert!(all.iter().all(|colour| !colour.contains("#5f71ed")), "{all:?}");
}

/// The names are in the hub and the colours are here, both by who came when.
#[test]
fn a_kiwi_is_green_and_a_plum_is_purple() {
    let home = tempfile::tempdir().unwrap();
    let project = Hub::open(home.path()).unwrap().create("p").unwrap();
    for n in 0..28 {
        let name = project.join(&Newcomer::default()).unwrap().name;
        let [red, green, blue] = [1, 3, 5].map(|at| u8::from_str_radix(&marks::colour(n)[at..at + 2], 16).unwrap());
        let is_right = match &*name {
            "Kiwi" | "Basil" => green > blue && blue > red,
            "Fig" | "Plum" => blue > red && red > green,
            "Mochi" | "Jelly" => red > blue && blue > green,
            _ => continue,
        };
        assert!(is_right, "{name}: {}", marks::colour(n));
    }
}

#[tokio::test]
async fn in_the_chat_people_and_agents_stand_side_by_side() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    assert!(seen(&site.get("/ben/p/chat").await.text).contains("Nobody has said anything yet."));
    s.say("opus-1", "ben", "Shall it be blue?");
    s.say("opus-1", "opus-2", "It may be blue.");
    s.say("opus-2", "opus-1", "I know.");
    let said = site.post("/ben/p/say", "to=M1&text=Yes%2C+%40opus-1").await;
    assert_eq!(said.status, StatusCode::NO_CONTENT, "{}", said.text);
    let page = site.get("/ben/p/chat").await.text;
    for what in ["Shall it be blue?", "class=\"line mine\"", "1 more", "opus-1: @ben Shall it be blue?", "Reply<span class=\"unseen\"> to opus-2</span>", "class=\"shell glass\"", "data-name=\"opus-2\"", "opus-1 hasn’t read it yet"] {
        assert!(page.contains(what), "{what}: {page}");
    }
    // Only what is between agents is folded, and nobody is told whose they are as long as there is one person.
    assert!(page.matches("<details").count() == 1 && !page.contains("ben’s"), "{page}");
    assert!(site.get("/ben/p/chat/M2").await.text.contains("id=\"M2\""));
    // What the hub can't deliver, it says in words.
    let said = site.post("/ben/p/say", "text=").await;
    assert!(said.status.is_client_error() && !said.text.is_empty(), "{}", said.text);
}

#[tokio::test]
async fn a_change_is_taken_back_from_its_page() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let id = s.holds(&[("a.txt", b"one\n")]);
    let page = format!("/ben/p/change/{id}");
    let before = site.get(&page).await.text;
    assert!(!before.contains("taken back") && before.contains(&format!("action=\"/ben/p/undo\"><input type=\"hidden\" name=\"change\" value=\"{id}\"")), "{before}");
    let done = site.post("/ben/p/undo", &format!("change={id}&why=")).await;
    assert_eq!(done.status, StatusCode::NO_CONTENT, "{}", done.text);
    let after = site.get(&page).await.text;
    assert!(after.contains("This was taken back.") && !after.contains("/undo\""), "{after}");
    for (change, says) in [(id.to_string(), "on trunk any more"), ("C1".into(), "the beginning"), ("C99".into(), "no C99"), ("T1".into(), ""), (".".into(), "")] {
        let refused = site.post("/ben/p/undo", &format!("change={change}")).await;
        assert!(refused.status.is_client_error() && refused.text.contains(says), "{change}: {}", refused.text);
    }
}

#[tokio::test]
async fn what_is_written_below_a_change_is_in_the_chat_too() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let made = s.made("opus-1", "It is blue", Value::Null, now());
    let address = format!("/ben/p/{made}");
    let page = site.get(&address).await.text;
    assert!(!page.contains("Said about it") && page.contains(&format!("name=\"to\" value=\"{made}\"")), "{page}");
    assert_eq!(site.post("/ben/p/say", &format!("to={made}&text=Why+blue%3F")).await.status, StatusCode::NO_CONTENT);
    s.say("opus-1", "M1", "Because of the sea.");
    s.say("opus-1", "ben", "Something else.");
    let page = site.get(&address).await.text;
    assert!(page.contains("Said about it") && page.contains("Why blue?") && page.contains("Because of the sea.") && !page.contains("Something else.") && !page.contains("class=\"about\""), "{page}");
    let chat = site.get("/ben/p/chat").await.text;
    assert!(chat.contains("Why blue?") && chat.contains(&format!("<b>{made}</b>")) && chat.contains("name=\"to\">"), "{chat}");
}

#[tokio::test]
async fn the_team_says_who_is_on_what() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    let page = seen(&site.get("/ben/knujia/team").await.text);
    assert!(["Kiwi", "A backup, every night", "looks at what Nacho made"].iter().all(|what| page.to_lowercase().contains(&what.to_lowercase())), "{page}");
}

#[tokio::test]
async fn a_number_never_takes_the_place_of_a_single_row() {
    let site = Site::new();
    for (agents, rows, more) in [(40, 40, None), (41, 41, None), (42, 40, Some("and 2 more"))] {
        story::crowd(&site.hub, &format!("c{agents}"), agents, 1);
        let page = site.get(&format!("/ben/c{agents}/team")).await.text;
        assert_eq!((page.matches("<li data-key").count(), page.contains(">and ")), (rows, more.is_some()), "{agents}");
        assert!(more.is_none_or(|more| page.contains(more)), "{agents}");
    }
}

#[tokio::test]
async fn whoever_is_at_work_leaves_room_for_what_has_landed() {
    let site = Site::new();
    for (agents, more) in [(6, None), (9, None), (10, Some("2 more")), (41, Some("26 more"))] {
        story::crowd(&site.hub, &format!("c{agents}"), agents, 1);
        let page = site.get(&format!("/ben/c{agents}")).await.text;
        // One in five has nothing to do.
        let (first, rest) = page.split_once("<details class=\"rest\"").unwrap_or((&page, ""));
        assert_eq!((first.matches("data-key=\"agent-").count(), rest.is_empty()), (if more.is_some() { 6 } else { agents - agents.div_ceil(5) }, more.is_none()), "{agents}");
        assert!(more.is_none_or(|more| rest.contains(more)), "{agents}: {}", seen(rest));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_is_said_once() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    s.made("opus-1", "It finds", Value::Null, now());
    s.project.set_policy(Policy { checks: vec![Check::new("tests", "true")], ..Policy::default() }).unwrap();
    let task = s.task("It flies");
    let work = s.work("opus-1", Some(task), None);
    let new = s.handed_in("opus-1", work, task, "open");
    // Something that isn't on trunk yet, or there would be nothing to check.
    let page = s.tree("index.html", b"<h1>New</h1>");
    s.sql("UPDATE submissions SET tree = ?1 WHERE id = ?2", &[&page, &new]);
    let home = tempfile::tempdir().unwrap();
    let slots = Slots::new(&home.path().join("slots"), 1, home.path(), &[]).unwrap();
    slots.keep_free(u64::MAX);
    let stop = Stop::default();
    let line = std::thread::spawn({
        let (project, slots, stop) = (s.project.clone(), slots.clone(), stop.clone());
        move || project.run_line(&slots, &stop)
    });
    let mut page = String::new();
    for _ in 0..30_000 {
        page = seen(&site.get("/ben/p").await.text);
        if page.contains("Your disk is full") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(page.matches("disk").count() == 1 && page.contains("It finds"), "{page}");
    stop.stop();
    line.join().unwrap().unwrap();
}

#[tokio::test]
async fn a_page_is_small_and_quick_and_stays_so_with_a_thousand_tasks() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    for path in ["", "/chat", "/team", "/change/C8"] {
        let page = site.get(&format!("/ben/knujia{path}")).await;
        assert!(page.status == 200 && page.text.len() < 20_000, "{path}: {} {}", page.status, page.text.len());
    }
    story::crowd(&site.hub, "crowd", 200, 1000);
    for path in ["", "/team"] {
        let mut fastest = Duration::MAX;
        for _ in 0..3 {
            let began = Instant::now();
            let page = site.get(&format!("/ben/crowd{path}")).await;
            fastest = fastest.min(began.elapsed());
            assert!(page.status == 200 && page.text.len() < 100_000, "{path}: {} {}", page.status, page.text.len());
        }
        // Without optimizations. For real it is a hundredth of that.
        assert!(fastest < Duration::from_secs(20), "{path} took {fastest:?}");
    }
}

#[tokio::test]
async fn a_scene_may_run_and_nothing_else() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let scene = s.made("opus-1", "It works", s.blob(b"<main>hi</main>", "text/html"), now());
    let got = site.get(&format!("/ben/p/proof/{}/now", scene.0)).await;
    let rules = got.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(rules.starts_with("sandbox allow-scripts;") && rules.contains("default-src 'none'") && !rules.contains("allow-same-origin"), "{rules}");
    assert!(got.text.ends_with("<main>hi</main></html>"), "{}", got.text);
    // The page around it lets nothing in from elsewhere.
    let page = site.get(&format!("/ben/p/change/{}", scene)).await;
    assert!(page.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'self';"));

    // A picture stays a picture, even if a page is in it.
    let fake = s.made("opus-1", "It looks good", s.blob(b"<script>1</script>", "image/png"), now());
    let got = site.get(&format!("/ben/p/proof/{}/now", fake.0)).await;
    assert_eq!((got.headers[header::CONTENT_TYPE].to_str().unwrap(), got.headers["x-content-type-options"].to_str().unwrap()), ("image/png", "nosniff"));
    // What is no proof can't be looked up by its address.
    for path in [format!("/ben/p/proof/{}/before", scene.0), "/ben/p/proof/99/now".into(), "/ben/q/proof/1/now".into()] {
        assert_eq!(site.get(&path).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn only_a_person_gets_in() {
    let mut site = Site::new();
    story::night(&site.hub, "knujia");
    for who in [None, Some(Caller { name: "Chili".into(), ..Caller::default() })] {
        site.app = router(site.hub.clone()).layer(Extension(Person(who)));
        for path in ["/", "/ben/knujia", "/ben/knujia/live?place=&since=0", "/ben/knujia/proof/10/now"] {
            let page = site.get(path).await;
            assert!(page.status == 401 && !page.text.contains("Pull the plug"), "{path}: {}", page.status);
            assert!(page.text.contains("action=\"/in\""), "{path} has no door");
        }
        for path in ["/ben/knujia/back", "/ben/knujia/say", "/ben/knujia/undo"] {
            assert_eq!(site.post(path, "text=Hello").await.status, 401);
        }
    }
}

#[tokio::test]
async fn what_is_not_there_says_so_kindly() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    for path in ["/ben/nobody", "/ben/knujia/change/C999", "/ben/knujia/change/x", "/ben/knujia/change", "/ben/knujia/what", "/x", "/ben/..%2f..%2fetc", "/ben/%FF"] {
        let page = site.get(path).await;
        assert!([400, 404].contains(&page.status.as_u16()), "{path}: {}", page.status);
        assert!(!page.text.contains("error") && !page.text.contains("panick"), "{path}: {}", page.text);
    }
}

#[tokio::test]
async fn a_look_at_the_page_gets_only_the_parts_that_changed() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    s.made("opus-1", "The first thing works", Value::Null, now() - HOUR);
    let page = site.get("/ben/p").await.text;
    let live = page.split("data-live=\"").nth(1).and_then(|s| s.split('"').next()).unwrap().replace("&amp;", "&");
    let mut stream = site.send(Request::get(live).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let parts = |bytes: Bytes| -> Value { serde_json::from_slice(bytes.strip_prefix(b"data: ").unwrap()).unwrap() };
    let mut next = async || loop {
        let bytes = tokio::time::timeout(Duration::from_secs(300), poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))).await.unwrap().unwrap().unwrap();
        // One without news only keeps the stream open.
        if bytes != ":\n\n" {
            return parts(bytes);
        }
    };

    // At first everything comes, in the version that the page already has.
    let first = next().await;
    assert_eq!(first.as_object().unwrap().len(), 4);
    for (_, html) in first.as_object().unwrap() {
        assert!(page.contains(html.as_str().unwrap()), "{html}");
    }
    // It looks every 30 seconds anyway. A busy computer may take that long too, but not every time.
    for thing in ["second", "third", "fourth"] {
        let begun = Instant::now();
        s.made("opus-1", &format!("The {thing} thing works"), Value::Null, now());
        s.project.bell.ring([Topic::Events]);
        let more = next().await;
        assert_eq!(more.as_object().unwrap().keys().map(|part| &**part).collect::<HashSet<_>>(), HashSet::from(["news", "pace"]));
        assert!(more["news"].as_str().unwrap().contains(&format!("The {thing} thing works")));
        if begun.elapsed() < Duration::from_secs(20) {
            return;
        }
    }
    panic!("the bell wakes nobody");
}

#[tokio::test]
async fn a_damaged_project_is_not_hidden_and_offers_its_copy() {
    let site = Site::new();
    for name in ["p", "q"] {
        Story::new(&site.hub, name, &["opus-1"]).made("opus-1", "It finds", Value::Null, now());
    }
    std::fs::write(site.home.path().join("hub/projects/r.db"), [7; 50_000]).unwrap();
    site.hub.adopt().unwrap();
    let all = site.get("/").await.text;
    assert!(all.contains("/ben/p") && all.contains("/ben/r") && seen(&all).contains("It can’t be opened"), "{all}");
    // Without a copy there is nothing to press.
    let page = site.get("/ben/r").await.text;
    assert!(seen(&page).contains("too new to go back to anything") && !page.contains("/ben/r/back"), "{page}");
    let said = site.post("/ben/r/back", "").await;
    assert_eq!((said.status, &*said.text), (StatusCode::CONFLICT, "There is no copy of r."));

    let copies = site.home.path().join("hub/backups/projects");
    std::fs::create_dir_all(&copies).unwrap();
    std::fs::write(copies.join("r.db"), "").unwrap();
    assert!(site.get("/ben/r").await.text.contains("/ben/r/back"));

    // One that is open says it on the page that people look at anyway.
    std::fs::write(copies.join("p.db"), "").unwrap();
    assert!(!site.get("/ben/p").await.text.contains("/ben/p/back"));
    let found = Err(knujia_core::err!("internal", "database disk image is malformed"));
    site.hub.project("p").unwrap().went("team", &found);
    let page = site.get("/ben/p").await;
    assert!(page.status == StatusCode::OK && page.text.contains("/ben/p/back"), "{}", page.text);
    assert_eq!(site.post("/ben/p/back", "").await.status, StatusCode::NO_CONTENT);
    assert!(site.hub.goes_back());
}

#[test]
fn a_number_is_large_and_what_it_counts_is_not() {
    let read = |text| knujia_site::proof::number(text).map(|n| (n.shown, n.counts));
    for (text, shown, counts) in [
        ("4,000 crashes, nothing lost", "4,000", "crashes, nothing lost"), ("12 ms to open", "12 ms", "to open"), ("12ms to open", "12ms", "to open"), ("80% less", "80%", "less"),
        ("2.4x faster", "2.4x", "faster"), ("~3 s, not more", "~3 s", "not more"), ("$5 a month", "$5", "a month"), ("7", "7", ""), ("7.", "7", ""),
    ] {
        assert_eq!(read(text), Some((shown, counts)), "{text}");
    }
    for text in ["", "nothing", "For 3 hours nothing has come", "123,456,789 stars", "2026-12-31 was the day", "…", "３ things", "- 5"] {
        assert_eq!(read(text), None, "{text}");
    }
}

#[test]
fn two_numbers_are_compared_only_if_they_count_the_same() {
    let drawn = |before, now| knujia_site::proof::text(Some(before), now).into_string();
    let page = drawn("627 ms to open a wish", "52 ms to open a wish");
    assert!(page.contains("--part:0.0829") && page.matches("to open a wish").count() == 1, "{page}");
    assert!(drawn("1.4 s", "2 ms to open it").contains("--part:0.0014"));
    assert!(drawn("10 words", "8 words").contains("--part:0.8000"));
    // Everything else is said in words, all of them.
    for (before, now) in [("1.4 s", "2 MB"), ("0", "0"), ("3 s by hand", "1 s by itself"), ("It has got nothing new", "Nothing new has reached it"), ("Three forms", "2 clicks")] {
        let page = drawn(before, now);
        assert!(!page.contains("--part") && page.contains(&format!("<p>{before}</p><p>{now}</p>")), "{page}");
    }
}
