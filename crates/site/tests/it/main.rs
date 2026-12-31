//! The site as a browser gets it, over a hub with a night's work in it.

#[allow(dead_code)]
mod story;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use axum::{Extension, Router};
use futures_core::Stream;
use knujia_checks::{Slots, Stop};
use knujia_core::objects::EMPTY_TREE;
use knujia_core::policy::{Check, Policy};
use knujia_core::time::now;
use knujia_hub::{Caller, Hub, Topic};
use knujia_hub::server::Person;
use knujia_site::router;
use serde_json::{Value, json};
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
        for name in ["aria-label", "alt", "title", "placeholder", "data-write", "data-title"] {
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
    html.split("href=\"").skip(1).filter_map(|s| s.split('"').next()).filter(|to| to.starts_with("/p/")).map(String::from).collect()
}

#[tokio::test]
async fn nobody_ever_sees_an_id_a_path_or_the_words_of_the_workshop() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    let mut todo = vec!["/".to_string(), "/p/knujia".into()];
    let mut done: Vec<String> = vec![];
    while let Some(path) = todo.pop() {
        if done.contains(&path) {
            continue;
        }
        let page = site.get(&path).await;
        assert!(page.status == 200 || path == "/", "{path}: {}", page.status);
        let text = seen(&page.text);
        for word in text.split(|c: char| c.is_whitespace() || "“”\"(),.!?:;".contains(c)).filter(|word| !word.is_empty()) {
            let is_id = word.len() > 1 && word.starts_with(['T', 'C', 'S', 'M', 'W']) && word[1..].chars().all(|c| c.is_ascii_digit());
            let is_code = word.contains(['/', '\\', '_', '{', '<']) || word.contains("::") || word.ends_with(".rs") || word == "rs";
            let is_workshop = ["merge", "trunk", "commit", "branch", "review", "submission", "workspace", "task", "deploy", "repository", "check"].iter().any(|w| word.to_lowercase().starts_with(w));
            assert!(!is_id && !is_code && !is_workshop, "“{word}” is on {path}");
        }
        todo.extend(links(&page.text));
        done.push(path);
    }
    assert!(done.len() > 12, "only {done:?}");
}

#[tokio::test]
async fn what_agents_and_people_write_is_never_part_of_the_page() {
    let site = Site::new();
    let evil = "<script>alert(1)</script>\"'><img src=x onerror=alert(1)>";
    let s = Story::new(&site.hub, "evil", &["opus-1", "opus-2"]);
    let goal = s.wish(evil, 1, "open");
    let made = s.made("opus-1", Some(goal), &format!("{evil}\n{evil}\nNot: {evil}, because {evil}"), json!({ "text": evil }), now() - HOUR);
    s.made("opus-1", Some(goal), &format!("{evil} 2"), s.blob(b"x", "image/png"), now() - HOUR);
    let part = s.part(Some(goal), evil, "open");
    s.work("opus-2", Some(part), None, &[]);
    s.says("opus-1", "ben", evil, json!([format!("{evil}: {evil}"), "No"]), now());
    s.says("ben", "opus-1", evil, json!([]), now());
    for path in ["", "/goals", "/team", &format!("/goal/{}", goal.0), &format!("/outcome/{}", made.0)] {
        let page = site.get(&format!("/p/evil{path}")).await.text;
        assert!(page.contains("&lt;script&gt;"), "{path} shows nothing of it");
        assert!(!page.contains("<script>") && !page.contains("<img src=x") && !page.contains("\"'>"), "{path}");
    }
}

