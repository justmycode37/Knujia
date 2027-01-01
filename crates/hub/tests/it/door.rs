//! Coming in to a hub on the internet, as browsers, computers and strangers do it.

use super::server::{Answer, Running, SECRET};
use knujia_core::Hash;
use knujia_hub::doors::{DOORS, For};
use knujia_hub::guests::{Guest, NewToken, Way};
use knujia_hub::people::{Need, kept, random};
use knujia_hub::server::With;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

const HUB: &str = "https://hub.example";

/// The hub, and what `ben`, who is the first one there, has: a token, and the project ben/site.
fn with_ben() -> (Running, String) {
    let (hub, link) = Running::public(HUB);
    let ben = come_in(&hub, "", json!({ "invitation": code_of(&link), "name": "ben" }));
    assert_eq!(hub.post("/api/projects", &ben, &json!({ "create": "site" })).status, 200);
    (hub, ben)
}

fn code_of(link: &str) -> &str {
    link.strip_prefix(HUB).and_then(|path| path.strip_prefix("/join/")).unwrap_or_else(|| panic!("{link}"))
}

fn invite(hub: &Running, token: &str) -> String {
    let link = hub.post("/api/door/invite", token, &json!({ "project": "ben/site" })).json();
    code_of(link["link"].as_str().unwrap_or_else(|| panic!("{link}"))).into()
}

/// As the program does it, which gets a token.
fn come_in(hub: &Running, token: &str, what: Value) -> String {
    let said = hub.post("/api/door/in", token, &what);
    said.json()["token"].as_str().filter(|_| said.status == 200).unwrap_or_else(|| panic!("{}", said.json())).into()
}

/// What the page does in a browser.
fn page(hub: &Running, what: &str, cookie: &str, body: &Value) -> Answer {
    let agent = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)";
    hub.send("POST", &format!("/api/door/{what}"), &format!("origin: {HUB}\r\nuser-agent: {agent}\r\n{cookie}"), body.to_string().as_bytes())
}

