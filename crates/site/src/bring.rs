//! A project comes over from GitHub, on the website. On a hub at home the page does all of it, by starting this same
//! program as `knujia init <link>` would, and shows how far that is. Nothing here knows how it works.

use crate::coming::{page as door, waiting};
use crate::marks::mark;
use crate::page::Page;
use knujia_core::reply::short;
use knujia_core::{Result, err};
use maud::{Html, html};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// As the program counts them.
const STEPS: [&str; 4] = ["Get it from GitHub", "Bring in its history and tell your agents", "Prove that nothing is missing", "Make tasks of what is open there"];

/// One at a time is enough for one person, and it goes on when nobody looks.
#[derive(Default)]
pub struct Moves(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    now: Option<Move>,
    /// Counts them, so that one that was given up changes nothing any more.
    number: u64,
    /// The person's own projects on GitHub. `None` as long as nobody has asked.
    mine: Option<Mine>,
}

enum Mine {
    Asked,
    Are(Vec<String>),
}

struct Move {
    link: String,
    /// The person has said yes.
    yes: bool,
    state: State,
}

enum State {
    At(usize),
    /// What would happen.
    Plan(Vec<String>),
    Done(Value),
    Failed(String, Vec<String>),
}

impl Moves {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn look(self: &Arc<Self>, link: &str) -> Result<()> {
        let link = link.trim();
        if link.is_empty() || link.len() > 1000 || link.starts_with('-') {
            return Err(err!("bad_link", "That isn’t the link of a project. It looks like this: github.com/owner/project"));
        }
        self.begin(link.into(), false)
    }

    pub fn bring(self: &Arc<Self>) -> Result<()> {
        let link = match &self.inner().now {
            Some(Move { link, state: State::Plan(_), .. }) => link.clone(),
            Some(Move { link, state: State::Failed(..), yes: true }) => link.clone(),
            _ => return Err(err!("not_now", "Look at it once more first.").status(409)),
        };
        self.begin(link, true)
    }

    /// What has the yes already goes on, and comes to its end.
    pub fn leave(&self) {
        let mut inner = self.inner();
        if !matches!(inner.now, Some(Move { yes: true, state: State::At(_), .. })) {
            inner.now = None;
            inner.number += 1;
        }
    }

    fn begin(self: &Arc<Self>, link: String, yes: bool) -> Result<()> {
        let number = {
            let mut inner = self.inner();
            if matches!(inner.now, Some(Move { yes: true, state: State::At(_), .. })) {
                return Err(err!("busy", "Another one is on its way. It takes a moment.").status(409));
            }
            inner.number += 1;
            inner.now = Some(Move { link: link.clone(), yes, state: State::At(0) });
            inner.number
        };
        let this = self.clone();
        std::thread::spawn(move || {
            let words = [&["__bring", &link][..], if yes { &["--yes"] } else { &[] }].concat();
            let set = |state| {
                let mut inner = this.inner();
                if inner.number == number && let Some(now) = &mut inner.now {
                    now.state = state;
                }
            };
            let mut end = State::Failed("It stopped in the middle. Nothing is lost: do it again, and it goes on.".into(), vec![]);
            ours(&words, |said| {
                if let Some(step) = said["step"].as_u64() {
                    set(State::At(step as usize));
                } else if !said["error"].is_null() {
                    end = State::Failed(text(&said["error"]["message"]), list(&said["error"]["next"]));
                } else if said["reply"]["project"].is_string() {
                    end = State::Done(said["reply"].clone());
                } else if let Some(plan) = said["reply"].as_object() {
                    end = State::Plan(plan.iter().filter(|(key, _)| *key != "next").map(|(_, line)| text(line)).collect());
                }
            });
            set(end);
        });
        Ok(())
    }

    /// Asks once. It takes a second, so the page comes without it first.
    fn ask_for_mine(self: &Arc<Self>) {
        if self.inner().mine.is_some() {
            return;
        }
        self.inner().mine = Some(Mine::Asked);
        let this = self.clone();
        std::thread::spawn(move || {
            let mut mine = vec![];
            ours(&["__mine"], |said| mine = list(&said));
            this.inner().mine = Some(Mine::Are(mine));
        });
    }
}

fn text(value: &Value) -> String {
    short(value.as_str().unwrap_or_default(), 2000)
}

fn list(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().map(text).collect()
}

