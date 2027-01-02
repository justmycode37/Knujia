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
