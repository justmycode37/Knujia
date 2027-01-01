//! People's marks: a letter on a shape that no agent has, in a colour of their own. So everybody sees at once
//! who is a person. The letters are drawn with the pen of the agents' eyes, one line with round ends.

use crate::marks::{self, COLOURS, mark};
use knujia_hub::view::Face;
use maud::{Html, html};

/// Somebody, and what they are doing.
pub fn look(who: &Face, class: &str, label: Option<&str>) -> Html {
    face(&who.name, who.n, who.mood.word(), class, label)
}

/// Whoever it is: `n` says which character an agent has, and a person has none.
pub fn face(name: &str, n: Option<u32>, state: &str, class: &str, label: Option<&str>) -> Html {
    match n {
        Some(n) => mark(n, state, class, label),
        None => me(name, class, label),
    }
}

/// `class` can be a size. Without a `label` screen readers skip it.
pub fn me(name: &str, class: &str, label: Option<&str>) -> Html {
    let first = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    let plain = ACCENTS.iter().find(|(with, _)| !first.is_empty() && with.contains(&first)).map_or(&*first, |(_, plain)| plain);
    let line = LETTERS.iter().find(|(letter, _)| *letter == plain);
    let (body, ink) = colour(name);
    html! {
        i class={ "me" @if !class.is_empty() { " " (class) } } style={ "--agent:" (body) ";--agent-eye:" (ink) } role=[label.map(|_| "img")] aria-label=[label] aria-hidden=[label.is_none().then_some("true")] {
            svg viewBox="0 0 24 24" {
                path d=(CURVE) {}
                @if let Some((_, line)) = line { path class="letter" d=(line) transform="translate(12 12)scale(.92)" stroke-width="2.6" {} }
                @else { text x="12" y="12" dy=".35em" { (first) } }
            }
        }
    }
}

/// A place that nobody has yet.
pub fn nobody() -> Html {
    html! { i class="me nobody" aria-hidden="true" { svg viewBox="0 0 24 24" { path d=(CURVE) {} path class="letter" d="M12 7.8V16.2M7.8 12H16.2" stroke-width="2" {} } } }
}

/// The colour of what somebody made.
pub fn thread(name: &str, n: Option<u32>) -> &'static str {
    n.map_or_else(|| colour(name).0, marks::colour)
}

/// It comes from the name alone, so somebody has the same one in every project and on every hub.
/// Nobody is blue: a blue square with a letter on it looks like something to press.
fn colour(name: &str) -> (&'static str, &'static str) {
    let sum = name.to_lowercase().bytes().fold(0u32, |sum, c| sum.wrapping_mul(31).wrapping_add(c.into()));
    COLOURS[(BLUE + 1 + sum as usize % (COLOURS.len() - 1)) % COLOURS.len()]
}

const BLUE: usize = 7;

const CURVE: &str = "M12 1.8C19.04 1.8 22.2 4.96 22.2 12C22.2 19.04 19.04 22.2 12 22.2C4.96 22.2 1.8 19.04 1.8 12C1.8 4.96 4.96 1.8 12 1.8Z";

const ACCENTS: [(&str, &str); 8] = [("ÀÁÂÃÄÅĀĂĄÆ", "A"), ("ÇĆČ", "C"), ("ÈÉÊËĒĖĘĚ", "E"), ("ÌÍÎÏĪİ", "I"), ("ÑŃŇ", "N"), ("ÒÓÔÕÖØŌŐŒ", "O"), ("ŚŠŞȘ", "S"), ("ÙÚÛÜŪŮŰ", "U")];

