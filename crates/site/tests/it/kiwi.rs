//! Kiwi, who answers on Home, over a Google that is made up, as is the key.

use crate::story::Story;
use crate::{Answer, Site};
use axum::body::Body;
use axum::http::Request;
use knujia_client::line::Line;
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::{Receiver, channel};
use std::thread::spawn;

const KEY: &str = "made-up-key-0123456789";

/// Listens on a port of its own, hands over what it was asked, and lets `says` answer.
fn google(site: &Site, says: impl Fn(&mut TcpStream) + Send + 'static) -> Receiver<String> {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    site.hub.kiwi.reach(&format!("http://{}", door.local_addr().unwrap()), |to| Ok(Box::new(Line::to_others(to)?)));
    let (tell, asked) = channel();
    spawn(move || {
        for line in door.incoming() {
            let (mut line, mut all) = (line.unwrap(), vec![]);
            let is_whole = |all: &[u8]| {
                let text = String::from_utf8_lossy(all);
                let length = text.split("content-length: ").nth(1).and_then(|rest| rest.split("\r\n").next()?.parse::<usize>().ok());
                text.find("\r\n\r\n").is_some_and(|at| length.is_some_and(|length| all.len() >= at + 4 + length))
            };
            while !is_whole(&all) {
                let mut some = [0; 4096];
                match line.read(&mut some) {
                    Ok(n) if n > 0 => all.extend(&some[..n]),
                    _ => break,
                }
            }
            if tell.send(String::from_utf8(all).unwrap()).is_err() {
                return;
            }
            says(&mut line);
        }
    });
    asked
}

fn piece(words: &str) -> String {
    format!("data: {}\r\n\r\n", json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": words }] } }] }))
}

const OK: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";

async fn ask(site: &Site, talk: Value) -> Answer {
    site.post("/kiwi", &format!("talk={}", percent(&talk.to_string()))).await
}

fn percent(words: &str) -> String {
    words.bytes().map(|c| format!("%{c:02x}")).collect()
}

fn last(answer: &Answer) -> Value {
    serde_json::from_str(answer.text.lines().last().unwrap()).unwrap()
}

#[tokio::test]
async fn kiwi_only_greets_then_asks_for_a_key_and_then_has_a_field() {
    let site = Site::new();
    Story::new(&site.hub, "boat", &[]);
    let (field, paste) = ("Ask Kiwi anything", "Paste a Gemini key");
    let page = site.get("/").await.text;
    assert!(page.contains("Good ") && !page.contains(field) && !page.contains(paste));
    assert!(ask(&site, json!([["user", "Hello?"]])).await.text.contains("no_kiwi"));
    let _asked = google(&site, |_| {});
    let page = site.get("/").await.text;
    assert!(!page.contains(field) && page.contains(paste) && page.contains("https://aistudio.google.com/apikey") && page.contains("Google may use what you type"));
    assert!(ask(&site, json!([["user", "Hello?"]])).await.text.contains("no_key"));
    for bad in ["short", "with a space in it, and long", "line%0d%0aline-0123456789", "%C3%BC123456789012345678901234"] {
        let refused = site.post("/kiwi/key", &format!("key={bad}")).await;
        assert!(!refused.status.is_success() && refused.text.contains("bad_key"), "{bad}: {}", refused.text);
    }
    assert_eq!(site.post("/kiwi/key", &format!("key=+{KEY}%0A")).await.status, 204);
    let file = site.home.path().join("gemini-key");
    assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), file.metadata().unwrap().permissions().mode() & 0o777), (KEY, 0o600));
    let page = site.get("/").await.text;
    assert!(page.contains(field) && !page.contains(paste) && !page.contains(KEY));
    // One press takes it away.
    assert_eq!(site.post("/kiwi/key", "key=").await.status, 204);
    assert!(!file.exists() && site.get("/").await.text.contains(paste));
}