/// The cookie that a page has got, as the browser sends it from then on.
fn cookie(answer: &Answer) -> String {
    let set = answer.headers.lines().find_map(|line| line.strip_prefix("set-cookie: ")).unwrap_or_else(|| panic!("{}{}", answer.headers, text(answer)));
    assert!(set.starts_with("__Host-knujia=kb_") && ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"].iter().all(|word| set.contains(word)), "{set}");
    assert!(!text(answer).contains("kb_"), "no script sees the token");
    format!("cookie: {}\r\n", set.split(';').next().unwrap())
}

fn who(hub: &Running, cookie: &str) -> String {
    text(&get(hub, "/", cookie))
}

/// As a browser, or as curl, asks for a page.
fn get(hub: &Running, path: &str, headers: &str) -> Answer {
    hub.send("GET", path, headers, b"")
}

fn text(answer: &Answer) -> String {
    String::from_utf8_lossy(&answer.body).into()
}

fn challenge(hub: &Running) -> String {
    hub.post("/api/door/ask", "", &json!({})).json()["challenge"].as_str().unwrap().into()
}

/// What a browser says when somebody has touched `device` for this request.
fn touch(hub: &Running, device: &Device, address: &str, body: &str) -> String {
    touch_for(device, &challenge(hub), address, body)
}

fn touch_for(device: &Device, number: &str, address: &str, body: &str) -> String {
    let deed = Hash::of(format!("{number}\nPOST\n{address}\n{}", Hash::of(body.as_bytes())).as_bytes()).to_string();
    format!("x-knujia-touch: {}\r\n", json!({ "number": number, "used": device.uses(&deed) }))
}

/// Something at `/api/door` for which `device` was touched, if there is one.
fn agreed(hub: &Running, token: &str, what: &str, body: &Value, device: Option<&Device>) -> Answer {
    let (address, body) = (format!("/api/door/{what}"), body.to_string());
    let touched = device.map(|device| touch(hub, device, &address, &body)).unwrap_or_default();
    hub.send("POST", &address, &format!("authorization: Bearer {token}\r\n{touched}"), body.as_bytes())
}

/// A device that makes passkeys.
struct Device(Ed25519KeyPair, String);

impl Device {
    fn new() -> Device {
        let key = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        Device(Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap(), random().unwrap())
    }

    fn says(what: &str, challenge: &str) -> (Vec<u8>, Vec<u8>) {
        let client = format!(r#"{{"type":"webauthn.{what}","challenge":"{challenge}","origin":"{HUB}"}}"#);
        (client.into_bytes(), [&Hash::of(b"hub.example").0[..], &[5, 0, 0, 0, 0]].concat())
    }

    fn makes(&self, challenge: &str) -> Value {
        let (client, auth) = Device::says("create", challenge);
        json!({ "id": self.1, "key": format!("302a300506032b6570032100{}", hex(self.0.public_key().as_ref())), "client": hex(&client), "auth": hex(&auth) })
    }

    fn uses(&self, challenge: &str) -> Value {
        let (client, auth) = Device::says("get", challenge);
        let signature = self.0.sign(&[&auth[..], &Hash::of(&client).0].concat());
        json!({ "id": self.1, "client": hex(&client), "auth": hex(&auth), "signature": hex(signature.as_ref()) })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn a_link_brings_a_stranger_into_the_project() {
    let (hub, ben) = with_ben();
    let code = invite(&hub, &ben);
    let said = text(&get(&hub, &format!("/join/{code}"), "accept: */*\r\n"));
    assert!(said.contains("ben invites you to work on ben/site") && said.contains(&format!("curl -fsSL {HUB}/join/{code}/sh | sh -s <username>")), "{said}");
    let script = || text(&get(&hub, &format!("/join/{code}/sh"), &format!("knujia-programs: {} linux-x86_64={}\r\n", "5".repeat(32), "6".repeat(64))));
    let found = script();
    assert!(found.contains(&format!("join {HUB}/join/{code} \"$@\"")) && found.contains(&"5".repeat(32)) && found.contains(&"6".repeat(64)), "{found}");

    // In a browser, with a passkey.
    let (device, challenge) = (Device::new(), challenge(&hub));
    let entry = page(&hub, "in", "", &json!({ "invitation": code, "name": "ana", "made": device.makes(&challenge), "challenge": challenge }));
    assert_eq!(entry.json(), json!({ "to": "/in?project=ben/site" }));
    let ana = cookie(&entry);
    assert_eq!(who(&hub, &ana), "ana");
    // Whoever still has it goes on with the program that they have, and doesn't hear where there is one.
    let used = script();
    assert!(used.contains(&format!("join {HUB}/join/{code} \"$@\"")) && used.contains("isn't good any more") && !used.contains("555"), "{used}");
    // Her cookie does something only for the hub's own pages.
    let projects = |headers: &str| hub.send("POST", "/api/projects", &format!("{headers}{ana}"), b"{}");
    assert_eq!(projects(&format!("origin: {HUB}\r\n")).json()["projects"], json!(["ben/site"]));
    for headers in ["", "origin: https://evil.example\r\n", "origin: null\r\n", "origin: http://hub.example\r\n"] {
        assert_eq!(projects(headers).status, 401, "{headers}");
    }
    // It was for one person.
    assert_eq!(hub.post("/api/door/in", "", &json!({ "invitation": code, "name": "cid" })).code(), (410, "no_invitation".into()));
    let old = get(&hub, &format!("/join/{code}"), "");
    assert!(old.status == 410 && text(&old).contains("knujia invite"), "{}", text(&old));

    // What stands in front of the hub sees by itself that these were given out by us, and until when they are good.
    let minutes = |code: &str| {
        let (begin, seal) = code.rsplit_once('_').unwrap().1.split_at(8);
        assert!(seal.len() == 24 && Hash::of(format!("code {SECRET} {begin}").as_bytes()).to_string().starts_with(seal), "{code}");
        (i64::from_str_radix(begin, 16).unwrap() * 1000 - knujia_core::time::now()) / 60_000
    };
    assert_eq!([&code, &line_for(&hub, &ben), &link(&hub, &ben)].map(|code| minutes(code)), [7 * 24 * 60 - 1, 9, 1]);

    // On another day the passkey is enough.
    let again = self::challenge(&hub);
    let touch = json!({ "used": device.uses(&again), "challenge": again });
    let bens = page(&hub, "in", "", &json!({ "code": link(&hub, &ben) }));
    let newer = page(&hub, "in", &cookie(&bens), &touch);
    assert_eq!((who(&hub, &cookie(&newer)), who(&hub, &cookie(&bens))), ("ana".into(), "nobody".into()), "ben isn't in that browser any more");
    // Whoever is in already stays in with what they have.
    let once_more = self::challenge(&hub);
    let same = page(&hub, "in", &ana, &json!({ "used": device.uses(&once_more), "challenge": once_more }));
    assert!(same.status == 200 && !same.headers.contains("set-cookie") && who(&hub, &ana) == "ana", "{}", same.headers);
}

/// The code in a link that a computer opens the site with.
fn link(hub: &Running, token: &str) -> String {
    let link = hub.post("/api/link", token, &json!({})).json();
    link["url"].as_str().and_then(|link| link.strip_prefix("/in/")).unwrap_or_else(|| panic!("{link}")).into()
}

#[test]
fn a_link_of_a_computer_asks_before_it_signs_a_browser_in() {
    let (hub, ben) = with_ben();
    let link = hub.post("/api/link", &ben, &json!({})).json()["url"].as_str().unwrap().to_string();
    for _ in 0..2 {
        assert!(!get(&hub, &link, "").headers.contains("set-cookie"), "a preview in a chat opens it as well");
    }
    let code = link.strip_prefix("/in/").unwrap();
    assert_eq!(hub.server.whose(code).as_deref(), Some("ben"));
    let entry = page(&hub, "in", "", &json!({ "code": code }));
    assert_eq!((entry.json(), who(&hub, &cookie(&entry))), (json!({ "to": "/" }), "ben".into()));
    assert_eq!(page(&hub, "in", "", &json!({ "code": code })).code(), (403, "wrong_code".into()));
}

/// One more passkey, made with this token.
fn add(hub: &Running, token: &str, device: &Device) -> Answer {
    let new = challenge(hub);
    hub.post("/api/door/passkey", token, &json!({ "made": device.makes(&new), "challenge": new }))
}

fn enter(hub: &Running, device: &Device) -> (u16, String) {
    let now = challenge(hub);
    hub.post("/api/door/in", "", &json!({ "used": device.uses(&now), "challenge": now })).code()
}

/// The newest passkey of somebody.
fn newest(hub: &Running, person: &str) -> i64 {
    hub.server.hub.people.ways_in(person).unwrap().into_iter().filter(|way| way.kind == "passkey").map(|way| way.id).max().unwrap()
}

#[test]
fn a_passkey_that_no_other_one_agrees_to_counts_after_a_day() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let (phone, mac, stick) = (Device::new(), Device::new(), Device::new());
    let agree = |token: &str, id: i64, device: Option<&Device>| agreed(&hub, token, "agree", &json!({ "id": id }), device).code();
    let tomorrow = || people.write(|db| Ok(db.execute("UPDATE passkeys SET since = since - 90000000, at = at - 90000000 WHERE since > at", ())?)).unwrap();
    // An agent on ben's computer could have made this one.
    assert_eq!(add(&hub, &ben, &phone).json()["waits"], true);
    let (status, why) = enter(&hub, &phone);
    assert_eq!((status, &*why), (403, "wrong_passkey"));
    assert_eq!(agree(&ben, newest(&hub, "ben"), Some(&phone)).0, 403);
    tomorrow();
    assert_eq!(enter(&hub, &phone).0, 200);
    // It still proves nothing about another one. Ben hears of that as soon as he comes in, and it is gone with a
    // lost computer.
    add(&hub, &ben, &mac);
    assert_eq!(agree(&ben, newest(&hub, "ben"), Some(&phone)), (403, "needs_touch".into()));
    assert!(people.is_asked("ben").unwrap() && !people.is_asked("ana").unwrap());
    let now = challenge(&hub);
    assert_eq!(page(&hub, "in", "", &json!({ "used": phone.uses(&now), "challenge": now })).json()["to"], "/account");
    assert_eq!(hub.post("/api/logout", &ben, &json!({})).status, 200);
    assert!(people.ways_in("ben").unwrap().iter().all(|way| way.kind != "passkey"));
    assert_eq!(enter(&hub, &phone).0, 403);

    // The one that an account was made with is ana's for sure, and so is what it agrees to.
    let new = challenge(&hub);
    let ana = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana", "made": stick.makes(&new), "challenge": new }));
    add(&hub, &ana, &mac);
    let macs = newest(&hub, "ana");
    assert_eq!([agree(&ana, macs, None), agree(&ana, macs, Some(&phone))], [(403, "needs_touch".to_string()), (403, "wrong_passkey".to_string())]);
    assert_eq!((agree(&ana, macs + 1, Some(&stick)).0, agree(&ana, macs, Some(&stick)).0), (404, 200));
    assert_eq!(hub.post("/api/logout", &ana, &json!({})).status, 200);
    assert_eq!((enter(&hub, &mac).0, enter(&hub, &stick).0), (200, 200));
}

#[test]
fn a_passkey_that_had_to_wait_never_shuts_out_the_person() {
    let (stick, thiefs, other) = (Device::new(), Device::new(), Device::new());
    let (hub, _, thief) = with_ana_and_a_thief(&stick);
    let first = newest(&hub, "ana");
    add(&hub, &thief, &thiefs);
    add(&hub, &thief, &other);
    let late = newest(&hub, "ana");
    hub.server.hub.people.write(|db| Ok(db.execute("UPDATE passkeys SET since = since - 90000000, at = at - 90000000 WHERE since > at", ())?)).unwrap();
    let shut = |id: i64, device: &Device| agreed(&hub, &thief, "shut", &json!({ "kind": "passkey", "id": id }), Some(device)).code();
    assert_eq!(shut(first, &thiefs), (403, "needs_touch".into()));
    assert_eq!(shut(late, &thiefs).0, 403);
    assert_eq!((shut(late, &stick).0, shut(late - 1, &stick).0), (200, 200));
    assert_eq!((enter(&hub, &stick).0, enter(&hub, &thiefs).0), (200, 403));
}

/// As if all passkeys that had to wait were made so many hours earlier.
fn hours_go_by(hub: &Running, hours: i64) {
    let time = hours * 3_600_000;
    hub.server.hub.people.write(|db| Ok(db.execute("UPDATE passkeys SET since = since - ?1, at = at - ?1 WHERE since > at", (time,))?)).unwrap();
}

/// Another computer, let in by this token.
fn computer(hub: &Running, token: &str, label: &str) -> String {
    hub.post("/api/login", "", &json!({ "code": line_for(hub, token), "label": label })).json()["token"].as_str().unwrap().into()
}

/// What the program gets with a passkey.
fn with_passkey(hub: &Running, device: &Device) -> String {
    let now = challenge(hub);
    come_in(hub, "", json!({ "used": device.uses(&now), "challenge": now }))
}

#[test]
fn a_passkey_that_a_token_has_made_agrees_to_nothing_for_a_week() {
    let (stick, made, other) = (Device::new(), Device::new(), Device::new());
    let (hub, _, thief) = with_ana_and_a_thief(&stick);
    add(&hub, &thief, &made);
    let late = newest(&hub, "ana");
    add(&hub, &thief, &other);
    let away = |device: &Device| hub.send("POST", "/ana/hers/away", &format!("authorization: Bearer {thief}\r\n{}", touch(&hub, device, "/ana/hers/away", "person=eve")), b"person=eve");
    let deeds = || [away(&made).status, agreed(&hub, &thief, "shut", &json!({ "kind": "passkey", "id": late + 1 }), Some(&made)).status, agreed(&hub, &thief, "agree", &json!({ "id": late + 1 }), Some(&made)).status];
    hours_go_by(&hub, 30);
    assert_eq!((enter(&hub, &made).0, deeds(), away(&stick).status), (200, [403; 3], 200));
    hours_go_by(&hub, 6 * 24);
    assert_eq!(deeds(), [200, 200, 404]);

    // Whoever has no other one gets on with one that counts. But it makes no other one sure.
    let (hub, ben) = with_ben();
    add(&hub, &ben, &made);
    add(&hub, &ben, &other);
    let id = newest(&hub, "ben");
    hours_go_by(&hub, 30);
    let ask = |what: &str| agreed(&hub, &ben, what, &json!({ "kind": "passkey", "id": id }), Some(&made)).status;
    assert_eq!((ask("agree"), ask("shut")), (403, 200));
}

#[test]
fn what_came_in_with_something_goes_with_it() {
    let (stick, theirs, next) = (Device::new(), Device::new(), Device::new());
    let (hub, laptop, thief) = with_ana_and_a_thief(&stick);
    let people = &hub.server.hub.people;
    let shut = |kind: &str, id: i64, device: Option<&Device>| agreed(&hub, &laptop, "shut", &json!({ "kind": kind, "id": id }), device).status;
    // A thief's computer makes a passkey, which lets in a browser, which lets in a computer, and makes one more.
    let chain = |from: &str, first: &Device, second: &Device| {
        add(&hub, from, first);
        hours_go_by(&hub, 30);
        let inside = with_passkey(&hub, first);
        let further = computer(&hub, &inside, "further");
        add(&hub, &further, second);
        [inside, further]
    };
    let inside = chain(&thief, &theirs, &next);
    hours_go_by(&hub, 30);
    assert_eq!(shut("computer", people.who(&thief).unwrap().id, None), 200);
    assert!(inside.iter().chain([&thief]).all(|token| people.who(token).is_none()) && people.who(&laptop).is_some());
    assert_eq!([&theirs, &next, &stick].map(|device| enter(&hub, device).0), [403, 403, 200]);

    // The same if only the passkey is removed, and although whoever came in with it has signed out meanwhile.
    add(&hub, &laptop, &theirs);
    hours_go_by(&hub, 30);
    let (id, now) = (newest(&hub, "ana"), challenge(&hub));
    let browser = cookie(&page(&hub, "in", "", &json!({ "used": theirs.uses(&now), "challenge": now })));
    let further = hub.post("/api/login", "", &json!({ "code": code_in(&page(&hub, "computer", &browser, &json!({}))) })).json()["token"].as_str().unwrap().to_string();
    add(&hub, &further, &next);
    assert_eq!((page(&hub, "out", &browser, &json!({})).status, who(&hub, &browser), people.who(&further).is_some()), (200, "nobody".into(), true));
    assert_eq!((shut("passkey", id, None), shut("passkey", id, Some(&stick))), (403, 200));
    assert!(people.who(&further).is_none());
    assert_eq!([&theirs, &next].map(|device| enter(&hub, device).1), ["wrong_passkey"; 2]);
    assert_eq!(people.ways_in("ana").unwrap().iter().filter(|way| way.kind == "passkey").count(), 1);
}

#[test]
fn nobody_shuts_out_whoever_came_first_and_has_no_passkey() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let id = |token: &str| people.who(token).unwrap().id;
    let shut = |by: &str, token: &str| hub.post("/api/door/shut", by, &json!({ "kind": "computer", "id": id(token) })).code();
    let is_in = |tokens: &[&String]| tokens.iter().map(|token| people.who(token).is_some()).collect::<Vec<_>>();
    let thief = computer(&hub, &ben, "thief");
    let further = computer(&hub, &thief, "further");
    let device = Device::new();
    add(&hub, &thief, &device);
    hours_go_by(&hub, 30);
    let inside = with_passkey(&hub, &device);
    for token in [&thief, &further, &inside] {
        assert_eq!(shut(token, &ben), (403, "too_late".into()));
        let touched = agreed(&hub, token, "shut", &json!({ "kind": "computer", "id": id(&ben) }), Some(&device));
        assert_eq!(touched.status, 403, "no touch with a new one helps");
    }
    assert_eq!(shut(&further, &thief).0, 403);
    // Of all that came in later, somebody says what goes.
    assert_eq!(hub.post("/api/logout", &inside, &json!({})).json(), json!({ "signed_out": 0, "left": 3 }));
    assert_eq!(hub.post("/api/logout", &thief, &json!({})).json(), json!({ "signed_out": 2, "left": 1 }));
    assert_eq!(is_in(&[&ben, &thief, &further, &inside]), [true, true, false, false]);
    let further = computer(&hub, &thief, "further");
    // A browser that has lost the computer that opened it would be as good as ben's own.
    let theirs = cookie(&page(&hub, "in", "", &json!({ "code": link(&hub, &thief) })));
    let click = |token: &str| page(&hub, "shut", &theirs, &json!({ "kind": "computer", "id": id(token) })).code();
    let sibling = computer(&hub, &ben, "sibling");
    assert_eq!(hub.post("/api/door/out", &thief, &json!({})).code(), (403, "only_browsers".into()));
    assert_eq!((click(&sibling), click(&ben)), ((403, "too_late".into()), (403, "too_late".into())));
    assert_eq!(is_in(&[&ben, &thief, &further, &sibling]), [true; 4]);

    // Ben throws them out in a browser that his own computer has opened, or there.
    let browser = cookie(&page(&hub, "in", "", &json!({ "code": link(&hub, &ben) })));
    let click = |token: &str| page(&hub, "shut", &browser, &json!({ "kind": "computer", "id": id(token) })).status;
    assert_eq!((click(&ben), click(&further)), (403, 200));
    assert_eq!(hub.post("/api/logout", &ben, &json!({})).json(), json!({ "signed_out": 4 }));
    assert_eq!((is_in(&[&ben, &thief, &further]), who(&hub, &browser)), (vec![true, false, false], "nobody".into()));

    // With a passkey that is his for sure, each of them can be the lost one.
    add(&hub, &ben, &device);
    hours_go_by(&hub, 8 * 24);
    let phone = computer(&hub, &ben, "phone");
    assert_eq!(hub.post("/api/logout", &phone, &json!({})).json(), json!({ "signed_out": 1 }));
    assert_eq!((is_in(&[&ben, &phone]), enter(&hub, &device).0), (vec![false, true], 200));
}

#[test]
fn nothing_slips_in_while_its_computer_is_thrown_out() {
    let (hub, _, thief) = with_ana_and_a_thief(&Device::new());
    let people = &hub.server.hub.people;
    let by = Hash::of(thief.as_bytes());
    let mine = || Some(NewToken { label: "", random: "0123456789abcdef".repeat(3) });
    let code = people.invite(&people.find("ben/site", Some("ben")).unwrap(), "ben", None).unwrap();
    let eve = || people.accept(Some(&code), Guest::Known("eve", None), mine());
    people.accept(Some(&code), Guest::New("eve", None), mine()).unwrap();
    eve().unwrap();
    // It was let through just before, and comes to the table only now.
    let slips = || people.let_in_person("ana", Some(kept(by)), "").is_ok();
    assert!(slips());
    people.forget(by).unwrap();
    assert!(!slips());
    // And whoever asks again for a token that is out gets none instead.
    let eves = people.accept(None, Guest::Known("eve", None), mine()).unwrap().1.unwrap();
    people.forget(Hash::of(eves.as_bytes())).unwrap();
    assert_eq!((eve().unwrap_err().status, people.accept(None, Guest::Known("eve", None), mine()).unwrap_err().status), (401, 401));
}

#[test]
fn a_token_that_is_out_writes_nothing_more_whatever_it_has_begun() {
    let (hub, laptop, thief) = with_ana_and_a_thief(&Device::new());
    let people = &hub.server.hub.people;
    hub.post("/api/projects", &laptop, &json!({ "create": "hers" }));
    let (bens, line) = (people.find("ben/site", Some("ben")).unwrap(), line_for(&hub, &laptop));
    let code = people.invite(&bens, "ben", None).unwrap();
    people.send_away(&bens, "ana").unwrap();
    let (laptop_is, new) = (people.who(&laptop).unwrap().id, challenge(&hub));
    let all = || {
        let count = |table: &str| people.read(|db| Ok(db.query_row(&format!("SELECT count(*) FROM {table}"), (), |row| row.get::<_, i64>(0))?)).unwrap();
        (["tokens", "passkeys", "invitations", "members", "projects", "once"].map(count), people.invitation(&code).is_ok())
    };
    // It is thrown out after each of these was let through: they still find it in memory, and only the file knows.
    people.write(|db| Ok(db.execute("DELETE FROM tokens WHERE hash = ?1", (kept(Hash::of(thief.as_bytes())),))?)).unwrap();
    let before = all();
    for (address, body) in [
        ("/api/door/shut", json!({ "kind": "computer", "id": laptop_is })),
        ("/api/logout", json!({})),
        ("/api/door/in", json!({ "invitation": code })),
        ("/api/door/invite", json!({ "project": "ana/hers" })),
        ("/api/door/passkey", json!({ "made": Device::new().makes(&new), "challenge": new })),
        ("/api/door/computer", json!({})),
        ("/api/login", json!({ "code": line })),
        ("/api/link", json!({})),
        ("/api/projects", json!({ "create": "theirs" })),
        ("/api/join", json!({ "project": "hers", "name": "bert" })),
    ] {
        let said = hub.post(address, &thief, &body);
        assert_eq!((said.code(), all()), ((401, "no_access".into()), before), "{address}");
    }
    assert!(people.who(&laptop).is_some());
}

#[test]
fn whoever_came_in_through_what_is_thrown_out_is_named_and_stays() {
    let (stick, theirs) = (Device::new(), Device::new());
    let (hub, laptop, thief) = with_ana_and_a_thief(&stick);
    let people = &hub.server.hub.people;
    hub.post("/api/projects", &laptop, &json!({ "create": "hers" }));
    let brings = |link: Answer, name: &str| come_in(&hub, "", json!({ "invitation": code_of(link.json()["link"].as_str().unwrap()), "name": name }));
    let invites = |token: &str, name: &str| brings(hub.post("/api/door/invite", token, &json!({ "project": "hers" })), name);
    let names = |said: Answer| {
        assert_eq!(said.status, 200, "{}", said.json());
        said.json()["came"].as_array().cloned().unwrap_or_default().iter().map(|one| format!("{} {}", one["person"].as_str().unwrap(), one["project"].as_str().unwrap())).collect::<Vec<_>>()
    };
    let place = people.find("ana/hers", Some("ana")).unwrap();
    let shut = |token: &str| names(hub.post("/api/door/shut", &laptop, &json!({ "kind": "computer", "id": people.who(token).unwrap().id })));
    // One by the computer, one by a browser that a passkey of its own has opened, and that is signed out again.
    add(&hub, &thief, &theirs);
    hours_go_by(&hub, 30);
    let now = challenge(&hub);
    let browser = cookie(&page(&hub, "in", "", &json!({ "used": theirs.uses(&now), "challenge": now })));
    let [eve, _, gone, _] = [invites(&thief, "eve"), brings(page(&hub, "invite", &browser, &json!({ "project": "ana/hers" })), "mallory"), invites(&thief, "trudy"), invites(&laptop, "cid")];
    assert_eq!(page(&hub, "out", &browser, &json!({})).status, 200);
    people.send_away(&place, "trudy").unwrap();
    assert_eq!(shut(&thief), ["eve ana/hers", "mallory ana/hers"], "Ana's own guest isn't, nor who is gone already");
    assert!(people.who(&gone).is_some() && hub.post("/api/p/ana/hers/show", &eve, &json!({})).status == 200);
    // The same words where she signs out all others.
    let thief = computer(&hub, &laptop, "another");
    invites(&thief, "oscar");
    assert_eq!(names(hub.post("/api/logout", &laptop, &json!({}))), ["oscar ana/hers"]);
}

#[test]
fn an_open_invitation_goes_with_the_passkey_behind_it() {
    let (stick, theirs) = (Device::new(), Device::new());
    let (hub, laptop, thief) = with_ana_and_a_thief(&stick);
    hub.post("/api/projects", &laptop, &json!({ "create": "hers" }));
    // Somebody comes into a browser with a passkey, invites there and signs out.
    let invites_with = |device: &Device| {
        let now = challenge(&hub);
        let browser = cookie(&page(&hub, "in", "", &json!({ "used": device.uses(&now), "challenge": now })));
        let link = page(&hub, "invite", &browser, &json!({ "project": "ana/hers" })).json();
        assert_eq!(page(&hub, "out", &browser, &json!({})).status, 200);
        code_of(link["link"].as_str().unwrap()).to_string()
    };
    add(&hub, &thief, &theirs);
    hours_go_by(&hub, 30);
    let (stolen, hers) = (invites_with(&theirs), invites_with(&stick));
    let id = hub.server.hub.people.who(&thief).unwrap().id;
    assert_eq!(hub.post("/api/door/shut", &laptop, &json!({ "kind": "computer", "id": id })).status, 200);
    let take = |code: &str| hub.post("/api/door/in", "", &json!({ "invitation": code, "name": "eve" })).status;
    assert_eq!((take(&stolen), take(&hers)), (410, 200), "what she has sent from a friend's browser is good");
}

#[test]
fn an_open_invitation_is_told_only_to_the_computer_that_has_made_it() {
    let (hub, laptop, thief) = with_ana_and_a_thief(&Device::new());
    hub.post("/api/projects", &laptop, &json!({ "create": "hers" }));
    let link = |who: &str| hub.post("/api/door/invite", who, &json!({ "project": "ana/hers", "open": true })).json()["link"].as_str().unwrap().to_string();
    let (hers, stolen) = (link(&laptop), link(&thief));
    assert_eq!((link(&laptop), link(&thief)), (hers.clone(), stolen.clone()), "whoever asks twice gets the same");
    assert_ne!(hers, stolen);
    let id = hub.server.hub.people.who(&thief).unwrap().id;
    assert_eq!(hub.post("/api/door/shut", &laptop, &json!({ "kind": "computer", "id": id })).status, 200);
    let take = |link: &str| hub.post("/api/door/in", "", &json!({ "invitation": code_of(link), "name": "eve" })).status;
    assert_eq!((take(&stolen), take(&hers)), (410, 200));
}

#[test]
fn a_passkey_of_a_thief_never_removes_an_older_one() {
    let (hub, ben) = with_ben();
    let (his, thiefs) = (Device::new(), Device::new());
    let thief = computer(&hub, &ben, "thief");
    add(&hub, &ben, &his);
    add(&hub, &thief, &thiefs);
    hours_go_by(&hub, 30);
    let id = newest(&hub, "ben");
    let shut = |token: &str, id: i64, device: &Device| agreed(&hub, token, "shut", &json!({ "kind": "passkey", "id": id }), Some(device)).code();
    assert_eq!(shut(&thief, id - 1, &thiefs), (403, "too_late".into()));
    assert_eq!((shut(&ben, id, &his).0, enter(&hub, &his).0, enter(&hub, &thiefs).0), (200, 200, 403));
}

#[test]
fn a_clock_that_is_behind_changes_nothing_about_a_passkey_or_a_challenge() {
    let device = Device::new();
    let (hub, laptop, _) = with_ana_and_a_thief(&device);
    let people = &hub.server.hub.people;
    people.write(|db| Ok(db.execute("UPDATE passkeys SET at = at + 30000, since = since + 30000", ())?)).unwrap();
    assert!(people.ways_in("ana").unwrap().iter().all(|way| !way.waits()));
    assert_eq!(enter(&hub, &device).0, 200);
    let body = json!({ "kind": "passkey", "id": newest(&hub, "ana") });
    assert_eq!(hub.post("/api/door/shut", &laptop, &body).code(), (403, "needs_touch".into()));
    // A challenge from a clock that is ahead is remembered as long as it is good.
    let made = knujia_core::time::now() + 50_000;
    let begin = format!("{made:012x}{}", &random().unwrap()[..8]);
    let ahead = format!("{begin}{}", &Hash::of(format!("challenge {SECRET}{begin}").as_bytes()).to_string()[..28]);
    come_in(&hub, "", json!({ "used": device.uses(&ahead), "challenge": ahead }));
    let until: i64 = people.read(|db| Ok(db.query_row("SELECT until FROM once WHERE hash = ?1", (Hash::of(ahead.as_bytes()),), |row| row.get(0))?)).unwrap();
    assert!(until >= made + 5 * 60_000, "{}", until - made);
}

#[test]
fn nobody_closes_the_last_way_into_their_account() {
    let (hub, ben) = with_ben();
    let (device, new) = (Device::new(), challenge(&hub));
    let browser = cookie(&page(&hub, "in", "", &json!({ "invitation": invite(&hub, &ben), "name": "ana", "made": device.makes(&new), "challenge": new })));
    let body = json!({ "kind": "passkey", "id": newest(&hub, "ana") });
    let touched = touch(&hub, &device, "/api/door/shut", &body.to_string());
    assert_eq!(page(&hub, "shut", &format!("{browser}{touched}"), &body).status, 200);
    let out = || page(&hub, "out", &browser, &json!({}));
    assert_eq!((out().code(), who(&hub, &browser)), ((403, "needs_passkey".into()), "ana".into()));
    // It says what to do, and that helps.
    let new = challenge(&hub);
    assert_eq!(page(&hub, "passkey", &browser, &json!({ "made": Device::new().makes(&new), "challenge": new })).status, 200);
    assert_eq!((out().status, who(&hub, &browser)), (200, "nobody".into()));
}

#[test]
fn a_person_hears_of_a_new_passkey_in_whatever_their_program_prints() {
    let (hub, laptop, thief) = with_ana_and_a_thief(&Device::new());
    hub.post("/api/projects", &laptop, &json!({ "create": "site" }));
    let agent = hub.post("/api/join", &laptop, &json!({ "project": "site", "name": "opus" })).json()["token"].as_str().unwrap().to_string();
    let show = |token: &str| text(&hub.post("/api/p/ana/site/show", token, &json!({ "args": {} }))).contains(&format!("{HUB}/account"));
    let projects = || hub.post("/api/projects", &laptop, &json!({})).json()["was_that_you"].is_string();
    assert_eq!((show(&laptop), projects()), (false, false));
    add(&hub, &thief, &Device::new());
    for _ in 0..2 {
        assert_eq!((show(&laptop), projects(), show(&agent)), (true, true, false));
        hours_go_by(&hub, 30);
    }
    hours_go_by(&hub, 6 * 24);
    assert_eq!((show(&laptop), projects()), (false, false));
}

#[test]
fn an_account_is_there_with_its_token_or_not_at_all() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let (code, device, new) = (invite(&hub, &ben), Device::new(), challenge(&hub));
    let ana = || hub.post("/api/door/in", "", &json!({ "invitation": code, "name": "ana", "made": device.makes(&new), "challenge": new }));
    // As if the hub ended just there.
    people.write(|db| Ok(db.execute_batch("CREATE TRIGGER ends BEFORE INSERT ON tokens BEGIN SELECT RAISE(ABORT, 'the end'); END")?)).unwrap();
    assert_eq!(ana().status, 500);
    people.write(|db| Ok(db.execute_batch("DROP TRIGGER ends")?)).unwrap();
    let said = ana();
    assert!(said.status == 200 && people.who(said.json()["token"].as_str().unwrap()).is_some(), "{}", text(&said));
}

#[test]
fn a_token_makes_no_other_one_that_nobody_can_shut() {
    let (hub, ana, _) = with_ana_and_a_thief(&Device::new());
    let people = &hub.server.hub.people;
    let ways = || people.ways_in("ana").unwrap().len();
    let before = ways();
    let origin = format!("origin: {HUB}\r\n");
    let send = |headers: &str, body: Value| hub.send("POST", "/api/door/in", &format!("{origin}{headers}"), body.to_string().as_bytes());
    // Whoever is in gets nothing new, however they say who they are.
    for headers in [format!("authorization: Bearer {ana}\r\n"), format!("cookie: __Host-knujia={ana}\r\n")] {
        let answer = send(&headers, json!({}));
        assert!(!answer.headers.contains("set-cookie"), "{}", answer.headers);
    }
    assert_eq!(ways(), before);
    // What a program has is no cookie, and what a browser has is nothing else.
    assert_eq!(who(&hub, &format!("cookie: __Host-knujia={ana}\r\n")), "nobody");
    let browser = cookie(&page(&hub, "in", "", &json!({ "code": link(&hub, &ana) })));
    let token = browser.trim().split_once("=").unwrap().1;
    assert_eq!((who(&hub, &browser), hub.post("/api/projects", token, &json!({})).status), ("ana".into(), 401));

    // Another person takes the browser: what ana's agents have there is over, because no page lists them.
    assert_eq!(hub.post("/api/projects", &ana, &json!({ "create": "hers" })).status, 200);
    let agent = hub.send("POST", "/api/join", &format!("{origin}{browser}"), json!({ "project": "ana/hers", "name": "opus" }).to_string().as_bytes());
    let agent = agent.json()["token"].as_str().unwrap_or_else(|| panic!("{}", text(&agent))).to_string();
    assert!(people.who(&agent).is_some());
    let ben = people.let_in_person("ben", None, "").unwrap();
    page(&hub, "in", &browser, &json!({ "code": link(&hub, &ben) }));
    assert!(people.who(&agent).is_none() && people.who(&ana).is_some());
}

#[test]
fn a_page_hears_when_its_line_has_let_a_computer_in() {
    let (hub, ben) = with_ben();
    let ana = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana" }));
    let came = |token: &str, what: Value| {
        let said = hub.post("/api/door/came", token, &what);
        assert_eq!(said.status, 200, "{}", said.json());
        said.json()["to"].as_str().map(str::to_string)
    };
    for (project, leads) in [(json!({ "project": "ben/site" }), "/ben/site"), (json!({}), "/")] {
        let said = hub.post("/api/door/computer", &ben, &project).json();
        let what = json!({ "code": said["code"] });
        assert!(said["line"].as_str().unwrap().contains(said["code"].as_str().unwrap()));
        assert_eq!(came(&ben, what.clone()), None);
        assert_eq!(hub.post("/api/login", "", &json!({ "code": said["code"], "label": "laptop" })).status, 200);
        assert_eq!((came(&ben, what.clone()), came(&ana, what.clone())), (Some(leads.into()), None), "only whoever it is for");
        assert_eq!(hub.post("/api/door/came", "", &what).status, 401);
    }
    // The page that says that there is no project yet waits for one.
    hub.server.hub.people.send_away(&hub.server.hub.people.find("ben/site", Some("ben")).unwrap(), "ana").unwrap();
    assert_eq!((came(&ana, json!({})), came(&ben, json!({}))), (None, Some("/".into())));
}

#[test]
fn what_opens_an_account_is_listed_and_can_be_shut() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let line = hub.post("/api/door/computer", &ben, &json!({})).json()["line"].as_str().unwrap().to_string();
    let code = line.split(['/', ' ']).find(|word| word.len() >= 48).unwrap().to_string();
    let laptop = hub.post("/api/login", "", &json!({ "code": code, "label": "Ben’s <b>Laptop</b>\u{202e}.local" })).json()["token"].as_str().unwrap().to_string();
    let agent = hub.post("/api/join", &laptop, &json!({ "project": "site", "name": "opus" })).json()["token"].as_str().unwrap().to_string();
    let (new, open) = (challenge(&hub), invite(&hub, &ben));
    hub.post("/api/door/passkey", &ben, &json!({ "made": Device::new().makes(&new), "challenge": new }));
    let ana = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana" }));

    let ways = people.ways_in("ben").unwrap();
    let find = |kind: &str, is_it: &dyn Fn(&Way) -> bool| ways.iter().find(|way| way.kind == kind && is_it(way)).unwrap_or_else(|| panic!("{ways:?}")).id;
    let shut = |token: &str, kind: &str, id: i64| hub.post("/api/door/shut", token, &json!({ "kind": kind, "id": id })).status;
    let lost = find("computer", &|way| way.label == "Ben’s bLaptopb");
    let used = find("invitation", &|way| way.guest.as_deref() == Some("ana"));
    let others = [("computer", lost), ("passkey", find("passkey", &|_| true)), ("invitation", find("invitation", &|way| way.guest.is_none()))];
    for (kind, id) in others {
        assert_eq!(shut(&ana, kind, id), 404, "not hers");
        assert_eq!((shut(&agent, kind, id), shut("", kind, id)), (403, 401));
    }
    for (kind, id) in others {
        assert_eq!((shut(&ben, kind, id), shut(&ben, kind, id)), (200, 404), "{kind}");
    }
    // Who came by whose invitation stays known.
    assert_eq!((shut(&ben, "invitation", used), shut(&ben, "project", 1)), (404, 404));
    assert_eq!([&laptop, &agent, &ben].map(|token| people.who(token).is_some()), [false, false, true]);
    assert_eq!(people.invitation(&open).unwrap_err().code, "no_invitation");
    let left: Vec<_> = people.ways_in("ben").unwrap().into_iter().map(|way| way.kind).collect();
    assert_eq!(left, ["invitation", "computer"]);
}

