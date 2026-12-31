//! The frame around every page, and what several of them have in common.

use crate::assets::asset;
use crate::marks::mark;
use knujia_core::Hash;
use knujia_hub::view::{Question, Said, clock};
use maud::{DOCTYPE, Html, html};

/// A page, before it is put into its frame.
pub struct Page {
    pub title: String,
    /// The layout: wide, room or trying.
    pub class: &'static str,
    /// The names of its own CSS and scripts.
    pub own: &'static [&'static str],
    /// What can change while somebody looks at it, by name. Each is replaced on its own.
    pub parts: Vec<(&'static str, Html)>,
    pub composer: Option<Composer>,
}

/// The one place to write. Whatever is written here gets an answer.
pub struct Composer {
    pub hint: &'static str,
    /// Who hears it: an agent, a wish, or nothing for whoever is free first.
    pub to: String,
    /// The outcome that it is about. Its maker hears it.
    pub about: String,
}

/// Where in a project a page is.
pub struct At<'a> {
    pub project: &'a str,
    /// "", "goals", "team", or nothing for a page that has no bar.
    pub place: Option<&'a str>,
    /// Where changes come from.
    pub live: Option<String>,
}

pub fn frame(page: &Page, at: &At) -> Html {
    let own = |kind: &str| page.own.iter().filter_map(|name| asset(&format!("{name}.{kind}"))).collect::<Vec<_>>();
    let base = format!("/p/{}", at.project);
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                title { (page.title) }
                link rel="icon" href="/favicon.svg";
                link rel="apple-touch-icon" href="/icon.png";
                @for file in ["style.css", "marks.css"].iter().filter_map(|name| asset(name)).chain(own("css")) { link rel="stylesheet" href=(file); }
                @for file in ["marks.js", "site.js"].iter().filter_map(|name| asset(name)).chain(own("js")) { script src=(file) defer {} }
            }
            body data-live=[&at.live] {
                a class="skip" href="#main" { "Skip to the page" }
                @if !at.project.is_empty() && page.class != "trying" { a class="home" href="/" { (at.project) } }
                @if let Some(place) = at.place {
                    header class="top" {
                        nav class="glass places" aria-label="Places" {
                            @for (to, word) in [("", "Today"), ("goals", "Goals"), ("team", "Team")] {
                                a href={ (base) @if !to.is_empty() { "/" (to) } } aria-current=[(place == to).then_some("page")] { (word) }
                            }
                        }
                    }
                }
                main id="main" class=(page.class) {
                    @for (name, html) in &page.parts { (part(name, html)) }
                    @if let Some(c) = &page.composer { (composer(&base, c)) }
                    noscript { p class="silent" { "To say something here, turn on JavaScript in your browser." } }
                }
            }
        }
    }
}

/// A part of a page that can be replaced. Its version tells whether it has to be.
pub fn part(name: &str, html: &Html) -> Html {
    html! { div class="part" id=(name) data-v=(&version(html)) { (html) } }
}

pub fn version(html: &Html) -> String {
    Hash::of(html.clone().into_string().as_bytes()).to_string()[..12].into()
}

/// Icons: one family, 24 grid, round ends.
pub fn icon(name: &str) -> Html {
    let path = match name {
        "send" => "M12 19V5M6 11l6-6 6 6",
        "point" => "m5 5 5.5 14 2.2-6.3L19 10.5Z",
        _ => "m7 7 10 10M17 7 7 17",
    };
    html! { svg class="i" viewBox="0 0 24 24" aria-hidden="true" { path d=(path) {} } }
}

pub fn send(label: &str) -> Html {
    html! { button class="primary round" aria-label=(label) { (icon("send")) } }
}

fn composer(base: &str, c: &Composer) -> Html {
    html! {
        form class="composer" method="post" action={ (base) "/say" } {
            div class="shell" {
                input type="hidden" name="to" value=(c.to);
                input type="hidden" name="about" value=(c.about);
                textarea id="say" rows="1" name="text" required aria-label=(c.hint) placeholder=(c.hint) {}
                (send("Send"))
            }
        }
    }
}

/// A question to the person: what follows from each answer, and what happens if nobody answers. The
/// answers stay, so another one can still be pressed.
pub fn ask(base: &str, q: &Question) -> Html {
    html! {
        form class="ask" method="post" action={ (base) "/say" } data-key={ "ask" (version(&html! { (q.text) })) } {
            input type="hidden" name="to" value=(q.id);
            (mark(q.who.n, if q.answer.is_some() { "landed" } else { "waiting" }, "large", None))
            div {
                h2 { (q.text) }
                div class="options" {
                    @for (answer, follows) in &q.options {
                        button class="option" name="text" value=(answer) aria-pressed=[q.answer.as_ref().map(|a| if a == answer { "true" } else { "false" })] { b { (answer) } @if !follows.is_empty() { span { (follows) } } }
                    }
                }
                @match &q.answer {
                    None => p class="silent" { "If you don’t answer by " (time(q.until)) ", it’s “" (q.options[0].0) "”." },
                    Some(own) if q.options.iter().all(|(answer, _)| answer != own) => p class="silent" { "You said: “" (own) "”" },
                    Some(_) => {}
                }
            }
        }
    }
}

pub fn time(at: i64) -> String {
    let (hour, minute) = clock(at);
    format!("{hour}:{minute:02}")
}

/// What was said, by the person and to them.
pub fn feed(said: &[Said], quiet_about: bool) -> Html {
    html! {
        @if !said.is_empty() {
            section class="feed" id="said" aria-live="polite" aria-label="What you said" {
                @for (i, s) in said.iter().enumerate() {
                    // Whoever goes on talking doesn't come again.
                    @let goes_on = i > 0 && said[i - 1].who.as_ref().map(|w| &w.name) == s.who.as_ref().map(|w| &w.name);
                    @match &s.who {
                        None => article class="mine" { div { @if !quiet_about && !s.about.is_empty() { p class="of" { (s.about) } } p class="bubble" { (s.text) } } },
                        Some(who) => article class="say" { @if !goes_on { (mark(who.n, "writing", "", None)) } div { @if !goes_on { p class="who" { b class="name" { (who.name) } } } @if !s.answers.is_empty() { p class="you" { "You said: “" (s.answers) "”" } } p class="words" { (s.text) } } },
                    }
                }
            }
        }
    }
}

/// Something by itself, a character for example: large, and what there is to say about it.
pub fn alone(figure: &Html, title: &Html, lead: &str, thing: &Html) -> Html {
    html! { section class="quiet" { (figure) (title) @if !lead.is_empty() { p class="lead" { (lead) } } (thing) } }
}

/// "Three", for the beginning of a sentence.
pub fn count(n: usize) -> String {
    const WORDS: [&str; 13] = ["No", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Eleven", "Twelve"];
    WORDS.get(n).map_or_else(|| crate::stairs::number(n as f64), |word| word.to_string())
}
