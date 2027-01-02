//! Tests for live streams, lazy folds, fold pages, and zstd compression.

use super::{Site, read};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::middleware;
use axum::routing::get;
use futures_core::Stream;
use knujia_core::ids::MessageId;
use knujia_core::time::now;
use knujia_hub::Topic;
use serde_json::Value;
use std::future::poll_fn;
use std::io::Read;
use std::pin::Pin;
use std::time::Duration;
use tower::ServiceExt;

use super::story::Story;

fn part_version(html: &str, name: &str) -> String {
    let needle = format!("id=\"{name}\" data-v=\"");
    html.split_once(&needle).unwrap().1.split('"').next().unwrap().to_string()
}

fn live_url(html: &str) -> String {
    html.split("data-live=\"").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&")
}

#[tokio::test]
async fn live_stream_skips_matching_versions_and_sends_whole_parts_over_zstd() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    s.say("opus-1", "ben", "First line");

    let page = site.get("/ben/p/chat").await.text;
    let v_talk = part_version(&page, "talk");
    let v_names = part_version(&page, "names");
    let base_live = live_url(&page);

    // Connecting with matching versions sends only a heartbeat comment, never the unchanged parts.
    let url = format!("{base_live}&v=talk:{v_talk},names:{v_names}");
    let mut plain = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(10), poll_fn(|cx| Pin::new(&mut plain).poll_next(cx))).await.unwrap().unwrap().unwrap();
    assert_eq!(first, Bytes::from_static(b":\n\n"));

    // After a new message, the stream sends the whole changed part (and not `names`).
    s.say("opus-2", "ben", "Second line");
    s.project.memory.bell.ring([Topic::Chat]);
    let event = loop {
        let chunk = tokio::time::timeout(Duration::from_secs(10), poll_fn(|cx| Pin::new(&mut plain).poll_next(cx))).await.unwrap().unwrap().unwrap();
        if chunk != ":\n\n" {
            break chunk;
        }
    };
    let parsed: Value = serde_json::from_slice(event.strip_prefix(b"data: ").unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["talk"]);
    let html = obj["talk"].as_str().unwrap();
    assert!(html.starts_with("<div class=\"part\" id=\"talk\" data-v=\"") && html.contains("First line") && html.contains("Second line") && !html.contains("<template"), "{html}");

    // Now test the zstd-packed stream: each event flushes immediately and repeated parts shrink dramatically.
    let resp = site.send(Request::get(&base_live).header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(resp.headers()[header::CONTENT_ENCODING], "zstd");
    assert!(resp.headers().get_all(header::VARY).iter().any(|v| v.to_str().unwrap().contains("accept-encoding")));
    let mut stream = resp.into_body().into_data_stream();

    let mut raw = Vec::new();
    let mut next_chunk = async || {
        let chunk = tokio::time::timeout(Duration::from_secs(10), poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))).await.unwrap().unwrap().unwrap();
        raw.extend_from_slice(&chunk);
        let mut dec = zstd::stream::read::Decoder::new(&raw[..]).unwrap();
        let mut out = String::new();
        let _ = dec.read_to_string(&mut out);
        (chunk.len(), out)
    };

    let (first_bytes, decoded) = next_chunk().await;
    assert!(decoded.contains("Second line"), "{decoded}");

    s.say("opus-1", "ben", "Third line over zstd");
    s.project.memory.bell.ring([Topic::Chat]);
    let (second_bytes, decoded) = loop {
        let (n, text) = next_chunk().await;
        if text.contains("Third line over zstd") {
            break (n, text);
        }
    };
    assert!(decoded.contains("Third line over zstd"));
    assert!(second_bytes < first_bytes && second_bytes < 512, "first={first_bytes}, second={second_bytes}");
}

#[tokio::test]
async fn folds_below_a_change_are_drawn_inline_not_as_chat_ranges() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    let change = s.made("opus-1", "Blue sky", Value::Null, now());
    s.say("opus-1", &change.to_string(), "@opus-2 Checking the change.");
    for i in 0..8 {
        s.say("opus-1", "opus-2", &format!("Unrelated noise {i}."));
    }
    s.say("opus-2", &change.to_string(), "@opus-1 Looks good.");
    s.say("opus-1", &change.to_string(), "@opus-2 Ready.");
    s.say("opus-2", &change.to_string(), "@opus-1 Shipped.");
    s.say("ben", &change.to_string(), "Thanks!");

    let page = site.get(&format!("/ben/p/{change}")).await.text;
    assert!(page.contains("Checking the change.") && page.contains("Looks good.") && page.contains("Ready.") && page.contains("Shipped."), "{page}");
    assert!(!page.contains("Unrelated noise"), "unrelated chat leaked into change page");
    assert!(!page.contains("data-fold=") && !page.contains("older-fold"), "folds below a change must be inline: {page}");
}