#[test]
fn nobody_has_more_than_a_few_open_invitations() {
    let (hub, ben) = with_ben();
    let first = invite(&hub, &ben);
    (1..10).for_each(|_| _ = invite(&hub, &ben));
    let more = || hub.post("/api/door/invite", &ben, &json!({ "project": "site" })).code();
    assert_eq!(more(), (429, "too_many".into()));
    come_in(&hub, "", json!({ "invitation": first, "name": "ana" }));
    assert_eq!(more().0, 200);
}

#[test]
fn whoever_asks_for_a_link_again_gets_the_one_that_nobody_has_used() {
    let (hub, ben) = with_ben();
    let open = |project: &str| {
        let said = hub.post("/api/door/invite", &ben, &json!({ "project": project, "open": true })).json();
        let days = (said["until"].as_i64().unwrap() - knujia_core::time::now() + 60_000) / (24 * 3600 * 1000);
        assert_eq!(days, 7, "{said}");
        code_of(said["link"].as_str().unwrap()).to_string()
    };
    assert_eq!(hub.post("/api/projects", &ben, &json!({ "create": "boat" })).status, 200);
    let first = open("ben/site");
    assert!(open("ben/site") == first && open("ben/boat") != first);
    let second = invite(&hub, &ben);
    assert!(second != first && open("ben/site") == second);
    let ana = come_in(&hub, "", json!({ "invitation": second, "name": "ana" }));
    assert_eq!(open("ben/site"), first, "the other one is still open");
    come_in(&hub, "", json!({ "invitation": first, "name": "cid" }));
    assert!(![first, second].contains(&open("ben/site")));
    assert_eq!(hub.post("/api/door/invite", &ana, &json!({ "project": "ben/site", "open": true })).status, 403);
}