/// Around (0, 0), 9 high.
const LETTERS: [(&str, &str); 36] = [
    ("A", "M-3.6 4.5L0 -4.5L3.6 4.5M-2.4 1.6H2.4"),
    ("B", "M-2.8 -.4H.2A2.05 2.05 0 0 0 .2 -4.5H-2.8V4.5H.6A2.45 2.45 0 0 0 .6 -.4"),
    ("C", "M3.7 -2.7A4.5 4.5 0 1 0 3.7 2.7"),
    ("D", "M-3.4 -4.5V4.5H-1A4.5 4.5 0 0 0 -1 -4.5Z"),
    ("E", "M2.7 -4.5H-2.5V4.5H2.7M-2.5 0H1.9"),
    ("F", "M2.8 -4.5H-2.4V4.5M-2.4 .2H1.8"),
    ("G", "M3.4 -2.9A4.5 4.5 0 1 0 4.4 .5H1"),
    ("H", "M-3.3 -4.5V4.5M3.3 -4.5V4.5M-3.3 0H3.3"),
    ("I", "M0 -4.5V4.5"),
    ("J", "M2.4 -4.5V1.8A2.7 2.7 0 0 1 -2.9 2.3"),
    ("K", "M-2.9 -4.5V4.5M3.1 -4.5L-1.8 0L3.1 4.5"),
    ("L", "M-2.3 -4.5V4.5H2.7"),
    ("M", "M-4 4.5V-4.5L0 1.2L4 -4.5V4.5"),
    ("N", "M-3.3 4.5V-4.5L3.3 4.5V-4.5"),
    ("O", "M0 -4.5A4.5 4.5 0 1 0 0 4.5A4.5 4.5 0 1 0 0 -4.5Z"),
    ("P", "M-2.6 4.5V-4.5H.4A2.75 2.75 0 0 1 .4 1H-2.6"),
    ("Q", "M0 -4.5A4.5 4.5 0 1 0 0 4.5A4.5 4.5 0 1 0 0 -4.5ZM1.5 1.5L4.2 4.4"),
    ("R", "M-2.7 4.5V-4.5H.4A2.6 2.6 0 0 1 .4 .7H-2.7M.2 .7L3 4.5"),
    ("S", "M2.9 -2.8C2.4 -3.9 1.4 -4.5 0 -4.5C-1.8 -4.5 -2.9 -3.6 -2.9 -2.3C-2.9 -.8 -1.5 -.3 0 0C1.7 .3 3.1 .9 3.1 2.3C3.1 3.7 1.8 4.5 0 4.5C-1.5 4.5 -2.7 3.8 -3.1 2.6"),
    ("T", "M-3.5 -4.5H3.5M0 -4.5V4.5"),
    ("U", "M-3.3 -4.5V1.2A3.3 3.3 0 0 0 3.3 1.2V-4.5"),
    ("V", "M-3.7 -4.5L0 4.5L3.7 -4.5"),
    ("W", "M-5 -4.5L-2.5 4.5L0 -2.6L2.5 4.5L5 -4.5"),
    ("X", "M-3.2 -4.5L3.2 4.5M3.2 -4.5L-3.2 4.5"),
    ("Y", "M-3.5 -4.5L0 .3L3.5 -4.5M0 .3V4.5"),
    ("Z", "M-3 -4.5H3L-3 4.5H3"),
    ("0", "M0 -4.5C2.2 -4.5 3.2 -2.6 3.2 0S2.2 4.5 0 4.5S-3.2 2.6 -3.2 0S-2.2 -4.5 0 -4.5Z"),
    ("1", "M-1.8 -2.9L.7 -4.5V4.5"),
    ("2", "M-2.9 -2.3C-2.7 -3.7 -1.5 -4.5 0 -4.5C1.8 -4.5 3 -3.5 3 -2C3 -.4 1.5 .6 -.2 2C-1.4 3 -2.5 3.9 -3 4.5H3.1"),
    ("3", "M-2.8 -3.1C-2.2 -4 -1.2 -4.5 0 -4.5C1.7 -4.5 2.8 -3.6 2.8 -2.3C2.8 -.9 1.6 -.2 -.3 -.2C1.9 -.2 3.1 .8 3.1 2.2C3.1 3.6 1.8 4.5 0 4.5C-1.4 4.5 -2.6 3.9 -3.1 2.8"),
    ("4", "M1.4 4.5V-4.5L-3.5 1.9H3.5"),
    ("5", "M2.7 -4.5H-2.1L-2.6 -.5C-1.9 -1.1 -1 -1.4 0 -1.4C1.9 -1.4 3.1 -.2 3.1 1.5C3.1 3.3 1.8 4.5 0 4.5C-1.4 4.5 -2.6 3.9 -3.1 2.8"),
    ("6", "M2.3 -3.7C1.7 -4.2 1 -4.5 .2 -4.5C-1.9 -4.5 -3.1 -2.6 -3.1 .8C-3.1 3.2 -1.9 4.5 0 4.5C1.8 4.5 3.1 3.3 3.1 1.6C3.1 -.1 1.9 -1.2 .2 -1.2C-1.3 -1.2 -2.6 -.4 -3 1"),
    ("7", "M-3.1 -4.5H3.1L-.8 4.5"),
    ("8", "M0 -.3C-1.7 -.3 -2.7 -1.2 -2.7 -2.4S-1.6 -4.5 0 -4.5S2.7 -3.6 2.7 -2.4S1.7 -.3 0 -.3C-2 -.3 -3.2 .7 -3.2 2.1S-1.9 4.5 0 4.5S3.2 3.5 3.2 2.1S2 -.3 0 -.3Z"),
    ("9", "M-2.3 3.7C-1.7 4.2 -1 4.5 -.2 4.5C1.9 4.5 3.1 2.6 3.1 -.8C3.1 -3.2 1.9 -4.5 0 -4.5C-1.8 -4.5 -3.1 -3.3 -3.1 -1.6C-3.1 .1 -1.9 1.2 -.2 1.2C1.3 1.2 2.6 .4 3 -1"),
];