#[tokio::test]
async fn opening_a_fold_reads_more_than_a_hundred_messages_and_only_those() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    for i in 1..=135 {
        s.say("opus-1", "opus-2", &format!("Fold message {i}."));
    }
    let page = site.get("/ben/p/chat/M10-M125").await;
    assert_eq!(page.status, StatusCode::OK);
    for want in ["Fold message 10.", "Fold message 60.", "Fold message 125."] {
        assert!(page.text.contains(want), "missing {want}");
    }
    for skip in ["Fold message 9.", "Fold message 126."] {
        assert!(!page.text.contains(skip), "unexpected {skip}");
    }
    let read_by_ben = |id: i64| s.project.read(|v| v.value::<i64>("SELECT 1 FROM receipts WHERE agent = 'ben' AND message = ?1 AND read IS NOT NULL", (id,))).unwrap().is_some();
    assert_eq!([1, 9, 10, 60, 125, 126, 135].map(read_by_ben), [false, false, true, true, true, false, false]);
    assert_eq!(site.get("/ben/p/chat/M999-M1000").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_closed_fold_fingerprint_changes_when_a_message_inside_it_is_read() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1", "opus-2"]);
    s.say("opus-1", "opus-2", "Did you check it?");
    s.say("opus-1", "opus-2", "Still waiting.");
    s.say("ben", "", "Morning!");
    // Another agent exchange after ben's message makes M1..M2 an earlier closed fold.
    s.say("opus-2", "opus-1", "Looking now.");

    let fv = |html: &str| html.split_once("data-fv=\"").unwrap().1.split('"').next().unwrap().to_string();
    let before = site.get("/ben/p/chat").await.text;
    let fv_before = fv(&before);
    s.project.saw("opus-2", &[MessageId(1), MessageId(2)]).unwrap();
    let after = site.get("/ben/p/chat").await.text;
    let fv_after = fv(&after);
    assert_ne!(fv_before, fv_after, "fold fingerprint must change when read receipts change");
}

#[tokio::test]
async fn compression_handles_zstd_q0_binary_and_bodies_over_sixteen_megabytes() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let pic = s.made("opus-1", "Picture", s.blob(b"PNGDATA\0\x01\x02", "image/png"), now());
    for i in 0..10 {
        s.say("opus-1", "ben", &format!("Compressible message {i} with repeated words words words."));
    }

    // HTML with zstd compresses and round-trips identically.
    let plain = site.get("/ben/p/chat").await;
    let packed = site.send(Request::get("/ben/p/chat").header(header::ACCEPT, "text/html").header(header::ACCEPT_ENCODING, "gzip, zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(packed.headers()[header::CONTENT_ENCODING], "zstd");
    let vary: Vec<&str> = packed.headers().get_all(header::VARY).iter().map(|v| v.to_str().unwrap()).collect();
    assert!(vary.iter().any(|v| v.eq_ignore_ascii_case("accept")) && vary.iter().any(|v| v.eq_ignore_ascii_case("accept-encoding")), "{vary:?}");
    let raw = to_bytes(packed.into_body(), usize::MAX).await.unwrap();
    assert!(raw.len() < plain.text.len());
    let unpacked = zstd::bulk::decompress(&raw, 4 << 20).unwrap();
    assert_eq!(String::from_utf8(unpacked).unwrap(), plain.text);

    // zstd;q=0 is respected.
    let refused = read(site.send(Request::get("/ben/p/chat").header(header::ACCEPT, "text/html").header(header::ACCEPT_ENCODING, "zstd;q=0").body(Body::empty()).unwrap()).await).await;
    assert!(!refused.headers.contains_key(header::CONTENT_ENCODING));
    assert_eq!(refused.text, plain.text);

    // Binary media is untouched.
    let img = site.send(Request::get(format!("/ben/p/proof?of={}&which=now", pic.0)).header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await;
    assert_eq!(img.status(), StatusCode::OK);
    assert!(!img.headers().contains_key(header::CONTENT_ENCODING));

    // A 17 MB compressible body passes through untouched instead of turning into an empty 200.
    const BIG: usize = 17 << 20;
    let app = Router::new()
        .route("/big", get(|| async { ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "a".repeat(BIG)) }))
        .layer(middleware::from_fn(knujia_site::pack::compress));
    let resp = app.oneshot(Request::get("/big").header(header::ACCEPT_ENCODING, "zstd").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key(header::CONTENT_ENCODING));
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.len(), BIG);
}