#[test]
fn a_computer_does_not_change_hands_unasked() {
    let (hub, ben) = with_ben();
    let ana = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana" }));
    let code = |of: &str| hub.post("/api/door/computer", of, &json!({ "project": "ben/site" })).json()["line"].as_str().unwrap().split(['/', ' ']).find(|word| word.len() >= 48).unwrap().to_string();
    let evil = code(&ana);
    assert_eq!(hub.post("/api/login", &ben, &json!({ "code": evil })).code(), (409, "somebody_else".into()));
    // Whoever is in already gets no second token.
    let own = hub.post("/api/login", &ben, &json!({ "code": code(&ben) })).json();
    assert_eq!(own, json!({ "token": null, "name": "ben", "project": "site" }));
    let new = hub.post("/api/login", "kn_old", &json!({ "code": evil })).json();
    assert!(new["name"] == "ana" && new["token"].is_string(), "{new}");
}

#[test]
fn a_passkey_lets_nobody_in_twice_or_from_another_website() {
    let (hub, ben) = with_ben();
    let (device, first) = (Device::new(), challenge(&hub));
    let add = |device: &Device, challenge: &str| hub.post("/api/door/passkey", &ben, &json!({ "made": device.makes(challenge), "challenge": challenge }));
    assert_eq!(add(&device, &first).status, 200);
    hub.server.hub.people.write(|db| Ok(db.execute("UPDATE passkeys SET since = at", ())?)).unwrap();
    // Nobody else can have the same one.
    for challenge in [&first, &challenge(&hub)] {
        assert_eq!(add(&device, challenge).code(), (403, "wrong_passkey".into()));
    }
    let used = challenge(&hub);
    assert_eq!(hub.post("/api/door/in", "", &json!({ "used": device.uses(&used), "challenge": used })).status, 200);

    let ask = |headers: &str, body: Value| hub.send("POST", "/api/door/in", headers, body.to_string().as_bytes());
    let now = challenge(&hub);
    let good = json!({ "used": device.uses(&now), "challenge": now });
    for site in ["https://evil.example", "http://hub.example", "null"] {
        assert_eq!(ask(&format!("origin: {site}\r\n"), good.clone()).code(), (403, "no_access".into()));
    }
    let mut other = Device::new();
    other.1.clone_from(&device.1);
    for wrong in [
        json!({ "used": other.uses(&now), "challenge": now }),
        json!({ "used": Device::new().uses(&now), "challenge": now }),
        json!({ "used": device.uses(&first), "challenge": now }),
        json!({ "used": device.uses(&used), "challenge": used }),
        json!({ "used": device.uses(HUB), "challenge": HUB }),
        json!({ "used": device.uses(""), "challenge": "" }),
    ] {
        assert_eq!(ask("", wrong.clone()).status, 403, "{wrong}");
    }
    assert_eq!(ask(&format!("origin: {HUB}\r\n"), good.clone()).status, 200);
    assert_eq!(ask("", good).status, 403);
}