/// Starts this program once more, and gives each line that it says.
fn ours(words: &[&str], mut each: impl FnMut(Value)) {
    let Ok(program) = std::env::current_exe() else { return };
    let Ok(mut child) = Command::new(program).args(words).env("KNUJIA_STEPS", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
    for line in child.stdout.take().into_iter().flat_map(|out| BufReader::new(out).lines()).map_while(std::result::Result::ok) {
        if let Ok(said) = serde_json::from_str(&line) {
            each(said);
        }
    }
    _ = child.wait();
}

/// `link` is what somebody came with. It only stands in the field.
pub fn page(moves: &Arc<Moves>, who: &str, link: &str) -> Page {
    if moves.inner().now.is_none() {
        moves.ask_for_mine();
    }
    let inner = moves.inner();
    let (figure, content) = match &inner.now {
        None => (waiting(), first(inner.mine.as_ref(), if is_plain(link) { link } else { "" })),
        Some(Move { link, yes, state }) => match state {
            State::At(at) => (mark(0, "reading", "huge", None), on_its_way(link, *yes, *at)),
            State::Plan(lines) => (waiting(), plan(link, lines)),
            State::Done(reply) => (mark(0, "shipped", "huge", None), done(reply, who)),
            State::Failed(message, next) => (mark(0, "stuck", "huge", None), failed(link, *yes, message, next)),
        },
    };
    let is_moving = matches!(&inner.now, Some(Move { state: State::At(_), .. }));
    let whole = html! { div id="move" data-moves[is_moving] { (figure) (content) } };
    door("Bring one from GitHub", &html! {}, &whole)
}

fn field(link: &str) -> Html {
    html! { input id="link" name="link" value=(link) placeholder="github.com/owner/project" autocomplete="off" autocapitalize="none" autocorrect="off" spellcheck="false" maxlength="1000" required autofocus; }
}

fn first(mine: Option<&Mine>, link: &str) -> Html {
    html! {
        h1 { label for="link" { "Which project on GitHub?" } }
        form method="post" action="/new/github" { (field(link)) button class="primary" { "Look at it" } }
        p class="lead" { "Nothing happens before you say yes, and GitHub keeps everything." }
        @match mine {
            Some(Mine::Are(all)) if all.is_empty() => {}
            Some(Mine::Are(all)) => {
                ul id="mine" class="ways" { @for name in all { li { b { (name) } form method="post" action="/new/github" { input type="hidden" name="link" value={ "github.com/" (name) }; button class="quiet-link" { "Look at it" span class="unseen" { ": " (name) } } } } } }
            }
            _ => ul id="mine" class="ways" data-moves {}
        }
    }
}

/// `github.com/pat/shop` is "pat/shop" for people.
fn name(link: &str) -> &str {
    let rest = link.split_once("://").map_or(link, |(_, rest)| rest).trim_end_matches('/');
    rest.strip_prefix("github.com/").unwrap_or(rest)
}

fn on_its_way(link: &str, yes: bool, at: usize) -> Html {
    html! {
        h1 { @if yes { (name(link)) " is coming over." } @else { "Looking at " (name(link)) "." } }
        @if yes {
            ul class="ways" role="status" {
                @for (n, step) in STEPS.iter().enumerate() { li { b { (step) } small { @if n < at { "Done" } @else if n == at { "Now" } } } }
            }
        } @else { p class="lead" role="status" { "A large one takes a minute." } }
    }
}

fn plan(link: &str, lines: &[String]) -> Html {
    html! {
        h1 { "Bring " (name(link)) " over?" }
        @for line in lines { p class="lead" { (line) } }
        form method="post" action="/new/github/yes" { button class="primary" { "Bring it over" } }
        form method="post" action="/new/github/no" { button class="quiet-link" { "Not now" } }
    }
}

fn done(reply: &Value, who: &str) -> Html {
    let project = text(&reply["project"]);
    let address = if project.contains('/') { format!("/{project}") } else { format!("/{who}/{project}") };
    html! {
        h1 { (project) " is here." }
        @for key in ["proof", "tasks", "stays_there", "tests"] { @if let Some(line) = reply[key].as_str() { p class="lead" { (line) } } }
        @if let Some(folder) = reply["folder"].as_str() { p class="lead" { "It is in " (folder) ". Talk to your agents there, as always." } }
        a class="primary" href=(address) { "Open it" }
        form method="post" action="/new/github/no" { button class="quiet-link" { "Bring another one" } }
    }
}

fn failed(link: &str, yes: bool, message: &str, next: &[String]) -> Html {
    html! {
        h1 { "That didn’t work." }
        p class="lead" { (message) }
        @for line in next { p class="lead" { (line) } }
        @if yes { form method="post" action="/new/github/yes" { button class="primary" { "Go on" } } } @else { form method="post" action="/new/github" { (field(link)) button class="primary" { "Try it again" } } }
        form method="post" action="/new/github/no" { button class="quiet-link" { "Not now" } }
    }
}

/// Nothing in it means anything else in a terminal or in an address.
pub fn is_plain(link: &str) -> bool {
    link.len() < 300 && link.contains('/') && !link.starts_with('-') && link.bytes().all(|c| c.is_ascii_alphanumeric() || b"/:.-_@".contains(&c))
}

/// On a hub for others the person's own computer brings it: this hub talks to nobody.
pub fn line(origin: &str, link: &str) -> Page {
    let link = link.trim();
    door("Bring one from GitHub", &waiting(), &html! {
        @if is_plain(link) {
            h1 { "Your computer brings it over." }
            p class="lead" { "Type this there, in the folder where your projects are, or give it to your agent. It says first what will happen." }
            p class="line" { code { "~/.knujia/bin/knujia init " (link) " --hub " (origin) } }
            button class="primary" data-copy { "Copy" }
            p { a href="/in" { "Connect a computer first" } }
        } @else {
            h1 { label for="link" { "Which project on GitHub?" } }
            form method="get" action="/new/github" { (field("")) button class="primary" { "Go on" } }
        }
    })
}
