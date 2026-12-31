//! Which models agents run on. Their programs tell it, or they do, and it can change at any time. So
//! an agent counts as every model that it has run on since the work in question began: naming another
//! one can only take rights away from it, never give it any.

use crate::crew;
use crate::hub::Caller;
use crate::project::{Tx, View};
use knujia_core::Result;
use knujia_core::time::{Millis, now};

/// What an agent has run on, as far as anybody has told.
#[derive(Default)]
pub struct Ran {
    pub on: Vec<String>,
    /// Tells agents apart that haven't named a model.
    program: String,
}

/// Keeps what an agent runs on now, if that is new.
pub fn note(tx: &Tx, who: &Caller) -> Result<()> {
    tx.run(
        "INSERT INTO models (agent, model, at) SELECT ?1, ?2, ?3
         WHERE ?2 <> '' AND ?2 IS NOT (SELECT model FROM models WHERE agent = ?1 ORDER BY id DESC LIMIT 1)",
        (&who.name, &who.model, now()),
    ).map(drop)
}

/// What an agent has run on since then, with what it was on at that time. Whoever could be brought in
/// has no name yet, and only the program as its model.
pub fn since(view: &View, who: &Caller, at: Millis) -> Result<Ran> {
    if who.name.is_empty() {
        return Ok(Ran { program: who.model.clone(), ..Ran::default() });
    }
    let on = view.column(
        "SELECT DISTINCT model FROM models WHERE agent = ?1
         AND id >= ifnull((SELECT max(id) FROM models WHERE agent = ?1 AND at < ?2), 0)",
        (&who.name, at),
    )?;
    Ok(Ran { on, program: crew::program_of(view, &who.name)? })
}

impl Ran {
    /// As if it had run on only one of its models, for each of them.
    pub fn each(&self) -> impl Iterator<Item = Ran> {
        self.on.iter().map(|one| Ran { on: vec![one.clone()], program: self.program.clone() })
    }

    /// Whether these are different models. `None` if nobody can tell.
    pub fn differs(&self, other: &Ran) -> Option<bool> {
        if !self.on.is_empty() && !other.on.is_empty() {
            return Some(!self.on.iter().any(|a| other.on.iter().any(|b| is_same(a, b))));
        }
        (!self.program.is_empty() && !other.program.is_empty()).then(|| self.program != other.program)
    }
}

/// One model has many names: "claude-opus-5-6[1m]" is what somebody else calls opus, and
/// "gemini-4-neon-high" is gemini-4-neon that thinks for longer. So they are the same if one name says
/// nothing but what the other says too, apart from numbers.
fn is_same(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mine, theirs) = (words(&a), words(&b));
    if mine.is_empty() || theirs.is_empty() {
        return a == b;
    }
    mine.iter().all(|word| theirs.contains(word)) || theirs.iter().all(|word| mine.contains(word))
}

fn words(model: &str) -> Vec<&str> {
    const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
    // Nobody's name is that long, and somebody else has written it.
    model.split(|c: char| !c.is_alphanumeric()).filter(|w| w.starts_with(char::is_alphabetic) && !EFFORTS.contains(w)).take(20).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_the_same_by_all_of_its_names() {
        for (a, b) in [("claude-opus-5-6[1m]", "opus"), ("claude-opus-5-6", "Claude Opus 5.5"), ("gemini-4-neon-high", "gemini-4-neon-low"), ("gpt-6.3-astra", "openai/gpt-6.3-astra"), ("5.6", "5.6")] {
            assert!(is_same(a, b) && is_same(b, a), "{a} is {b}");
        }
        for (a, b) in [("claude-opus-5-6", "claude-sonnet-5-6"), ("gemini-4-pro", "gpt-6-pro"), ("o3", "o4-mini"), ("5.6", "opus"), ("5.6", "5.7")] {
            assert!(!is_same(a, b) && !is_same(b, a), "{a} isn't {b}");
        }
    }
}