#[tokio::test]
async fn a_page_is_small_and_quick_and_stays_so_with_a_thousand_tasks() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    for path in ["", "/goals", "/goal/2", "/team", "/outcome/10"] {
        let page = site.get(&format!("/p/knujia{path}")).await;
        assert!(page.status == 200 && page.text.len() < 20_000, "{path}: {} {}", page.status, page.text.len());
    }
    story::crowd(&site.hub, "crowd", 200, 1000);
    for path in ["", "/goals", "/team"] {
        let mut fastest = Duration::MAX;
        for _ in 0..3 {
            let began = Instant::now();
            let page = site.get(&format!("/p/crowd{path}")).await;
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
    let scene = s.made("opus-1", None, "It works", s.blob(b"<main>hi</main>", "text/html"), now());
    let got = site.get(&format!("/p/p/proof/{}/now", scene.0)).await;
    let rules = got.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(rules.starts_with("sandbox allow-scripts;") && rules.contains("default-src 'none'") && !rules.contains("allow-same-origin"), "{rules}");
    assert!(got.text.ends_with("<main>hi</main></html>"), "{}", got.text);
    // The page around it lets nothing in from elsewhere.
    let page = site.get(&format!("/p/p/outcome/{}", scene.0)).await;
    assert!(page.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'self';"));

    // A picture stays a picture, even if a page is in it.
    let fake = s.made("opus-1", None, "It looks good", s.blob(b"<script>1</script>", "image/png"), now());
    let got = site.get(&format!("/p/p/proof/{}/now", fake.0)).await;
    assert_eq!((got.headers[header::CONTENT_TYPE].to_str().unwrap(), got.headers["x-content-type-options"].to_str().unwrap()), ("image/png", "nosniff"));
    // What is no proof can't be looked up by its address.
    for path in [format!("/p/p/proof/{}/before", scene.0), "/p/p/proof/99/now".into(), "/p/q/proof/1/now".into()] {
        assert_eq!(site.get(&path).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn only_a_person_gets_in() {
    let mut site = Site::new();
    story::night(&site.hub, "knujia");
    for who in [None, Some(Caller { name: "opus-1".into(), ..Caller::default() })] {
        site.app = router(site.hub.clone()).layer(Extension(Person(who)));
        for path in ["/", "/p/knujia", "/p/knujia/live?place=&since=0", "/p/knujia/proof/10/now"] {
            let page = site.get(path).await;
            assert!(page.status == 401 && !page.text.contains("Pull the plug"), "{path}: {}", page.status);
            assert!(page.text.contains("action=\"/in\""), "{path} has no door");
        }
        assert_eq!(site.post("/p/knujia/wish", "text=hi").await.status, 401);
    }
}

#[tokio::test]
async fn the_first_sentence_is_a_wish_at_once() {
    let site = Site::new();
    Story::new(&site.hub, "tide-tables", &["opus-1"]);
    assert!(site.get("/p/tide-tables").await.text.contains("What do you want to have?"));
    let sent = site.post("/p/tide-tables/wish", "text=A+page+that+says+when+I+can+go+swimming").await;
    assert_eq!(sent.status, StatusCode::NO_CONTENT);
    let page = seen(&site.get("/p/tide-tables/goals").await.text);
    assert!(page.contains("“A page that says when I can go swimming”"), "{page}");
    // From now on there is something to look at.
    assert!(!site.get("/p/tide-tables").await.text.contains("What do you want to have?"));
}

#[tokio::test]
async fn what_is_said_about_an_outcome_goes_to_its_maker_and_stands_there() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    let made = s.made("opus-1", None, "The tides, at a glance", Value::Null, now());
    let path = format!("/p/p/outcome/{}", made.0);
    let about = format!("{made} “The tides, at a glance”");
    assert!(site.get(&path).await.text.contains(&format!("name=\"about\" value=\"{about}\"")));
    let encoded: String = about.bytes().map(|b| format!("%{b:02X}")).collect();
    assert_eq!(site.post("/p/p/say", &format!("text=Bigger+please&to=&about={encoded}&spot=top+left")).await.status, StatusCode::NO_CONTENT);
    let heard: String = s.project.read(|view| view.value("SELECT about FROM messages WHERE text = 'Bigger please'", ())).unwrap().unwrap();
    assert_eq!(heard, format!("{about}, top left"));
    for path in [path.as_str(), "/p/p"] {
        let page = seen(&site.get(path).await.text);
        assert!(page.contains("Bigger please") && !page.contains("top left") && !page.contains(&made.to_string()), "{page}");
    }
}

#[tokio::test]
async fn what_is_not_there_says_so_kindly() {
    let site = Site::new();
    story::night(&site.hub, "knujia");
    for path in ["/p/nobody", "/p/knujia/outcome/999", "/p/knujia/goal/999", "/p/knujia/outcome/x", "/p/knujia/what", "/x", "/p/..%2f..%2fetc", "/p/%FF"] {
        let page = site.get(path).await;
        assert!([400, 404].contains(&page.status.as_u16()), "{path}: {}", page.status);
        assert!(!page.text.contains("error") && !page.text.contains("panick"), "{path}: {}", page.text);
    }
}

#[tokio::test]
async fn a_look_at_the_page_gets_only_the_parts_that_changed() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    s.made("opus-1", None, "The first thing works", Value::Null, now() - HOUR);
    let page = site.get("/p/p").await.text;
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
        s.made("opus-1", None, &format!("The {thing} thing works"), Value::Null, now());
        s.project.bell.ring([Topic::Events]);
        let more = next().await;
        assert_eq!(more.as_object().unwrap().keys().collect::<Vec<_>>(), ["news"]);
        assert!(more["news"].as_str().unwrap().contains(&format!("The {thing} thing works")));
        if begun.elapsed() < Duration::from_secs(20) {
            return;
        }
    }
    panic!("the bell wakes nobody");
}

#[tokio::test]
async fn the_product_runs_under_an_address_of_its_own_and_can_be_pulled_through_time() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    assert!(!site.get("/p/p").await.text.contains("Try it"));
    // Before anybody has made anything better there is only now.
    s.shows("ben", "", "<h1>Zero</h1>");
    let page = site.get("/p/p/try").await;
    assert!(page.status == 200 && page.text.contains("<iframe") && !page.text.contains("class=\"time\""));
    let first = s.shows("opus-1", "A first page", "<h1>One</h1>");
    s.shows("opus-1", "A better page", "<h1>Two</h1>");
    // It stands before the news, so nobody has to scroll for it.
    let today = site.get("/p/p").await.text;
    assert!(today.contains("href=\"/p/p/try\"") && today.find("Try it") < today.find("A better page"), "{}", seen(&today));

    let page = site.get("/p/p/try").await;
    let address = page.text.split("<iframe src=\"").nth(1).and_then(|s| s.split('"').next()).unwrap();
    assert!(address.starts_with("http://") && address.contains(".localhost:"), "{address}");
    assert!(page.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("frame-src 'self' http://localhost:* http://*.localhost:*"));
    assert!(seen(&page.text).contains("A first page") && seen(&page.text).contains("Now"), "{}", seen(&page.text));
    // What it was then has another address. A moment that nobody knows has none.
    let then = site.get(&format!("/p/p/door?at={first}")).await;
    assert!(then.status == 200 && then.text != address && then.text.starts_with("http://"), "{}", then.text);
    assert_eq!(site.get("/p/p/try?at=C99").await.status, 404);
}

#[tokio::test]
async fn an_unfinished_page_can_be_tried_from_today_and_from_its_wish() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let goal = s.wish("a page about tides", 1, "open");
    let page = s.shows("ben", "", "<h1>One</h1>");
    s.sql("UPDATE changes SET tree = ?1 WHERE id = ?2", &[&*EMPTY_TREE, &s.made("ben", None, "", Value::Null, now())]);
    let work = s.work("opus-1", Some(goal), None, &[]);
    assert!(!site.get("/p/p").await.text.contains("Try it"));
    s.sql("UPDATE workspaces SET tree = (SELECT tree FROM changes WHERE id = ?1) WHERE id = ?2", &[&page, &work]);
    s.sql("UPDATE agents SET workspace = ?1 WHERE name = 'opus-1'", &[&work]);
    for path in ["/p/p", "/p/p/goals"] {
        let page = site.get(path).await.text;
        assert!(page.contains("href=\"/p/p/try?at=opus-1\""), "{path}: {page}");
    }
    for path in ["/p/p/try", "/p/p/try?at=opus-1"] {
        let page = site.get(path).await.text;
        assert!(page.contains("<iframe") && seen(&page).contains("not finished yet"), "{path}: {}", seen(&page));
    }
}

