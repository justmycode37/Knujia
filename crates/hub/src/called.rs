//! What agents are called. Each has one name for as long as there is the project, a thing to eat: short, and
//! nobody mixes two of them up. Next to it others read what it is and what it is on right now, so
//! nothing of that has to be in the name: Basil (opus_fix_trunk).

use crate::mirror::ORIGIN;
use crate::project::View;
use crate::rows::{Agent, Workspace};
use crate::{talk, team, work};
use knujia_core::Result;
use knujia_core::reply::short;
use serde_json::{Map, Value};

/// The names in one line have the 14 colours of the site, in the order of its `marks.rs`: a plum is purple and
/// a caper green. Kiwi is who answers on Home, so nobody here is called that any more. The shortest that everybody knows are in the first ones.
const FOOD: [&str; 9 * COLOURS] = [
    "Chili", "Fig", "Nacho", "Caper", "Mochi", "Papaya", "Tuna", "Acai", "Ube", "Dill", "Waffle", "Garlic", "Lime", "Beet",
    "Crab", "Plum", "Honey", "Basil", "Jelly", "Mango", "Nori", "Sloe", "Onion", "Endive", "Taco", "Feta", "Leek", "Ragu",
    "Goji", "Grape", "Lemon", "Kale", "Taffy", "Tikka", "Eel", "Haskap", "Boba", "Melon", "Miso", "Brie", "Chive", "Sumac",
    "Salsa", "Raisin", "Yuzu", "Okra", "Gummy", "Carrot", "Maki", "Borage", "Turnip", "Cress", "Flan", "Kefir", "Sprout", "Rhubarb",
    "Radish", "Cassis", "Gouda", "Pear", "Lychee", "Masala", "Sushi", "Aronia", "Pitaya", "Fennel", "Peach", "Yogurt", "Lentil", "Lingon",
    "Tomato", "Damson", "Maize", "Pesto", "Gelato", "Paella", "Trout", "Stilton", "Jamun", "Raita", "Gyoza", "Nougat", "Dolma", "Harissa",
    "Kimchi", "Mulberry", "Butter", "Matcha", "Pomelo", "Pumpkin", "Oyster", "Curacao", "Borscht", "Pandan", "Toffee", "Halva", "Avocado", "Rosehip",
    "Shrimp", "Eggplant", "Banana", "Wasabi", "Bonbon", "Cheddar", "Mussel", "Blueberry", "Shallot", "Lettuce", "Hummus", "Daikon", "Edamame", "Cranberry",
    "Paprika", "Kalamata", "Omelet", "Spinach", "Macaron", "Satsuma", "Herring", "Bilberry", "Hibiscus", "Cabbage", "Churro", "Lokum", "Jalapeno", "Raspberry",
];
const COLOURS: usize = 14;

/// What the agent is called that joins after `n` others. If somebody has that name, it is another one of the same colour.
pub fn new_name(n: usize, is_free: impl Fn(&str) -> Result<bool>) -> Result<String> {
    let mut tried = 0;
    loop {
        let name = FOOD[(n + tried) % FOOD.len()];
        let name = if tried < FOOD.len() { name.into() } else { format!("{name}-{}", tried / FOOD.len() + 1) };
        if is_free(&name)? {
            return Ok(name);
        }
        tried += COLOURS;
    }
}

/// What it runs on, if that is known: opus.
fn kind(agent: &Agent) -> Option<String> {
    nickname(&agent.model).or_else(|| nickname(&agent.program))
}

/// What people call a model: "claude-opus-5-6" is opus, "gpt-6.3-astra" is astra.
fn nickname(model: &str) -> Option<String> {
    let makers = ["anthropic", "claude", "google", "gemini", "openai", "gpt", "models"];
    let model = model.to_lowercase();
    // Anybody can say that they run on "your", take a task that is called "Person", and be Basil (your_person).
    let is_one = |w: &&str| w.starts_with(|c: char| c.is_ascii_alphabetic()) && !w[1..].bytes().all(|c| c.is_ascii_digit()) && !says_nothing(w);
    let words = || model.split(|c: char| !c.is_ascii_alphanumeric()).filter(is_one);
    let word = words().find(|w| !makers.contains(w)).or_else(|| words().next_back())?;
    team::good_name(word).ok().map(String::from)
}

/// Basil (opus), for where it stands anyway what it is on, and Basil (opus, ben's) where several people have agents.
pub fn with_kind(view: &View, name: &str) -> Result<String> {
    Ok(with(name, view.agent(name)?.as_ref().and_then(kind).into_iter().chain(whose(view, name)?)))
}

/// Basil, and Basil (ben's) where several people have agents.
pub fn by(view: &View, name: &str) -> Result<String> {
    Ok(with(name, whose(view, name)?))
}

/// Who made a change or a submission: `by Basil (ben's)`. `detail` is what is known about it.
pub fn author(view: &View, name: &str, detail: &Map<String, Value>) -> Result<String> {
    from_git(name, detail).map_or_else(|| Ok(format!("by {}", by(view, name)?)), Ok)
}

/// Anybody can write any name into a commit, also "ann (pat's)". So it is quoted and says nothing else.
pub fn from_git(name: &str, detail: &Map<String, Value>) -> Option<String> {
    detail.contains_key(ORIGIN).then(|| {
        // Some of these turn around what stands behind them.
        let is_plain = |c: &char| !c.is_control() && !"()[]{}<>\"“”„«»\u{200e}\u{200f}\u{2028}\u{2029}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}".contains(*c);
        format!("from Git, by \"{}\"", short(name.chars().filter(is_plain).collect::<String>().trim(), 80))
    })
}