#[test]
fn a_line_lets_one_computer_in_and_says_for_what() {
    let (hub, ben) = with_ben();
    let line = |project: Value| {
        let said = hub.post("/api/door/computer", &ben, &json!({ "project": project })).json();
        let path = said["line"].as_str().and_then(|line| line.strip_prefix("curl -fsSL ")?.strip_prefix(HUB)?.strip_suffix(" | sh")).unwrap_or_else(|| panic!("{said}")).to_string();
        let script = text(&get(&hub, &path, "accept: */*\r\n"));
        let code = path.strip_prefix("/get/").unwrap().to_string();
        assert!(script.contains(&format!("echo {code} | \"$home/bin/knujia\" login {HUB}")), "{script}");
        code
    };
    let code = line(json!("ben/site"));
    let said = hub.post("/api/login", "", &json!({ "code": code })).json();
    assert_eq!(said["project"], "site");
    assert_eq!(hub.server.hub.people.who(said["token"].as_str().unwrap()).unwrap().who.name, "ben");
    let again = hub.post("/api/login", "", &json!({ "code": code }));
    assert!(again.code() == (403, "wrong_code".into()) && String::from_utf8_lossy(&again.body).contains(&format!("look at {HUB}/account")));
    // It says nothing about a project if nobody asked for one, and is over when whoever has asked for it is.
    let (code, late) = (line(Value::Null), line(Value::Null));
    let other = hub.post("/api/login", "", &json!({ "code": code })).json();
    assert_eq!(other["project"], Value::Null);
    assert_eq!(hub.post("/api/logout", other["token"].as_str().unwrap(), &json!({})).status, 200);
    assert_eq!(hub.post("/api/login", "", &json!({ "code": late })).status, 403);
    for path in ["/get/x", "/get/", "/join/$(id)/sh", "/program/../hub.db", "/program/plan9"] {
        assert_eq!(get(&hub, path, "").status, 404, "{path}");
    }
}