#[tokio::test]
async fn a_question_comes_first_and_keeps_its_answers() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    s.wish("photos", 1, "open");
    let asked = s.says("opus-1", "ben", "Where should they be?", json!(["Only here", "Everywhere"]), now());
    let page = site.get("/p/p").await.text;
    assert!(!page.contains("Nothing new yet") && page.contains("If you don’t answer by ") && !page.contains("aria-pressed"), "{}", seen(&page));
    assert_eq!(site.post("/p/p/say", &format!("to={asked}&text=Everywhere")).await.status, StatusCode::NO_CONTENT);
    let page = site.get("/p/p").await.text;
    assert!(page.contains("value=\"Everywhere\" aria-pressed=\"true\"") && page.contains("value=\"Only here\" aria-pressed=\"false\""), "{page}");
    assert!(page.find("Nothing new yet") < page.find("Where should they be?") && !page.contains("If you don’t answer"));
    // Another one can still be pressed.
    assert_eq!(site.post("/p/p/say", &format!("to={asked}&text=Only+here")).await.status, StatusCode::NO_CONTENT);
    assert!(site.get("/p/p").await.text.contains("value=\"Only here\" aria-pressed=\"true\""));
}

#[tokio::test]
async fn if_nobody_can_work_every_page_says_why() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["claude"]);
    let goal = s.wish("photos", 1, "open");
    let why = "Claude’s account is used up until 3:00. Then it goes on by itself.";
    let pages = ["/p/p".to_string(), "/p/p/team".into(), format!("/p/p/goal/{}", goal.0)];
    for path in &pages {
        assert!(site.get(path).await.text.contains("Nobody is at it right now."), "{path}");
    }
    s.sql("INSERT INTO crew (agent, program, model, dir, session, until, strikes, trouble) VALUES ('claude', 'claude', '', '/nowhere', '', ?1, 0, ?2)", &[&(now() + HOUR), &why]);
    for path in &pages {
        let page = site.get(path).await.text;
        assert!(page.contains(why), "{path}: {}", seen(&page));
    }
}