fn all_versions(html: &str) -> String {
    let mut parts = Vec::new();
    for piece in html.split("class=\"part\" id=\"").skip(1) {
        let Some((id, rest)) = piece.split_once("\" data-v=\"") else { continue };
        let Some((v, _)) = rest.split_once('"') else { continue };
        parts.push(format!("{id}:{v}"));
    }
    parts.join(",")
}

async fn next_frame(stream: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin)) -> Bytes {
    tokio::time::timeout(Duration::from_secs(15), poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx))).await.unwrap().unwrap().unwrap()
}

async fn next_event(stream: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin)) -> Value {
    loop {
        let chunk = next_frame(stream).await;
        if chunk != ":\n\n" {
            return serde_json::from_slice(chunk.strip_prefix(b"data: ").unwrap()).unwrap();
        }
    }
}

#[tokio::test]
async fn home_live_updates_for_any_project_and_never_leaks_between_users() {
    let site = Site::new();
    let projects: Vec<Story> = (0..5).map(|i| Story::new(&site.hub, &format!("p{i}"), &["opus-1"])).collect();
    for p in &projects {
        p.made("opus-1", "Initial work", Value::Null, now() - 60_000);
    }

    let page = site.get("/").await.text;
    let url = format!("/live?v={}", all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Topic::Chat in p2 updates needs + bell dot.
    projects[2].say("opus-1", "ben", "Should we ship p2?");
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj["needs"].as_str().unwrap().contains("Should we ship p2?"), "{ev}");
    assert!(obj["bell"].as_str().unwrap().contains("class=\"dot\""), "{ev}");

    // Topic::Landing in p4 updates since + lively + activity.
    projects[4].made("opus-1", "Shipped p4 feature", Value::Null, now());
    projects[4].project.memory.bell.ring([Topic::Landing]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj["activity"].as_str().unwrap().contains("Shipped p4 feature"), "{ev}");
    assert!(obj.contains_key("since") && obj.contains_key("lively"), "{ev}");

    // Topic::Events in p1 (agent begins a task) updates lively.
    let task = projects[1].task("Build cache");
    projects[1].work("opus-1", Some(task), None);
    projects[1].project.memory.bell.ring([Topic::Events]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj["lively"].as_str().unwrap().contains("1 agent at work"), "{ev}");

    // Another user's Home /live stream only sees their own projects, never ben's.
    site.hub.people.write(|db| knujia_hub::people::add_person(db, "eve")).unwrap();
    let eve_caller = knujia_hub::Caller::person("eve");
    let eve_site = Site { app: knujia_site::router(site.hub.clone()).layer(axum::Extension(knujia_hub::server::Person(Some(eve_caller)))), hub: site.hub.clone(), home: tempfile::tempdir().unwrap() };
    let eve_proj = site.hub.begin("eve", "secret").unwrap();
    eve_proj.meet(&knujia_hub::Caller::person("eve"), true).unwrap();
    let mut eve_stream = eve_site.send(Request::get("/live").body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let eve_first = next_event(&mut eve_stream).await;
    let eve_text = eve_first.to_string();
    assert!(eve_text.contains("secret") && !eve_text.contains("Shipped p4 feature") && !eve_text.contains("Should we ship p2?"), "{eve_text}");
}

#[tokio::test]
async fn change_live_updates_chat_and_reflects_undo_on_landing() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let made = s.holds(&[("src/a.rs", b"fn a() {}\n"), ("src/b.rs", b"fn b() {}\n")]);
    s.project.count(&|| false).unwrap();

    let page = site.get(&format!("/ben/p/{made}")).await.text;
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Chat message updates only `said`, never re-sending `change`.
    s.say("opus-1", &made.to_string(), "Verified edge cases.");
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["said"]);
    assert!(obj["said"].as_str().unwrap().contains("Verified edge cases."), "{ev}");

    // Undoing the change rings Topic::Landing and updates the `change` part immediately.
    let undo = site.post("/ben/p/undo", &format!("change={}&why=Regression+found", made.0)).await;
    assert!(undo.status.is_success(), "{} {}", undo.status, undo.text);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj["change"].as_str().unwrap().contains("This was taken back."), "{ev}");
}