/// Whoever made it, if it is somebody here. Nobody who is only named in a commit is.
pub fn maker(view: &View, name: &str, detail: &Map<String, Value>) -> Result<Option<Agent>> {
    if detail.contains_key(ORIGIN) { Ok(None) } else { view.agent(name) }
}

/// The person whose agent made it, or who made it themselves, if that was written down.
pub fn person_behind(view: &View, name: &str, detail: &Map<String, Value>) -> Result<Option<String>> {
    Ok(maker(view, name, detail)?.map(|agent| agent.owner).filter(|owner| !owner.is_empty()))
}

fn whose(view: &View, name: &str) -> Result<Option<String>> {
    Ok(if talk::has_strangers(view)? { talk::owner(view, name)?.map(|owner| format!("{owner}'s")) } else { None })
}

fn with(name: &str, known: impl IntoIterator<Item = String>) -> String {
    let known: Vec<String> = known.into_iter().collect();
    if known.is_empty() { name.into() } else { format!("{name} ({})", known.join(", ")) }
}

/// What it is and what it is on, in one word that finds it too: opus_fix_trunk. When its work changes, so does this.
pub fn id(view: &View, agent: &Agent) -> Result<Option<String>> {
    let Some(kind) = kind(agent) else { return Ok(None) };
    let on = match work::current(view, &agent.name)? {
        Some(Workspace { review: Some(id), .. }) => format!("reviews {id}"),
        Some(Workspace { task: Some(id), .. }) => view.task(id)?.title,
        _ => String::new(),
    };
    Ok(Some(gist(&on).fold(kind, |id, word| id + "_" + &word)))
}

/// Who is here and has this id, if it is only one.
pub fn by_id(view: &View, id: &str) -> Result<Option<Agent>> {
    // Nearly every word that somebody looks for is none, and that shows without looking at anybody's work.
    let Some((first, _)) = id.split_once('_') else { return Ok(None) };
    let is_like_it = |agent: &Agent| kind(agent).is_some_and(|kind| kind.eq_ignore_ascii_case(first)) && view.project.is_here(&agent.name);
    let mut found = vec![];
    for agent in view.all::<Agent>("WHERE NOT person", ())?.into_iter().filter(is_like_it) {
        if self::id(view, &agent)?.is_some_and(|own| own.eq_ignore_ascii_case(id)) {
            found.push(agent);
        }
    }
    Ok(found.pop().filter(|_| found.is_empty()))
}

/// Words that are in every other title.
fn says_nothing(word: &str) -> bool {
    " a all also an and any are as at be been but by can do does each every for from had has have how i if in into is it its my of on one only or our own she so some than that the their them then there these they this those to too was we were what when where which who whose why will with you your ".contains(&format!(" {word} "))
}

/// The first three words of a title that say something. What nobody can type after an @ is left out.
fn gist(title: &str) -> impl Iterator<Item = String> {
    let words = title.split(|c: char| !c.is_alphanumeric() && !"'’".contains(c)).map(|word| word.trim_end_matches("'s").trim_end_matches("’s").replace(['\'', '’'], "").to_lowercase());
    words.filter(|word| (1..=20).contains(&word.len()) && word.is_ascii() && !says_nothing(word)).take(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn everybody_gets_another_name() {
        let mut taken = HashSet::from(["fig".to_string()]);
        for n in 0..1000 {
            let name = new_name(n, |name| Ok(!taken.contains(&name.to_lowercase()))).unwrap();
            assert!(team::good_name(&name).is_ok() && taken.insert(name.to_lowercase()), "{n}: {name}");
        }
    }

    #[test]
    fn a_name_that_is_taken_leaves_another_of_its_colour() {
        let name = |n, taken: &[&str]| new_name(n, |name| Ok(!taken.contains(&name))).unwrap();
        assert_eq!([name(0, &[]), name(3, &[]), name(3 + COLOURS, &[]), name(3 + FOOD.len(), &["Caper"])], ["Chili", "Caper", "Basil", "Basil"]);
        assert_eq!([name(3, &["Caper"]), name(3 + 8 * COLOURS, &["Spinach"])], ["Basil", "Caper"]);
        let green: Vec<&str> = FOOD.iter().skip(3).step_by(COLOURS).copied().collect();
        assert_eq!(name(3, &green), "Caper-2");
    }

    #[test]
    fn models_have_nicknames() {
        for (model, name) in [
            ("claude-opus-5-6", "opus"), ("anthropic/claude-haiku-5-5-20251001", "haiku"), ("gpt-6.3-astra", "astra"), ("gemini-4-neon", "neon"),
            ("gpt-6", "gpt"), ("gemini 4", "gemini"), ("deepseek-v3", "deepseek"), ("Qwen3-Coder", "qwen3"), ("claude", "claude"),
        ] {
            assert_eq!(nickname(model).as_deref(), Some(name), "{model}");
        }
        for model in ["", "5.6", "ünï", "all", "your person"] {
            assert_eq!(nickname(model), None, "{model}");
        }
    }

    #[test]
    fn three_words_tell_what_a_title_is_about() {
        for (title, gist) in [
            ("Fix trunk", "fix_trunk"),
            ("Trunk fails the check \"test\"", "trunk_fails_check"),
            ("The site only shows what a hub has: projects, what landed", "site_shows_hub"),
            ("People's marks have a colour of their own, like the agents’", "people_marks_colour"),
            ("Search doesn't find “ünïcode”", "search_doesnt_find"),
            ("Die Übersicht lädt nicht", "die_nicht"),
            ("直す", ""),
            ("what is it?", ""),
            (&"x".repeat(5000), ""),
        ] {
            assert_eq!(self::gist(title).collect::<Vec<_>>().join("_"), gist, "{title}");
        }
    }
}