#[test]
fn an_invitation_is_worth_what_its_maker_is() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let take = |code: &str, name: &str| hub.post("/api/door/in", "", &json!({ "invitation": code, "name": name })).code();
    let code = invite(&hub, &ben);
    // Whoever can't have a name tries another one with the same link.
    for (name, status, why) in [("ben", 409, "name_taken"), ("Ana", 400, "bad_name"), ("join", 400, "bad_name"), ("", 400, "bad_name")] {
        assert_eq!(take(&code, name), (status, why.into()), "{name}");
    }
    // Nor does somebody use it up who is in the project anyway.
    assert_eq!(hub.post("/api/door/in", &ben, &json!({ "invitation": code })).json(), json!({ "token": null, "name": "ben", "project": "site" }));
    let ana = come_in(&hub, "", json!({ "invitation": code, "name": "ana" }));
    // Only whose project it is brings somebody in.
    let hers = hub.post("/api/door/invite", &ana, &json!({ "project": "ben/site" }));
    assert_eq!(hers.code(), (403, "only_owner".into()));
    people.send_away(&people.find("ben/site", Some("ben")).unwrap(), "ana").unwrap();
    // She has her account all the same, and comes back with a new link. Nobody asks her who she is.
    assert_eq!(hub.post("/api/door/in", &ana, &json!({ "invitation": invite(&hub, &ben) })).json()["project"], "ben/site");
    let lost = invite(&hub, &ben);
    assert_eq!(hub.post("/api/logout", &ben, &json!({})).status, 200);
    assert_eq!(take(&lost, "cid").0, 410);
    assert_eq!(take("nothing", "cid").0, 410);
    assert_eq!(hub.post("/api/door/in", "", &json!({ "name": "cid" })).code(), (403, "needs_invitation".into()));
}

#[test]
fn only_a_person_in_the_project_can_invite() {
    let (hub, ben) = with_ben();
    let agent = hub.post("/api/join", &ben, &json!({ "project": "site", "name": "opus" })).json()["token"].as_str().unwrap().to_string();
    let cid = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "cid" }));
    hub.server.hub.people.send_away(&hub.server.hub.people.find("ben/site", Some("ben")).unwrap(), "cid").unwrap();
    for (token, project, status) in [(&agent[..], "site", 403), (&cid, "ben/site", 404), ("", "ben/site", 401), (&ben, "none", 404)] {
        for what in ["invite", "computer"] {
            assert_eq!(hub.post(&format!("/api/door/{what}"), token, &json!({ "project": project })).status, status, "{what} {project}");
        }
    }
}

#[test]
fn the_first_link_is_for_nobody_else() {
    let (hub, link) = Running::public(HUB);
    let said = text(&get(&hub, &format!("/join/{}", code_of(&link)), ""));
    assert!(said.contains("the first person on the hub https://hub.example"), "{said}");
    // The hub begins again, and says another one. Both are good until somebody is here.
    let newer = format!("{HUB}/join/{}", hub.server.hub.people.invite_first().unwrap().unwrap());
    let take = |link: &str, name: &str| hub.post("/api/door/in", "", &json!({ "invitation": code_of(link), "name": name })).status;
    assert_eq!((take(&link, "ben"), take(&newer, "eve"), take(&link, "eve")), (200, 410, 410));
    assert_eq!(hub.server.hub.people.invite_first().unwrap(), None);
}

#[test]
fn the_hub_has_programs_for_other_computers() {
    let (hub, _) = Running::public(HUB);
    let programs = hub.home().join("programs");
    std::fs::create_dir(&programs).unwrap();
    let program: Vec<u8> = (0..200_000u32).flat_map(u32::to_le_bytes).collect();
    std::fs::write(programs.join("linux-x86_64"), &program).unwrap();
    let got = get(&hub, "/program/linux-x86_64", "");
    assert!(got.status == 200 && got.body == program);
    let none = if cfg!(target_os = "macos") { "linux-aarch64" } else { "macos-aarch64" };
    assert_eq!(get(&hub, &format!("/program/{none}"), "").status, 404);
}

#[test]
fn a_hub_on_ones_own_computer_has_no_door() {
    let hub = Running::with(With { site: super::server::names(), here: None });
    for what in ["ask", "in", "passkey", "invite", "computer", "shut"] {
        assert_eq!(hub.post(&format!("/api/door/{what}"), &hub.person, &json!({ "project": "p" })).code(), (400, "only_here".into()));
    }
    for path in [format!("/get/{}", "0".repeat(48)), "/join/x".into(), "/program/linux-x86_64".into()] {
        assert_eq!(hub.send("GET", &path, "", b"").status, 404, "{path}");
    }
}

#[test]
fn six_digits_open_nothing_where_everybody_can_try() {
    let (hub, ben) = with_ben();
    assert_eq!(hub.post("/api/code", &ben, &json!({})).status, 404);
    assert_eq!(hub.post("/api/login", "", &json!({ "code": "123456" })).code(), (403, "wrong_code".into()));
    assert!(!get(&hub, "/in?code=123456", "sec-fetch-site: same-origin\r\n").headers.contains("set-cookie"));
}

// --- What a thief tries, and a website ---

/// The code in the line for a computer.
fn line_for(hub: &Running, token: &str) -> String {
    code_in(&hub.post("/api/door/computer", token, &json!({})))
}

fn code_in(answer: &Answer) -> String {
    let said = answer.json();
    said["line"].as_str().unwrap_or_else(|| panic!("{said}")).split(['/', ' ']).find(|word| word.len() >= 48).unwrap().into()
}

/// Ana, who has made her account with this device, and the token of her laptop. Whoever has that, such as every
/// agent on it, has let in one more computer.
fn with_ana_and_a_thief(device: &Device) -> (Running, String, String) {
    let (hub, ben) = with_ben();
    let new = challenge(&hub);
    let laptop = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana", "made": device.makes(&new), "challenge": new, "label": "Ana’s Laptop" }));
    let thief = hub.post("/api/login", "", &json!({ "code": line_for(&hub, &laptop), "label": "Ana’s iMac" })).json()["token"].as_str().unwrap().to_string();
    (hub, laptop, thief)
}

#[test]
fn whoever_has_a_computers_token_never_gets_the_account() {
    let (stick, theirs) = (Device::new(), Device::new());
    let (hub, _, thief) = with_ana_and_a_thief(&stick);
    let new = challenge(&hub);
    assert_eq!(hub.post("/api/door/passkey", &thief, &json!({ "made": theirs.makes(&new), "challenge": new })).json()["waits"], true);
    let ways = hub.server.hub.people.ways_in("ana").unwrap();
    for way in ways.iter().filter(|way| way.kind == "passkey" && way.at == way.when) {
        hub.post("/api/door/shut", &thief, &json!({ "kind": "passkey", "id": way.id }));
    }
    assert_eq!(hub.post("/api/logout", &thief, &json!({})).status, 200);
    // All that Ana has now is her passkey, and it is enough.
    let now = challenge(&hub);
    let home = hub.post("/api/door/in", "", &json!({ "used": stick.uses(&now), "challenge": now }));
    assert_eq!(home.status, 200, "{}", home.json());
}

#[test]
fn a_lost_computer_is_out_with_all_that_it_has_let_in() {
    let (hub, laptop, thief) = with_ana_and_a_thief(&Device::new());
    let people = &hub.server.hub.people;
    let further = hub.post("/api/login", "", &json!({ "code": line_for(&hub, &thief), "label": "" })).json()["token"].as_str().unwrap().to_string();
    let lost = people.ways_in("ana").unwrap().into_iter().find(|way| way.label == "Ana’s Laptop").unwrap();
    // She is at another one, with her passkey.
    let here = people.let_in_person("ana", None, "At home").unwrap();
    assert_eq!(hub.post("/api/door/shut", &here, &json!({ "kind": "computer", "id": lost.id })).status, 200);
    assert_eq!([&laptop, &thief, &further, &here].map(|token| people.who(token).is_some()), [false, false, false, true]);
}

#[test]
fn of_many_in_the_same_moment_one_comes_in() {
    let (hub, link) = Running::public(HUB);
    let race = |code: &str, name: &str| {
        std::thread::scope(|all| {
            let each: Vec<_> = (0..8).map(|i| { let hub = &hub; all.spawn(move || hub.post("/api/door/in", "", &json!({ "invitation": code, "name": format!("{name}-{i}") }))) }).collect();
            let came: Vec<Answer> = each.into_iter().map(|one| one.join().unwrap()).filter(|answer| answer.status == 200).collect();
            assert_eq!(came.len(), 1);
            came[0].json()["token"].as_str().unwrap().to_string()
        })
    };
    let first = race(code_of(&link), "first");
    assert_eq!(hub.post("/api/projects", &first, &json!({ "create": "site" })).status, 200);
    let owner = hub.server.hub.people.who(&first).unwrap().who.name.clone();
    let link = hub.post("/api/door/invite", &first, &json!({ "project": "site" })).json();
    race(code_of(link["link"].as_str().unwrap()), "second");
    let team = hub.server.hub.people.team(hub.server.hub.people.find("site", Some(&owner)).unwrap().id).unwrap();
    assert_eq!(team.len(), 2, "{team:?}");
}

