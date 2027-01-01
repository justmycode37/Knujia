//! A project is taken off the hub while everybody is looking at it, and comes back.

use crate::doors::token;
use crate::strangers::{Town, cookie};
use knujia_core::ids::ChangeId;
use serde_json::json;
use std::io::Read;

#[test]
fn a_project_is_gone_for_everybody_at_once_and_comes_back_as_it_was() {
    let town = Town::new();
    let (hub, people) = (&town.hub, &town.hub.server.hub.people);
    let place = people.find("p", Some("kim")).unwrap();
    people.set_public(&place, Some(ChangeId(1))).unwrap();
    people.like(&place, "eve", true).unwrap();
    let get = |path: &str, who: &str| hub.ask("GET", path, &(if who.is_empty() { String::new() } else { cookie(who) } + "accept: text/html\r\n"), "");
    let post = |what: &str, who: &str| hub.ask("POST", &format!("/kim/p/{what}"), &token(who), "");
    assert_eq!(town.command(&town.ann, "kim/p", "say", json!({ "text": "Good morning" })).status, 200);
    let pages = || [("/kim/p", &*town.eve), ("/kim", &town.eve), ("/eve", &town.eve), ("/explore", ""), ("/kim/p/team", &town.ben), ("/", &town.ben)].map(|(path, who)| get(path, who).body);
    // The hub does that by itself within a minute, and the pages would be others then.
    hub.server.hub.reach(&place).unwrap().count(&|| false).unwrap();
    let before = pages();
    for (n, page) in before.iter().enumerate() {
        assert!(page.contains("/kim/p"), "{n}: {page}");
    }

    // Only the owner finds the way, and only they get through.
    let about = |who: &str| get("/kim/p/about", who).body;
    assert!(about(&town.kim).contains("/kim/p/off") && !about(&town.ben).contains("/kim/p/off"));
    assert!(get("/kim/p/off", &town.kim).body.contains("The files stay in everybody’s folders."));
    for (who, status) in [(&town.ben, 404), (&town.ann, 401), (&town.eve, 404)] {
        let answer = post("off", who);
        assert_eq!(answer.status, status, "{}", answer.body);
    }
    let live = [&town.kim, &town.ben].map(|who| {
        let mut page = hub.begin("GET", "/kim/p/live?place=chat&since=0", &format!("{}connection: close\r\n", cookie(who)), 0);
        assert!(page.read(&mut [0; 4096]).unwrap() > 0);
        page
    });
    assert_eq!(post("off", &town.kim).status, 204);
    for mut page in live {
        page.read_to_end(&mut vec![]).unwrap();
    }

    // To whoever isn't in it, it is as if there had never been one.
    for (path, who) in [("/kim/p", &*town.eve), ("/kim/p", ""), ("/kim/p/about", &town.eve), ("/kim/p/recipe.txt", &town.eve)] {
        assert_eq!(get(path, who), get(&path.replace("/p", "/none"), who), "{path}");
    }
    for (path, who) in [("/kim", &town.eve), ("/eve", &town.eve), ("/explore", &town.eve), ("/", &town.ben), ("/", &town.kim), ("/kim", &town.kim)] {
        assert!(!get(path, who).body.contains("/kim/p"), "{path}");
    }
    // Whoever is in it hears what has become of it, whatever they ask for.
    for (who, what) in [(&town.ben, "show"), (&town.bob, "land"), (&town.ann, "start"), (&town.kim, "show")] {
        let answer = town.command(who, "kim/p", what, json!({}));
        let said = answer.json();
        assert_eq!((answer.status, &said["code"]), (423, &json!("taken_off")), "{said}");
        assert!(said["message"].as_str().unwrap().contains("its files are still in your folder") && said["next"][0].as_str().unwrap().contains("bring it back"), "{said}");
    }
    assert_eq!(hub.ask("POST", "/api/join", &token(&town.ben), r#"{"project":"kim/p","name":"new"}"#).status, 423);
    assert!(get("/kim/p", &town.ben).body.contains("kim has taken kim/p off this hub"));
    assert!(!get("/kim/p", &town.ben).body.contains("Bring it back"));
    for page in ["/kim/p", "/kim/p/chat"] {
        assert!(["You took it off today", "Bring it back", "Delete it now"].iter().all(|words| get(page, &town.kim).body.contains(words)));
    }
    for what in ["on", "delete"] {
        assert_eq!(post(what, &town.ben).status, 423);
    }

    assert_eq!(post("on", &town.kim).status, 204);
    assert_eq!(pages(), before);
    assert!(get("/kim/p/chat", &town.ben).body.contains("Good morning"));
    assert_eq!(town.command(&town.bob, "kim/p", "show", json!({})).status, 200);

    // Whoever wants it gone today.
    for what in ["off", "delete"] {
        let answer = post(what, &town.kim);
        assert_eq!(answer.status, 204, "{what}: {}", answer.body);
    }
    for who in [&*town.kim, &town.ben, &town.eve, ""] {
        assert_eq!(get("/kim/p", who), get("/kim/none", who));
    }
    town.soon("nothing is left", || !hub.home.path().join("hub/projects/p.db").exists());
    assert_eq!(town.command(&town.bob, "kim/p", "show", json!({})).status, 401);
}
