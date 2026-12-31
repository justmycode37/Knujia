//! Which models agents run on. Their programs tell it, or they do, and it can change at any time. So
//! an agent counts as every model that it has run on since the work in question began: naming another
//! one can only take rights away from it, never give it any.

use crate::crew;
use crate::hub::Caller;
use crate::project::{Tx, View};
use knujia_core::Result;
use knujia_core::time::{Millis, now};
use std::collections::HashSet;
use std::{fmt, slice};

/// What an agent has run on, as far as anybody has told.
#[derive(Clone, Default)]
pub struct Ran {
    pub on: Vec<Model>,
    /// Tells agents apart that haven't named a model.
    program: String,
}

/// A name of a model, and the words in it that say which one it is.
#[derive(Clone)]
pub struct Model {
    name: String,
    words: Vec<String>,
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
pub fn since(view: &View, who: &Caller, from: Millis) -> Result<Ran> {
    match who.name.is_empty() {
        true => Ok(Ran { program: who.model.clone(), ..Ran::default() }),
        false => between(view, &who.name, from, Millis::MAX),
    }
}

/// The same up to some time.
pub fn between(view: &View, agent: &str, from: Millis, to: Millis) -> Result<Ran> {
    Ok(Past::of(view, agent)?.between(from, to))
}

/// Every model that an agent has named, and when.
pub struct Past {
    named: Vec<(Model, Millis)>,
    program: String,
}

impl Past {
    pub fn of(view: &View, agent: &str) -> Result<Past> {
        let named: Vec<(String, Millis)> = view.rows("SELECT model, at FROM models WHERE agent = ?1 ORDER BY id", (agent,))?;
        Ok(Past { named: named.into_iter().map(|(name, at)| (Model::new(name), at)).collect(), program: crew::program_of(view, agent)? })
    }

    /// If nobody knew it yet at the end, the first one that was named after that counts.
    pub fn between(&self, from: Millis, to: Millis) -> Ran {
        let first = self.named.iter().rposition(|(_, at)| *at < from).unwrap_or(0);
        let last = self.named.iter().rposition(|(_, at)| *at <= to).unwrap_or(0);
        let mut known = HashSet::new();
        let named = self.named.iter().take(last + 1).skip(first).map(|(model, _)| model);
        let on = named.filter(|m| known.insert(if m.words.is_empty() { slice::from_ref(&m.name) } else { &m.words })).cloned().collect();
        Ran { on, program: self.program.clone() }
    }
}

impl Ran {
    /// As if it had run on only one of its models, for each of them.
    pub fn each(&self) -> impl Iterator<Item = Ran> {
        self.on.iter().map(|one| Ran { on: vec![one.clone()], program: self.program.clone() })
    }

    /// Whether these are different models. `None` if nobody can tell.
    pub fn differs(&self, other: &Ran) -> Option<bool> {
        if !self.on.is_empty() && !other.on.is_empty() {
            return Some(!self.on.iter().any(|a| other.on.iter().any(|b| a.is_same(b))));
        }
        (!self.program.is_empty() && !other.program.is_empty()).then(|| self.program != other.program)
    }
}

impl Model {
    fn new(name: String) -> Model {
        const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
        // Nobody's name is that long, and somebody else has written it.
        let small = name.to_lowercase();
        let all = small.split(|c: char| !c.is_alphanumeric()).filter(|w| w.starts_with(char::is_alphabetic) && !EFFORTS.contains(w));
        Model { words: all.take(20).map(String::from).collect(), name }
    }

    /// One model has many names: "claude-opus-5-6[1m]" is what somebody else calls opus, and
    /// "gemini-4-neon-high" is gemini-4-neon that thinks for longer. So they are the same if one name
    /// says nothing but what the other says too, apart from numbers.
    fn is_same(&self, other: &Model) -> bool {
        let (mine, theirs) = (&self.words, &other.words);
        if mine.is_empty() || theirs.is_empty() {
            return self.name.to_lowercase() == other.name.to_lowercase();
        }
        mine.iter().all(|word| theirs.contains(word)) || theirs.iter().all(|word| mine.contains(word))
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_same(a: &str, b: &str) -> bool {
        Model::new(a.into()).is_same(&Model::new(b.into()))
    }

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