#[test]
fn a_browser_does_nothing_for_another_website_and_an_agent_opens_nothing() {
    let (hub, ben) = with_ben();
    let entry = page(&hub, "in", "", &json!({ "code": hub.post("/api/link", &ben, &json!({})).json()["url"].as_str().unwrap().strip_prefix("/in/").unwrap() }));
    let bens = cookie(&entry);
    let agent = hub.post("/api/join", &ben, &json!({ "project": "site", "name": "opus" })).json()["token"].as_str().unwrap().to_string();
    let code = invite(&hub, &ben);
    let before = hub.server.hub.people.ways_in("ben").unwrap();
    let body = json!({ "project": "site", "invitation": code, "kind": "computer", "id": before.last().unwrap().id, "create": "theirs", "name": "elf", "args": {} }).to_string();
    let doors = ["door/invite", "door/computer", "door/passkey", "door/shut", "logout", "link", "code", "join", "projects", "p/site/show", "p/site/policy"];
    for what in doors {
        for origin in ["", "origin: null\r\n", "origin: https://evil.example\r\n", "origin: https://hub.example.evil.example\r\n", "origin: https://hub.example:444\r\n", "origin: http://hub.example\r\n"] {
            let answer = hub.send("POST", &format!("/api/{what}"), &format!("{origin}{bens}"), body.as_bytes());
            assert!([401, 403].contains(&answer.status), "{what} {origin}: {} {}", answer.status, text(&answer));
        }
        if !what.starts_with("p/") {
            let answer = hub.send("POST", &format!("/api/{what}"), &format!("authorization: Bearer {agent}\r\n"), body.as_bytes());
            assert_eq!(answer.status, 403, "{what} for an agent: {}", text(&answer));
        }
    }
    assert_eq!(hub.server.hub.people.ways_in("ben").unwrap(), before);
}

#[test]
fn nothing_on_the_hubs_disk_lets_anybody_in() {
    let (hub, ben) = with_ben();
    let codes = [invite(&hub, &ben), line_for(&hub, &ben), ben, hub.post("/api/link", &hub.server.hub.people.let_in_person("ben", None, "").unwrap(), &json!({})).json()["url"].as_str().unwrap().strip_prefix("/in/").unwrap().into()];
    hub.server.hub.people.back_up().unwrap();
    // Somebody tries with a wrong name, so that there is something to complain about.
    assert_eq!(hub.post("/api/door/in", "", &json!({ "invitation": codes[0], "name": "Ana" })).status, 400);
    let (mut dirs, mut files) = (vec![hub.home().to_path_buf()], 0);
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                dirs.push(entry.path());
            } else if let Ok(bytes) = std::fs::read(entry.path()) {
                files += 1;
                let all = String::from_utf8_lossy(&bytes);
                assert!(codes.iter().all(|code| !all.contains(code.as_str())), "{:?}", entry.path());
            }
        }
    }
    assert!(files > 2);
}

#[test]
fn a_passkey_that_counts_goes_with_a_touch_and_nothing_else() {
    let (stick, phone) = (Device::new(), Device::new());
    let (hub, laptop, _) = with_ana_and_a_thief(&stick);
    let new = challenge(&hub);
    let ben = hub.server.hub.people.let_in_person("ben", None, "").unwrap();
    let cid = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "cid", "made": phone.makes(&new), "challenge": new }));
    let id = hub.server.hub.people.ways_in("ana").unwrap().into_iter().find(|way| way.kind == "passkey").unwrap().id;
    let shut = |token: &str, touched: Option<&Device>| agreed(&hub, token, "shut", &json!({ "kind": "passkey", "id": id }), touched).code();
    assert_eq!(shut(&laptop, None), (403, "needs_touch".into()));
    assert_eq!(shut(&laptop, Some(&phone)), (403, "needs_touch".into()), "somebody else's");
    assert_eq!(shut(&cid, Some(&phone)).0, 404, "with one's own, but not one's own passkey");
    assert_eq!(shut(&laptop, Some(&stick)).0, 200);
    let now = challenge(&hub);
    assert_eq!(hub.post("/api/door/in", "", &json!({ "used": stick.uses(&now), "challenge": now })).code(), (403, "wrong_passkey".into()));
}

#[test]
fn a_touch_is_good_for_one_request_of_one_person() {
    let (stick, phone) = (Device::new(), Device::new());
    let (hub, laptop, _) = with_ana_and_a_thief(&stick);
    let new = challenge(&hub);
    let ben = hub.server.hub.people.let_in_person("ben", None, "").unwrap();
    let cid = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "cid", "made": phone.makes(&new), "challenge": new }));
    let send = |token: &str, address: &str, headers: &str, body: &str| {
        let answer = hub.send("POST", address, &format!("authorization: Bearer {token}\r\n{headers}"), body.as_bytes());
        (answer.status, text(&answer))
    };
    // Behind each of these doors is somebody who says who came through.
    for door in DOORS.iter().filter(|door| door.touch) {
        assert!(door.method == "POST" && [For::Project(Need::Own), For::Project(Need::Work)].contains(&door.open), "{}: say in this test what it needs", door.path);
        let [address, other] = ["ana/hers", "ana/other"].map(|project| door.path.replace("{owner}/{project}", project));
        let went = (200, "ana".to_string());
        let no = |(status, said): (u16, String), why: &str| assert!(status == 403 && !said.contains("ana"), "{address}, {why}: {status} {said}");
        no(send(&laptop, &address, "", "person=eve"), "without a touch");
        let touched = touch(&hub, &stick, &address, "person=eve");
        no(send(&laptop, &other, &touched, "person=eve"), "for another project");
        no(send(&laptop, &address, &touched, "person=ben"), "with something else in it");
        no(send(&laptop, &format!("{address}?person=ben"), &touched, "person=eve"), "with something else in the address");
        no(send(&cid, &address, &touched, "person=eve"), "of somebody else");
        no(send(&laptop, &address, &touch(&hub, &phone, &address, "person=eve"), "person=eve"), "with somebody else's passkey");
        let number = challenge(&hub);
        no(send(&laptop, &address, &format!("x-knujia-touch: {}\r\n", json!({ "number": number, "used": stick.uses(&number) })), "person=eve"), "as if to come in");
        no(send(&laptop, &address, &touch_for(&stick, &"0".repeat(48), &address, "person=eve"), "person=eve"), "with a number of its own");
        assert_eq!(send(&laptop, &address, "x-knujia-touch: {\r\n", "person=eve").0, 400, "with half of one");
        let touched = touch(&hub, &stick, &address, "person=eve");
        assert_eq!(send(&laptop, &address, &touched, "person=eve"), went);
        no(send(&laptop, &address, &touched, "person=eve"), "a second time");
        // Whoever isn't signed in is nobody, with or without.
        assert_eq!(send("", &address, &touch(&hub, &stick, &address, "person=eve"), "person=eve"), (200, "nobody".into()));
    }
    // A passkey that waits for its day agrees to nothing.
    let late = Device::new();
    add(&hub, &laptop, &late);
    let (status, said) = send(&laptop, "/ana/hers/away", &touch(&hub, &late, "/ana/hers/away", "person=eve"), "person=eve");
    assert!(status == 403 && said.contains("counts in 24 hours"), "{said}");
    // Hiding something again needs none.
    assert_eq!(send(&laptop, "/ana/hers/private", "", "").1, "ana");
}

#[test]
fn rules_change_on_a_hub_for_others_only_where_their_person_reads_them() {
    let (hub, laptop, _) = with_ana_and_a_thief(&Device::new());
    hub.post("/api/projects", &laptop, &json!({ "create": "site" }));
    let policy = |args: Value| hub.post("/api/p/ana/site/policy", &laptop, &json!({ "args": args }));
    let before = policy(json!({})).json();
    let set = json!({ "approvals": 1, "checks": [{ "name": "all", "run": "echo \"#1 & 50%\" # é" }] });
    let no = policy(json!({ "set": set }));
    assert_eq!(no.code(), (403, "needs_touch".into()));
    let next = no.json()["next"][0].as_str().unwrap().to_string();
    let (address, wanted) = next.split(": ").nth(1).unwrap().split_once('#').unwrap();
    assert_eq!(address, format!("{HUB}/ana/site/rules"));
    assert!(wanted.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'%'), "{wanted}");
    assert_eq!(serde_json::from_str::<Value>(&percent_encoding::percent_decode_str(wanted).decode_utf8().unwrap()).unwrap(), set);
    // What can't be a rule needs no finger to find that out.
    for odd in [json!({ "approvals": 11 }), json!({ "nothing": 1 }), json!({ "mirror": { "remote": "https://localhost/x.git" } })] {
        let (status, code) = policy(json!({ "set": odd })).code();
        assert!(status < 500 && code != "needs_touch", "{odd}: {status} {code}");
    }
    assert_eq!(policy(json!({})).json(), before);
}

#[test]
fn what_a_browser_has_let_in_is_not_forgotten_when_another_person_takes_it() {
    let (hub, laptop, thief) = with_ana_and_a_thief(&Device::new());
    let ben = hub.server.hub.people.let_in_person("ben", None, "").unwrap();
    let browser = cookie(&page(&hub, "in", "", &json!({ "code": link(&hub, &thief) })));
    let code = code_in(&page(&hub, "computer", &browser, &json!({})));
    let further = hub.post("/api/login", "", &json!({ "code": code })).json()["token"].as_str().unwrap().to_string();
    page(&hub, "in", &browser, &json!({ "code": link(&hub, &ben) }));
    let people = &hub.server.hub.people;
    let id = people.who(&thief).unwrap().id;
    assert_eq!(hub.post("/api/door/shut", &laptop, &json!({ "kind": "computer", "id": id })).status, 200);
    assert_eq!([&laptop, &thief, &further, &ben].map(|token| people.who(token).is_some()), [true, false, false, true]);
}