#[tokio::test]
async fn google_gets_what_was_typed_and_nothing_about_anybody() {
    let site = Site::new();
    Story::new(&site.hub, "secret-boat", &["Fig"]);
    let asked = google(&site, |line| {
        _ = line.write_all([OK, &piece("Hello. Look at [your projects](/projects), "), &piece("<script>alert(1)</script> **now**.")].concat().as_bytes());
    });
    site.hub.kiwi.set_key("ben", KEY).unwrap();
    let answer = ask(&site, json!([["user", "Hi"], ["model", "Hi!"], ["user", "Where is it?"]])).await;
    assert_eq!(answer.headers["content-type"], "application/x-ndjson");
    let end = last(&answer);
    assert_eq!((&end["text"], &end["trouble"]), (&json!("Hello. Look at [your projects](/projects), <script>alert(1)</script> **now**."), &Value::Null));
    let html = end["html"].as_str().unwrap();
    assert!(!html.contains("<script") && html.contains("&lt;script&gt;") && html.contains("<b>now</b>"), "{html}");
    let sent = asked.recv().unwrap();
    let (head, body) = sent.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /v1beta/models/gemini-3.5-flash-lite:streamGenerateContent?alt=sse HTTP/1.1\r\n") && head.contains(&format!("x-goog-api-key: {KEY}\r\n")), "{head}");
    assert!(!body.contains(KEY) && !sent.contains("secret-boat") && !sent.contains("ben") && !sent.contains("Fig"), "{sent}");
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["contents"], json!([{ "role": "user", "parts": [{ "text": "Hi" }] }, { "role": "model", "parts": [{ "text": "Hi!" }] }, { "role": "user", "parts": [{ "text": "Where is it?" }] }]));
    assert_eq!(body["generationConfig"], json!({ "thinkingConfig": { "thinkingLevel": "minimal" }, "maxOutputTokens": 800 }));
    assert!(!answer.text.contains(KEY));
}

#[tokio::test]
async fn what_google_refuses_is_said_in_plain_words_and_never_with_the_key() {
    for (status, says, code) in [(400, "API key not valid", "bad_key"), (403, "PERMISSION_DENIED", "bad_key"), (429, "quota", "used_up"), (503, "overloaded", "too_busy"), (400, "what is that", "no_answer"), (302, "elsewhere", "no_answer")] {
        let site = Site::new();
        let asked = google(&site, move |line| {
            _ = line.write_all(format!("HTTP/1.1 {status} X\r\n\r\n{says}: {KEY}").as_bytes());
        });
        site.hub.kiwi.set_key("ben", KEY).unwrap();
        let answer = ask(&site, json!([["user", "Hello?"]])).await;
        assert!(answer.text.contains(&format!("\"{code}\"")) && !answer.text.contains(KEY) && !answer.text.contains(says), "{status}: {}", answer.text);
        assert!(!answer.status.is_success());
        // What one model can't do the other one is asked for, but with a bad key nobody asks again.
        assert_eq!(asked.try_iter().count(), if code == "bad_key" { 1 } else { 2 }, "{status}");
    }
    // And when nobody is there at all.
    let site = Site::new();
    site.hub.kiwi.reach("http://127.0.0.1:1", |to| Ok(Box::new(Line::to_others(to)?)));
    site.hub.kiwi.set_key("ben", KEY).unwrap();
    assert!(ask(&site, json!([["user", "Hello?"]])).await.text.contains("no_network"));
}

#[tokio::test]
async fn when_one_model_has_no_words_the_other_one_answers() {
    for silent in ["HTTP/1.1 503 X\r\n\r\n", "HTTP/1.1 429 X\r\n\r\n", "HTTP/1.1 404 X\r\n\r\n", OK, ""] {
        let (site, nth) = (Site::new(), Cell::new(0));
        let asked = google(&site, move |line| {
            nth.set(nth.get() + 1);
            _ = line.write_all(if nth.get() == 1 { silent.into() } else { [OK, &piece("Here I am.")].concat() }.as_bytes());
        });
        site.hub.kiwi.set_key("ben", KEY).unwrap();
        let end = last(&ask(&site, json!([["user", "Hello?"]])).await);
        assert_eq!((&end["text"], &end["trouble"]), (&json!("Here I am."), &Value::Null), "{silent:?}");
        let models: Vec<String> = asked.try_iter().map(|sent| sent.split("/models/").nth(1).unwrap().split(':').next().unwrap().into()).collect();
        assert_eq!(models, ["gemini-3.5-flash-lite", "gemini-helium"]);
    }
}