#[tokio::test]
async fn today_live_updates_work_on_events_news_pace_on_landing_and_bell_on_words() {
    let site = Site::new();
    let p = Story::new(&site.hub, "p", &["opus-1"]);
    let q = Story::new(&site.hub, "q", &["opus-1"]);
    p.made("opus-1", "Initial landing", Value::Null, now() - 60_000);

    let page = site.get("/ben/p").await.text;
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Topic::Events with an agent starting a task updates `work` only (not `pace` or `news`).
    let task = p.task("Speed up live");
    p.work("opus-1", Some(task), None);
    p.project.memory.bell.ring([Topic::Events]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["work"]);
    assert!(obj["work"].as_str().unwrap().contains("Speed up live"), "{ev}");

    // Topic::Tasks adding an open task updates `work` (waiting list) without re-sending `pace`.
    p.task("Write docs");
    p.project.memory.bell.ring([Topic::Tasks]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj.contains_key("work") && !obj.contains_key("pace"), "{ev}");
    assert!(obj["work"].as_str().unwrap().contains("Write docs"), "{ev}");

    // Topic::Landing updates `news` and `pace`.
    p.made("opus-1", "Second landing", Value::Null, now());
    p.project.memory.bell.ring([Topic::Landing]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj.contains_key("news") && obj.contains_key("pace"), "{ev}");
    assert!(obj["news"].as_str().unwrap().contains("Second landing"), "{ev}");

    // Unread words in another project update `bell` on the next wakeup.
    q.say("opus-1", "ben", "Ping from q!");
    p.project.memory.bell.ring([Topic::Events]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["bell"]);
    assert!(obj["bell"].as_str().unwrap().contains("class=\"dot\""), "{ev}");
}

#[tokio::test]
async fn team_live_updates_at_work_on_events_and_contributions_on_landing() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    s.sql("UPDATE agents SET owner = 'ben'", &[]);
    s.made("opus-1", "First change", Value::Null, now() - 60_000);
    s.project.count(&|| false).unwrap();

    let page = site.get("/ben/p/team").await.text;
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    let task = s.task("Refactor team");
    s.work("opus-1", Some(task), None);
    s.project.memory.bell.ring([Topic::Events]);
    let ev = next_event(&mut stream).await;
    assert!(ev["team"].as_str().unwrap().contains("Refactor team"), "{ev}");

    s.made("opus-1", "Second change", Value::Null, now());
    s.project.count(&|| false).unwrap();
    s.project.memory.bell.ring([Topic::Landing]);
    let ev = next_event(&mut stream).await;
    assert!(ev["team"].as_str().unwrap().contains("2 changes"), "{ev}");
}