#[test]
fn an_account_has_a_limit_of_everything_and_a_touch_opens_it_all_the_same() {
    let device = Device::new();
    let (hub, laptop, _) = with_ana_and_a_thief(&device);
    let login = |code: &str| hub.post("/api/login", "", &json!({ "code": code })).code();
    let codes: Vec<String> = (0..21).map(|_| line_for(&hub, &laptop)).collect();
    assert_eq!(login(&codes[0]), (403, "wrong_code".into()), "the oldest one is over");
    assert!(codes[1..19].iter().all(|code| login(code).0 == 200));
    assert_eq!(login(&codes[19]), (429, "too_many".into()));
    let more = || {
        add(&hub, &laptop, &Device::new()).code()
    };
    assert!((1..20).all(|_| more().0 == 200));
    assert_eq!(more(), (429, "too_many".into()));
    let now = challenge(&hub);
    assert_eq!(hub.post("/api/door/in", "", &json!({ "used": device.uses(&now), "challenge": now })).status, 200);
}

/// The hub sleeps and is there again.
fn slept(hub: &mut Option<Running>) -> &Running {
    let home = hub.take().unwrap().stop();
    hub.insert(Running::public_at(home, HUB).0)
}

#[test]
fn a_hub_may_sleep_between_any_two_steps_of_somebody_who_comes_in() {
    let (first, link) = Running::public(HUB);
    let hub = &mut Some(first);
    // The first person has opened the link, and a later start has printed another one.
    let ben = come_in(slept(hub), "", json!({ "invitation": code_of(&link), "name": "ben" }));
    assert_eq!(slept(hub).post("/api/projects", &ben, &json!({ "create": "site" })).status, 200);

    // In a browser.
    let invitation = invite(slept(hub), &ben);
    assert_eq!(get(slept(hub), &format!("/join/{invitation}"), "").status, 200);
    let device = Device::new();
    let new = challenge(slept(hub));
    let ana = cookie(&page(slept(hub), "in", "", &json!({ "invitation": invitation, "name": "ana", "made": device.makes(&new), "challenge": new })));
    let line = page(slept(hub), "computer", &ana, &json!({ "project": "ben/site" })).json();
    let code = line["line"].as_str().unwrap().split(['/', ' ']).find(|word| word.len() >= 48).unwrap().to_string();
    assert_eq!(get(slept(hub), &format!("/get/{code}"), "").status, 200);
    let come = slept(hub).post("/api/login", "", &json!({ "code": code, "label": "Laptop" })).json();
    assert_eq!((&come["name"], &come["project"]), (&json!("ana"), &json!("ben/site")));
    let laptop = come["token"].as_str().unwrap().to_string();
    // It was good once, also after a sleep, and so is a touch.
    assert_eq!(slept(hub).post("/api/login", "", &json!({ "code": code })).code(), (403, "wrong_code".into()));
    let to_open = self::link(slept(hub), &laptop);
    assert_eq!(page(slept(hub), "in", "", &json!({ "code": to_open })).status, 200);
    let now = challenge(slept(hub));
    let touch = json!({ "used": device.uses(&now), "challenge": now });
    assert_eq!([slept(hub).post("/api/door/in", "", &touch).status, slept(hub).post("/api/door/in", "", &touch).status], [200, 403]);

    // With the program.
    let invitation = invite(slept(hub), &ben);
    assert_eq!(get(slept(hub), &format!("/join/{invitation}/sh"), "").status, 200);
    let cid = come_in(slept(hub), "", json!({ "invitation": invitation, "name": "cid", "mine": "c".repeat(48) }));
    assert_eq!(slept(hub).post("/api/join", &cid, &json!({ "project": "ben/site", "name": "opus" })).status, 200);
}

#[test]
fn whoever_did_not_hear_the_answer_asks_again() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let invitation = invite(&hub, &ben);
    let mine = "0123456789abcdef".repeat(3);
    let ask = |name: &str, mine: &str| hub.post("/api/door/in", "", &json!({ "invitation": invitation, "name": name, "label": "Laptop", "mine": mine }));
    let ana = ask("ana", &mine).json();
    assert_eq!(ask("ana", &mine).json(), ana);
    assert_eq!(people.ways_in("ana").unwrap().len(), 1);
    // Only that program, and only for this name.
    for (name, mine) in [("ana", "f".repeat(48)), ("ben", mine.clone()), ("ana", String::new())] {
        assert_eq!(ask(name, &mine).code(), (410, "no_invitation".into()), "{name} {mine}");
    }
    let token = ana["token"].as_str().unwrap();
    // The folder didn't work, and she does the same again.
    let again = |token: &str| hub.post("/api/door/in", token, &json!({ "invitation": invitation, "name": "ana" }));
    assert_eq!(again(token).json(), json!({ "token": null, "name": "ana", "project": "ben/site" }));
    // In a browser, where her answer was lost with the cookie.
    let (device, code) = (Device::new(), invite(&hub, &ben));
    let new = challenge(&hub);
    page(&hub, "in", "", &json!({ "invitation": code, "name": "cid", "made": device.makes(&new), "challenge": new }));
    let now = challenge(&hub);
    let back = page(&hub, "in", "", &json!({ "invitation": code, "used": device.uses(&now), "challenge": now }));
    assert_eq!(back.json()["to"], "/in?project=ben/site");
    // Nobody who was sent away comes back with it.
    people.send_away(&people.find("ben/site", Some("ben")).unwrap(), "ana").unwrap();
    assert_eq!(again(token).code(), (410, "no_invitation".into()));
}

#[test]
fn a_lost_answer_or_a_full_account_uses_up_no_line_for_a_computer() {
    let (hub, ben) = with_ben();
    let people = &hub.server.hub.people;
    let (mine, other) = ("0123456789abcdef".repeat(3), "f".repeat(48));
    let login = |token: &str, code: &str, mine: &str| hub.post("/api/login", token, &json!({ "code": code, "label": "Laptop", "mine": mine }));
    let count = || people.ways_in("ben").unwrap().len();
    let code = line_for(&hub, &ben);
    let first = login("", &code, &mine).json();
    let laptop = first["token"].as_str().unwrap();
    assert_eq!((login("", &code, &mine).json(), count()), (first.clone(), 2));
    assert_eq!(login("", &code, &other).code(), (403, "wrong_code".into()), "another computer has used it");
    // Whoever was thrown out doesn't come back with it.
    hub.post("/api/logout", &ben, &json!({}));
    assert!(people.who(laptop).is_none() && login("", &code, &mine).status == 403 && count() == 1);
    // And whoever is in already needs nothing, however often they ask.
    let code = line_for(&hub, &ben);
    for _ in 0..2 {
        assert_eq!(login(&ben, &code, &mine).json()["token"], Value::Null);
    }

    // The same in a browser, which makes up something new only when it has heard the answer.
    let (code, next) = (link(&hub, &ben), link(&hub, &ben));
    let enter = |code: &str, mine: &str| page(&hub, "in", "", &json!({ "code": code, "mine": mine }));
    let browser = cookie(&enter(&code, &mine));
    assert_eq!([cookie(&enter(&code, &mine)), cookie(&enter(&next, &mine))], [browser.clone(), browser.clone()]);
    assert!(count() == 2 && !browser.contains(&mine) && enter(&code, &other).status == 403);

    for _ in count()..20 {
        computer(&hub, &ben, "one more");
    }
    let code = line_for(&hub, &ben);
    assert_eq!(login("", &code, &mine).code(), (429, "too_many".into()));
    let out = people.ways_in("ben").unwrap().into_iter().find(|way| way.label == "one more").unwrap().id;
    hub.post("/api/door/shut", &ben, &json!({ "kind": "computer", "id": out }));
    assert_eq!(login("", &code, &mine).status, 200);
}

#[test]
fn nobody_without_an_invitation_hears_who_is_here() {
    let (hub, ben) = with_ben();
    hub.post("/api/join", &ben, &json!({ "project": "site", "name": "opus" }));
    let code = invite(&hub, &ben);
    let ask = |name: &str, invitation: &str| hub.post("/api/door/ask", "", &json!({ "name": name, "invitation": invitation })).code();
    for name in ["ben", "opus", "nobody", "N o"] {
        assert_eq!((ask(name, ""), ask(name, "nonsense")), ((410, "no_invitation".into()), (410, "no_invitation".into())), "{name}");
    }
    assert_eq!([ask("ben", &code).1, ask("opus", &code).1], ["name_taken", "name_taken"]);
    assert_eq!(ask("ana", &code).0, 200);
}

#[test]
fn a_name_is_never_taken_for_the_one_who_is_here_already() {
    let (hub, ben) = with_ben();
    let ana = come_in(&hub, "", json!({ "invitation": invite(&hub, &ben), "name": "ana" }));
    assert_eq!(hub.post("/api/projects", &ben, &json!({ "create": "boat" })).status, 200);
    let code = hub.post("/api/door/invite", &ben, &json!({ "project": "ben/boat" })).json()["link"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let join = |token: &str, name: Value| hub.post("/api/door/in", token, &json!({ "invitation": code, "name": name })).code();
    assert_eq!(join(&ana, json!("cid")), (409, "somebody_else".into()));
    // A token that is no good any more is none.
    assert_eq!((join("kn_old", Value::Null), join("", Value::Null)), ((400, "needs_name".into()), (400, "needs_name".into())));
    assert_eq!(join("kn_old", json!("cid")).0, 200, "it is still good");
}