#[tokio::test]
async fn of_many_things_that_got_better_one_sees_six_and_first_what_can_be_seen() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let today = async || site.get("/p/p").await.text;
    let count = |page: &str, what: &str| page.matches(what).count();
    s.made("opus-1", None, "Seen", json!({ "text": "400 things" }), now() - HOUR);
    for i in 1..=5 {
        s.made("opus-1", None, &format!("Said {i}"), Value::Null, now());
    }
    let page = today().await;
    assert_eq!((count(&page, "class=\"card\""), count(&page, "data-key=\"line")), (1, 5));
    assert!(page.find("Seen") < page.find("Said"));
    for i in 2..=7 {
        s.made("opus-1", None, &format!("Seen {i}"), json!({ "text": "400 things" }), now());
    }
    let page = today().await;
    assert_eq!((count(&page, "class=\"card\""), count(&page, "data-key=\"line")), (6, 0));
    assert!(seen(&page).contains("Twelve things"), "{}", seen(&page));
}

#[tokio::test]
async fn no_wish_that_came_true_is_an_empty_block() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    for (wish, people, proof) in [("Search", "It finds", Value::Null), ("Faster", "It flies", json!({ "text": "2 ms", "before": { "text": "1.4 s" } })), ("Safe", "It holds", Value::Null)] {
        let goal = s.wish(wish, 1, "done");
        s.made("opus-1", Some(goal), people, proof, now());
    }
    let page = seen(&site.get("/p/p/goals").await.text);
    assert!(["It finds", "2 ms", "It holds"].iter().all(|what| page.contains(what)), "{page}");
}

#[tokio::test]
async fn what_made_several_wishes_come_true_is_shown_once() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let made = s.made("opus-1", None, "Your team has faces", json!({ "text": "2 eyes" }), now());
    for wish in ["no circles", "softer colours", "simpler shapes"] {
        let goal = s.wish(wish, 1, "done");
        s.sql("UPDATE tasks SET result = ?1 WHERE id = ?2", &[&made.to_string(), &goal]);
    }
    let page = site.get("/p/p/goals").await.text;
    assert_eq!((page.matches("class=\"card\"").count(), page.matches("class=\"lines\"").count()), (1, 1), "{}", seen(&page));
    assert!(["no circles", "softer colours", "simpler shapes"].iter().all(|wish| page.contains(wish)));
}

#[tokio::test]
async fn a_way_that_was_not_taken_is_told_and_can_still_be_had() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let made = s.made("opus-1", None, "Pull the plug\nNothing is lost.\nNot: every minute, because a minute is long", Value::Null, now());
    let page = site.get(&format!("/p/p/outcome/{}", made.0)).await.text;
    assert!(seen(&page).contains("Decided against: "), "{}", seen(&page));
}