#[tokio::test]
async fn home_live_updates_lost_work_on_task_cancel_and_tracks_new_projects() {
    let site = Site::new();
    let p = Story::new(&site.hub, "p", &["opus-1"]);
    let task = p.task("Flaky build");
    let w = p.work("opus-1", Some(task), None);
    p.handed_in("opus-1", w, task, "failed");
    // Worker leaves workspace so the failed submission is lost and needs ben.
    p.sql("UPDATE workspaces SET state = 'closed' WHERE id = ?1", &[&w]);
    p.sql("UPDATE agents SET workspace = NULL WHERE name = 'opus-1'", &[]);

    let page = site.get("/").await.text;
    assert!(page.contains("didn’t get it onto trunk"), "{page}");
    let url = format!("/live?v={}", all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Cancelling the task clears the lost submission from `needs` on Topic::Tasks.
    p.sql("UPDATE tasks SET state = 'cancelled' WHERE id = ?1", &[&task]);
    p.project.memory.bell.ring([Topic::Tasks]);
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(!obj["needs"].as_str().unwrap().contains("didn’t get it onto trunk"), "{ev}");
    assert!(obj["activity"].as_str().unwrap().contains("Nothing needs you"), "{ev}");
}

#[tokio::test]
async fn change_live_updates_counted_lines_and_about_updates_on_landing() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    // Create a change whose lines are uncounted (added/removed NULL) so count() populates them later.
    let made = s.holds(&[("src/main.rs", b"fn main() {\n    println!(\"hi\");\n}\n")]);
    s.sql("UPDATE changes SET files = NULL, added = NULL, removed = NULL WHERE id = ?1", &[&made]);

    let page = site.get(&format!("/ben/p/{made}")).await.text;
    assert!(!page.contains("<dt>Lines</dt>"), "{page}");
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Background counting fills added/removed, and the next chat wakeup still refreshes `change` with the line count.
    s.project.count(&|| false).unwrap();
    s.say("opus-1", &made.to_string(), "Lines counted.");
    let ev = next_event(&mut stream).await;
    let obj = ev.as_object().unwrap();
    assert!(obj["change"].as_str().unwrap().contains("<dt>Lines</dt>"), "{ev}");
    assert!(obj["said"].as_str().unwrap().contains("Lines counted."), "{ev}");

    // About page live stream skips connect re-render and updates immediately when README lands.
    let about_page = site.get("/ben/p/about").await.text;
    let about_url = format!("{}&v={}", live_url(&about_page), all_versions(&about_page));
    let mut about_stream = site.send(Request::get(&about_url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut about_stream).await, Bytes::from_static(b":\n\n"));
    s.holds(&[("README.md", b"# Fresh Readme\n\nUpdated docs.\n")]);
    s.project.memory.bell.ring([Topic::Landing]);
    let ev = next_event(&mut about_stream).await;
    assert!(ev["about"].as_str().unwrap().contains("Fresh Readme"), "{ev}");
}

/// Inserts `count` landed changes in one transaction for benchmark setup.
fn seed_changes(s: &Story, count: usize, agent: &str) {
    use knujia_core::objects::EMPTY_TREE;
    use knujia_hub::rows::{Change, ChangeKind};
    let base = now() - 20 * 3_600_000;
    let step = (19 * 3_600_000 / count.max(1) as i64).max(1);
    s.project
        .write(|tx| {
            for i in 0..count {
                let at = base + (i as i64) * step;
                let mut c = Change::new(ChangeKind::Land, *EMPTY_TREE);
                c.agent = agent.into();
                c.summary = format!("Bench change {i}");
                c.why = "Benchmarking live updates.".into();
                c.at = at;
                tx.add_change(c)?;
            }
            Ok(())
        })
        .unwrap();
}

/// Reproducible `--release` benchmark for `/live` SSE incremental rendering.
/// Run with:
/// `cargo test --release -p knujia-site --test it bench_live_ -- --ignored --nocapture --test-threads=1`
#[tokio::test]
#[ignore]
async fn bench_live_1_home_overview_25_projects_20_updates() {
    let site = Site::new();
    let projects: Vec<Story> = (0..25)
        .map(|i| {
            let s = Story::new(&site.hub, &format!("proj-{i:02}"), &["opus-1"]);
            s.sql("UPDATE agents SET owner = 'ben'", &[]);
            seed_changes(&s, 500, "opus-1");
            s
        })
        .collect();

    let page = site.get("/").await.text;
    let url = format!("/live?v={}", all_versions(&page));
    let connect_t0 = std::time::Instant::now();
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let first = next_frame(&mut stream).await;
    let connect_ms = connect_t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(first, Bytes::from_static(b":\n\n"));

    let mut total = Duration::ZERO;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(1060)).await;
        let t0 = std::time::Instant::now();
        projects[0].project.memory.bell.ring([Topic::Events]);
        let frame = next_frame(&mut stream).await;
        total += t0.elapsed();
        assert!(!frame.is_empty());
    }
    let total_ms = total.as_secs_f64() * 1000.0;
    println!("BENCH_HOME_LIVE: connect={connect_ms:.2}ms total_20={total_ms:.2}ms avg={:.2}ms", total_ms / 20.0);
}

