//! The rules of a project: what people want of every agent in their own words, and below it what the hub itself sees to. On a
//! hub for others the second kind changes only here, and whoever agrees to a link has read all that they agree to: a check
//! is a command that runs on other people's computers.

use crate::page::{Page, home, many};
use crate::people::me;
use knujia_core::paths::{self, command};
use knujia_core::policy::{Check, Policy, Remote};
use knujia_hub::hub::mark;
use knujia_hub::people::{Place, Role};
use knujia_hub::rules::{MOST_LETTERS, Rule as Own};
use maud::{Html, html};
use serde::Serialize;

pub fn now(place: &Place, who: &str, own: &[Own], rules: &Policy) -> Page {
    let (base, is_owner) = (home(place), place.role == Role::Owner);
    let content = html! {
        article class="public rules" data-rules=[is_owner.then(|| format!("{base}/rules/ahead"))] {
            header { h1 { "The rules of " (place.name) } p class="lead" { "Every agent reads them before it begins something." } }
            section {
                form class="reply" method="post" action={ (base) "/rule" } {
                    input name="text" aria-label="A new rule" placeholder="Add a rule, such as: every change has a test" autocomplete="off" maxlength=(MOST_LETTERS) required;
                    button class="does" { "Add" }
                }
                @if !own.is_empty() {
                    ul { @for rule in own { li {
                        (me(&rule.by, "", Some(&rule.by)))
                        b { (rule.text) }
                        @if is_owner || rule.by == who {
                            form method="post" action={ (base) "/rule" } { input type="hidden" name="text" value=(rule.text); input type="hidden" name="gone" value="true"; (remove(&rule.text)) }
                        }
                    } } }
                }
            }
            section {
                h2 { "Before something lands" }
                @if is_owner { (enforced(&base, rules)) } @else { (list(&all(rules))) }
            }
        }
        p class="trouble" data-trouble role="alert" hidden {}
    };
    Page { title: format!("Rules · {}", place.name), class: "wide", own: &["public", "overview", "door"], parts: vec![("rules", content)], foot: None }
}

fn remove(what: &str) -> Html {
    html! { button class="quiet-link" { "Remove" span class="unseen" { ": " (what) } } }
}

/// What the hub sees to, for the one who can change it. Each button is a step of its own, for the rules as they are here.
fn enforced(base: &str, rules: &Policy) -> Html {
    html! {
        ul {
            @for one in &rules.checks { li {
                div { (check(one)) }
                form method="post" action={ (base) "/rules" } data-touch { input type="hidden" name="seen" value=(mark(rules)); input type="hidden" name="without" value=(one.name); (remove(&one.name)) }
            } }
            @if rules.checks.is_empty() { li { (no_checks()) } }
            li {
                div { (approvals(rules.approvals)) }
                form class="many" method="post" action={ (base) "/rules" } data-touch aria-label="How many other agents have to agree" {
                    input type="hidden" name="seen" value=(mark(rules));
                    @for n in 0..=2_u32.max(rules.approvals) { button name="set" value={ "{\"approvals\":" (n) "}" } aria-pressed=(if n == rules.approvals { "true" } else { "false" }) { (n) } }
                }
            }
            @if let Some(one) = &rules.mirror { li { div { (mirror(one)) } } }
        }
        form class="reply" method="post" action={ (base) "/rules" } data-touch {
            input type="hidden" name="seen" value=(mark(rules));
            input name="run" aria-label="A command that has to succeed" placeholder="Add a command that has to succeed, such as: cargo test" autocomplete="off" spellcheck="false" maxlength="1000" required;
            button class="does" { "Add" }
        }
    }
}

/// The checks with one more, which somebody has typed. It is called like its command, as far as a name can be that.
pub fn with(checks: &[Check], run: &str) -> Vec<Check> {
    let mut all = checks.to_vec();
    if all.iter().any(|check| check.run.trim() == run) {
        return all;
    }
    let mut name = String::new();
    // A name has at most 40 bytes, and the number needs some of them.
    for word in run.split(|c: char| !(c.is_alphanumeric() || "_.-".contains(c))).filter(|word| word.contains(char::is_alphanumeric) && word.len() <= 32) {
        if name.len() + word.len() >= 32 {
            break;
        }
        name = format!("{name} {word}").trim().into();
    }
    let name = if name.is_empty() { "check" } else { &name };
    let is_free = |name: &str| !checks.iter().any(|check| check.name == name);
    let name = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name} {n}"))).find(|name| is_free(name)).unwrap_or_default();
    all.push(Check::new(&name, run));
    all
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
            @for (title, rules) in [("From now on, before something lands", only(&new, &old)), ("Until now", only(&old, &new)), ("Stays", stays)] {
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
        all.push(rule(&"no checks", no_checks()));
    }
    all.push(rule(&rules.approvals, approvals(rules.approvals)));
    if let Some(one) = &rules.mirror {
        all.push(rule(one, mirror(one)));
    }
    all
}

fn no_checks() -> Html {
    html! { b { "No command has to succeed" } }
}

fn approvals(n: u32) -> Html {
    html! { b { @if n == 0 { "No other agent has to agree" } @else { (many(n as usize, "other agent")) " must agree" } } }
}

fn list(rules: &[Rule]) -> Html {
    html! { ul { @for rule in rules { li { (rule.1) } } } }
}

fn check(check: &Check) -> Html {
    let time = if check.timeout_s.is_multiple_of(60) { many(check.timeout_s as usize / 60, "minute") } else { many(check.timeout_s as usize, "second") };
    html! {
        b { "“" (shown(&check.name)) "” has to succeed" }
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
