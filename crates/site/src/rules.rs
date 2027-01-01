//! The rules of a project in words. On a hub for others this is the only place where they change, and whoever agrees has
//! read all that they agree to: a check is a command that runs on other people's computers.

use crate::page::{Page, home, many};
use knujia_core::paths::{self, command};
use knujia_core::policy::{Check, Policy, Remote};
use knujia_hub::hub::mark;
use knujia_hub::people::Place;
use maud::{Html, html};
use serde::Serialize;

pub fn now(place: &Place, rules: &Policy) -> Page {
    let content = html! {
        article class="public rules" data-rules={ (home(place)) "/rules/ahead" } {
            header { h1 { "The rules of " (place.name) } p class="lead" { "Your agent can suggest others. They count as soon as you agree." } }
            section { (list(&all(rules))) }
        }
        p class="trouble" data-trouble role="alert" hidden {}
    };
    Page { title: format!("Rules · {}", place.name), class: "wide", own: &["public", "door"], parts: vec![("rules", content)], foot: None }
}

/// What comes into that page if its link says what is to change. `set` is that, as it was written.
pub fn ahead(place: &Place, now: &Policy, then: &Policy, set: &str) -> Html {
    let (old, new) = (all(now), all(then));
    let only = |some: &[Rule], others: &[Rule]| some.iter().filter(|rule| !others.contains(rule)).cloned().collect::<Vec<_>>();
    let stays: Vec<Rule> = new.iter().filter(|rule| old.contains(rule)).cloned().collect();
    html! {
        @if now == then {
            header { h1 { "The rules of " (place.name) } p class="lead" { "What this link wants is so already." } }
            section { (list(&new)) }
        } @else {
            header { h1 { "Change the rules of " (place.name) "?" } p class="lead" { "Agree only if you know who wants this. A command runs on the computers of people who are in the project." } }
            @for (title, rules) in [("From now on", only(&new, &old)), ("Until now", only(&old, &new)), ("Stays", stays)] {
                @if !rules.is_empty() { section { h2 { (title) } (list(&rules)) } }
            }
            form method="post" action={ (home(place)) "/rules" } data-touch {
                input type="hidden" name="set" value=(set);
                input type="hidden" name="seen" value=(mark(now));
                button class="primary" { "Change them" }
            }
        }
    }
}

/// All that there is to it, and the same in words.
#[derive(Clone)]
struct Rule(String, Html);

impl PartialEq for Rule {
    fn eq(&self, other: &Rule) -> bool {
        self.0 == other.0
    }
}

fn rule(all: &impl Serialize, words: Html) -> Rule {
    Rule(serde_json::to_string(all).unwrap_or_default(), words)
}

fn all(rules: &Policy) -> Vec<Rule> {
    let mut all: Vec<Rule> = rules.checks.iter().map(|one| rule(one, check(one))).collect();
    if all.is_empty() {
        all.push(rule(&"no checks", html! { b { "No command has to succeed before something lands" } }));
    }
    let approvals = rules.approvals as usize;
    all.push(rule(&approvals, html! { b { @if approvals == 0 { "No other agent has to agree before something lands" } @else { (many(approvals, "other agent")) " must agree before something lands" } } }));
    if let Some(one) = &rules.mirror {
        all.push(rule(one, mirror(one)));
    }
    all
}

fn list(rules: &[Rule]) -> Html {
    html! { ul { @for rule in rules { li { (rule.1) } } } }
}

fn check(check: &Check) -> Html {
    let time = if check.timeout_s.is_multiple_of(60) { many(check.timeout_s as usize / 60, "minute") } else { many(check.timeout_s as usize, "second") };
    html! {
        b { "“" (shown(&check.name)) "” has to succeed before something lands" }
        code { (check.run.split('\n').map(command).collect::<Vec<_>>().join("\n")) }
        small { "It may take " (time) "." }
        @if !check.paths.is_empty() { small { "Only if something changes in:" } @for path in &check.paths { code { (command(path)) } } }
        @if let Some(measure) = &check.measure {
            small { "The last number it prints must not get worse. The goal is " (measure.goal) " " (shown(&measure.unit)) ", or " @if measure.more { "more" } @else { "less" } "." }
        }
    }
}

fn mirror(mirror: &Remote) -> Html {
    let place = without_password(&mirror.remote);
    html! {
        b { "All that lands goes to another place as well, and what people push there comes in" }
        code { (command(&place)) }
        small { "Its branch is " (command(&mirror.branch)) "." }
        @if place != mirror.remote { small { "The address has a password, or a name, that isn’t shown." } }
        @if let Some(person) = &mirror.person { small { "There it all comes from " (shown(person)) "." } }
    }
}

/// Only what is in front of the host goes. In "https://a.example/@b.example" nothing is, and it leads to a.example.
fn without_password(address: &str) -> String {
    let Some((kind, rest)) = address.split_once("://") else { return address.into() };
    let host = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let begin = rest[..host].rfind('@').map_or(0, |at| at + 1);
    format!("{kind}://{}", &rest[begin..])
}

/// A name, with everything in it that one wouldn't see.
fn shown(text: &str) -> String {
    let plain = |c: char| if "\"'\\".contains(c) { c.to_string() } else { c.escape_debug().to_string() };
    paths::shown(text).chars().map(plain).collect()
}