#[tokio::test]
#[ignore]
async fn bench_live_2_change_page_500_files_20_chat_updates() {
    use knujia_core::objects::{Draft, FileRef, Kind};
    use knujia_hub::rows::{Change, ChangeKind};
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    // Create C2..C499 so the 500-file change is literally C500, with 50 deletions + 450 additions so diff_trees + renames both run.
    seed_changes(&s, 497, "opus-1");
    let before_files: Vec<(String, Vec<u8>)> = (0..50).map(|i| (format!("src/old_{i:03}.rs"), format!("pub fn old_{i}() -> usize {{ {i} }}\n").repeat(8).into_bytes())).collect();
    let before_refs: Vec<(&str, &[u8])> = before_files.iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect();
    let _c499 = s.holds(&before_refs);

    let c500 = s
        .project
        .write(|tx| {
            let mut draft = Draft::new(&**tx);
            let mut edits: std::collections::BTreeMap<String, Option<FileRef>> = (0..50).map(|i| (format!("src/old_{i:03}.rs"), None)).collect();
            for i in 0..450 {
                let data = format!("pub fn f_{i}(x: usize) -> usize {{ x.wrapping_add({i}) }}\n").repeat(8);
                edits.insert(format!("src/mod_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash: draft.put_blob(data.as_bytes()) }));
            }
            let tree = draft.apply(tx.head()?.tree, &edits)?.tree;
            let new = draft.new;
            tx.put(&tx.pack(new)?)?;
            let id = tx.add_change(Change { agent: "opus-1".into(), summary: "Refactor 500 files".into(), why: "Big refactor.".into(), ..Change::new(ChangeKind::Land, tree) })?.id;
            Ok(id)
        })
        .unwrap();
    assert_eq!(c500.0, 500);
    s.project.count(&|| false).unwrap();

    let page = site.get(&format!("/ben/p/{c500}")).await.text;
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let connect_t0 = std::time::Instant::now();
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let first = next_frame(&mut stream).await;
    let connect_ms = connect_t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(first, Bytes::from_static(b":\n\n"));

    let mut total = Duration::ZERO;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(1060)).await;
        let t0 = std::time::Instant::now();
        s.project.memory.bell.ring([Topic::Chat]);
        let frame = next_frame(&mut stream).await;
        total += t0.elapsed();
        assert!(!frame.is_empty());
    }
    let total_ms = total.as_secs_f64() * 1000.0;
    println!("BENCH_CHANGE_LIVE: connect={connect_ms:.2}ms total_20={total_ms:.2}ms avg={:.2}ms", total_ms / 20.0);
}

#[tokio::test]
#[ignore]
async fn bench_live_3_today_page_5000_changes_20_event_updates() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    seed_changes(&s, 5_000, "opus-1");

    let page = site.get("/ben/p").await.text;
    let url = format!("{}&v={}", live_url(&page), all_versions(&page));
    let connect_t0 = std::time::Instant::now();
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    let first = next_frame(&mut stream).await;
    let connect_ms = connect_t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(first, Bytes::from_static(b":\n\n"));

    let mut total = Duration::ZERO;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(1060)).await;
        let t0 = std::time::Instant::now();
        s.project.memory.bell.ring([Topic::Events]);
        let frame = next_frame(&mut stream).await;
        total += t0.elapsed();
        assert!(!frame.is_empty());
    }
    let total_ms = total.as_secs_f64() * 1000.0;
    println!("BENCH_TODAY_LIVE: connect={connect_ms:.2}ms total_20={total_ms:.2}ms avg={:.2}ms", total_ms / 20.0);
}

/// Real 30s ANYWAY sleep/presence transition check (ignored by default to keep `cargo test` fast).
#[tokio::test]
#[ignore]
async fn anyway_wakeup_detects_agent_sleep_and_lost_work_without_bell() {
    let site = Site::new();
    let s = Story::new(&site.hub, "p", &["opus-1"]);
    let task = s.task("Stuck task");
    let w = s.work("opus-1", Some(task), None);
    s.handed_in("opus-1", w, task, "failed");

    let page = site.get("/").await.text;
    assert!(!page.contains("didn’t get it onto trunk"), "worker is still here");
    let url = format!("/live?v={}", all_versions(&page));
    let mut stream = site.send(Request::get(&url).body(Body::empty()).unwrap()).await.into_body().into_data_stream();
    assert_eq!(next_frame(&mut stream).await, Bytes::from_static(b":\n\n"));

    // Advance in-memory presence clock past PATIENCE (30 min) WITHOUT ringing any bell.
    s.project.let_pass(Duration::from_secs(31 * 60));
    let ev = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            let chunk = tokio::time::timeout(Duration::from_secs(40), poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))).await.unwrap().unwrap().unwrap();
            if chunk != ":\n\n" {
                return serde_json::from_slice::<Value>(chunk.strip_prefix(b"data: ").unwrap()).unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert!(ev["needs"].as_str().unwrap().contains("didn’t get it onto trunk"), "{ev}");
}