#[tokio::test]
async fn an_answer_without_an_end_ends_and_half_of_one_says_so() {
    let endless: [(fn(&mut TcpStream), &str); 4] = [
        (|line| while line.write_all(piece("on and on ").as_bytes()).is_ok() {}, ""),
        (|line| while line.write_all(&[b'x'; 4096]).is_ok() {}, "no_"),
        (|line| _ = line.write_all(b"data: \xff\xfe\r\ndata: {\"candidates\": 7}\r\ndata: [[[[\r\n\r\n"), "no_words"),
        (|line| _ = line.write_all(format!("transfer-encoding: chunked\r\n\r\n{:x}\r\n{}\r\nffff\r\nda", piece("Half").len(), piece("Half")).as_bytes()), "no_network"),
    ];
    for (nth, (says, code)) in endless.into_iter().enumerate() {
        let site = Site::new();
        let _asked = google(&site, move |line| {
            _ = line.write_all(if nth == 3 { &OK.as_bytes()[..OK.len() - 2] } else { OK.as_bytes() });
            says(line);
        });
        site.hub.kiwi.set_key("ben", KEY).unwrap();
        let answer = ask(&site, json!([["user", "Hello?"]])).await;
        assert!(answer.text.contains(code), "{nth}: {}", &answer.text[..answer.text.len().min(600)]);
        match nth {
            0 => assert!((10_000..=20_000).contains(&last(&answer)["text"].as_str().unwrap().len())),
            3 => assert_eq!((&last(&answer)["text"], &last(&answer)["trouble"]["code"]), (&json!("Half"), &json!("no_network"))),
            _ => assert!(!answer.status.is_success()),
        }
    }
}

#[tokio::test]
async fn one_question_at_a_time_and_none_that_is_none() {
    let site = Site::new();
    let (go, wait) = channel::<()>();
    let asked = google(&site, move |line| {
        _ = wait.recv();
        _ = line.write_all([OK, &piece("Yes.")].concat().as_bytes());
    });
    site.hub.kiwi.set_key("ben", KEY).unwrap();
    for (talk, code) in [(json!([]), "bad_input"), (json!("x"), "bad_input"), (json!([["system", "x"]]), "bad_input"), (json!([["user", "x".repeat(4001)]]), "too_long")] {
        assert!(ask(&site, talk).await.text.contains(code), "{code}");
    }
    let first = Request::post("/kiwi").header("content-type", "application/x-www-form-urlencoded").body(Body::from(format!("talk={}", percent("[[\"user\", \"One?\"]]")))).unwrap();
    let app = site.app.clone();
    let first = tokio::spawn(async move { crate::read(tower::ServiceExt::oneshot(app, first).await.unwrap()).await });
    let asked = tokio::task::spawn_blocking(move || asked.recv().map(|_| asked)).await.unwrap().unwrap();
    assert!(ask(&site, json!([["user", "Two?"]])).await.text.contains("busy"));
    go.send(()).unwrap();
    assert_eq!(last(&first.await.unwrap())["text"], "Yes.");
    go.send(()).unwrap();
    assert_eq!(last(&ask(&site, json!([["user", "Two?"]])).await)["text"], "Yes.");
    drop(asked);
}

/// Each has their own, and nobody asks with the key of somebody else.
#[test]
fn a_key_is_for_one_person() {
    let site = Site::new();
    site.hub.kiwi.set_key("ben", KEY).unwrap();
    assert!(site.hub.kiwi.has_key("ben") && !site.hub.kiwi.has_key("mia"));
    site.hub.kiwi.set_key("mia", "another-key-0123456789").unwrap();
    let hers = site.home.path().join("gemini-keys/mia");
    assert_eq!((hers.metadata().unwrap().permissions().mode() & 0o777, hers.parent().unwrap().metadata().unwrap().permissions().mode() & 0o777), (0o600, 0o700));
    site.hub.kiwi.set_key("ben", "").unwrap();
    assert!(!site.hub.kiwi.has_key("ben") && site.hub.kiwi.has_key("mia"));
}

#[tokio::test]
async fn a_step_that_kiwi_names_becomes_a_button_of_ours_and_is_never_read() {
    let site = Site::new();
    let _asked = google(&site, |line| {
        _ = line.write_all([OK, &piece("Gladly.\n\n[st"), &piece("ep bring github.com/pat/shop]")].concat().as_bytes());
    });
    site.hub.kiwi.set_key("ben", KEY).unwrap();
    let answer = ask(&site, json!([["user", "Bring my project over from GitHub: github.com/pat/shop"]])).await;
    for line in answer.text.lines() {
        let html = serde_json::from_str::<Value>(line).unwrap()["html"].to_string();
        assert!(html.contains("Gladly.") && !html.contains('['), "{line}");
    }
    let card = last(&answer)["card"].as_str().unwrap().to_string();
    assert!(card.contains("href=\"/new/github?link=github.com/pat/shop\"") && card.contains("before you say yes"), "{card}");
    // The link only stands in the field there, and nothing has begun.
    let page = site.get("/new/github?link=github.com/pat/shop").await.text;
    assert!(page.contains("value=\"github.com/pat/shop\"") && page.contains("Look at it") && !page.contains("Looking at"), "{page}");
}