#[tokio::test]
async fn a_number_never_takes_the_place_of_a_single_row() {
    let site = Site::new();
    for (project, all) in [("few", 16), ("many", 17)] {
        let names: Vec<String> = (0..all).map(|i| format!("agent-{i}")).collect();
        Story::new(&site.hub, project, &names.iter().map(String::as_str).collect::<Vec<_>>());
    }
    assert!(!site.get("/p/few/team").await.text.contains(" more"));
    assert!(site.get("/p/many/team").await.text.contains("and 5 more"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_is_said_once() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let page = s.shows("opus-1", "", "<h1>New</h1>");
    let old = s.made("opus-1", None, "It finds", Value::Null, now());
    s.sql("UPDATE changes SET tree = ?1 WHERE id = ?2", &[&*EMPTY_TREE, &old]);
    s.project.set_policy(Policy { checks: vec![Check::new("tests", "true")], ..Policy::default() }).unwrap();
    let part = s.part(None, "It flies", "open");
    let work = s.work("opus-1", Some(part), None, &[]);
    let new = s.handed_in("opus-1", work, part, "open", "It flies");
    s.sql("UPDATE submissions SET tree = (SELECT tree FROM changes WHERE id = ?1) WHERE id = ?2", &[&page, &new]);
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
        page = seen(&site.get("/p/p").await.text);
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
async fn a_damaged_project_is_not_hidden_and_offers_its_copy() {
    let site = Site::new();
    for name in ["p", "q"] {
        Story::new(&site.hub, name, &["opus-1"]).made("opus-1", None, "It finds", Value::Null, now());
    }
    std::fs::write(site.home.path().join("hub/projects/r.db"), [7; 50_000]).unwrap();
    let all = site.get("/").await.text;
    assert!(all.contains("/p/p") && all.contains("/p/r") && seen(&all).contains("It can’t be opened"), "{all}");
    // Without a copy there is nothing to press.
    let page = site.get("/p/r").await.text;
    assert!(seen(&page).contains("too new to go back to anything") && !page.contains("/p/r/back"), "{page}");
    let said = site.post("/p/r/back", "").await;
    assert_eq!((said.status, &*said.text), (StatusCode::CONFLICT, "There is no copy of r."));

    let copies = site.home.path().join("hub/backups/projects");
    std::fs::create_dir_all(&copies).unwrap();
    std::fs::write(copies.join("r.db"), "").unwrap();
    assert!(site.get("/p/r").await.text.contains("/p/r/back"));

    // One that is open says it on the page that people look at anyway.
    std::fs::write(copies.join("p.db"), "").unwrap();
    assert!(!site.get("/p/p").await.text.contains("/p/p/back"));
    let found = Err(knujia_core::err!("internal", "database disk image is malformed"));
    site.hub.project("p").unwrap().went("team", &found);
    let page = site.get("/p/p").await;
    assert!(page.status == StatusCode::OK && page.text.contains("/p/p/back"), "{}", page.text);
    assert_eq!(site.post("/p/p/back", "").await.status, StatusCode::NO_CONTENT);
    assert!(site.hub.goes_back());
}

#[tokio::test]
async fn a_wish_that_nobody_said_a_word_about_is_still_a_sentence() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let (open, done) = (s.wish("photos of the sea", 2, "open"), s.wish("print them", 1, "done"));
    s.work("opus-1", Some(open), None, &[]);
    s.made("opus-1", Some(done), "", Value::Null, now());
    s.sql("UPDATE tasks SET done = ?1 WHERE id = ?2", &[&now(), &done]);
    let today = site.get("/p/p").await.text;
    assert!(today.contains("One thing got better") && today.contains(&format!("href=\"/p/p/goal/{}\"", done.0)) && !today.contains("Nothing new yet"), "{}", seen(&today));
    let goals = site.get("/p/p/goals").await.text;
    assert!(goals.contains("“photos of the sea”") && goals.contains("“print them”") && !goals.contains("class=\"stairs"), "{}", seen(&goals));
    for (goal, says) in [(open, "opus-1 is at it."), (done, "It came true.")] {
        let page = site.get(&format!("/p/p/goal/{}", goal.0)).await.text;
        assert!(seen(&page).contains(says) && !page.contains("class=\"stairs"), "{}", seen(&page));
    }
}

#[tokio::test]
async fn of_very_many_things_the_page_knows_the_number_and_shows_the_newest() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    for i in 1..=80 {
        s.made("opus-1", None, &format!("Thing {i} works"), Value::Null, now());
    }
    let page = site.get("/p/p").await.text;
    assert!(page.contains("80 things got better") && page.contains("Thing 80 works") && !page.contains("Thing 74 works"), "{}", seen(&page));
    // And of a long way to a wish, its last part.
    let goal = s.wish("everything", 1, "open");
    s.sql("UPDATE changes SET task = ?1", &[&goal]);
    let page = site.get(&format!("/p/p/goal/{}", goal.0)).await.text;
    assert!(page.contains("Thing 80 works") && !page.contains("Thing 50 works") && page.len() < 20_000, "{}", page.len());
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

#[test]
fn numbers_have_as_few_digits_as_say_enough() {
    for (value, text) in [(0.0, "0"), (5.0, "5"), (2.345, "2.35"), (41.27, "41.3"), (1234.5, "1,234"), (1_234_567.0, "1,234,567"), (-1234.0, "-1,234"), (100.0, "100"), (-100.0, "-100")] {
        assert_eq!(knujia_site::stairs::number(value), text);
    }
}
