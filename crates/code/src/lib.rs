//! What Knujia knows about code, so that it can talk about functions instead of lines: what is in
//! a file, what changed in it, whether it is whole, and how to merge it by meaning.
//!
//! Everything takes bytes and a path, which says the language. Text may be broken, huge or not
//! code at all: an unknown language, or a file that is too long, gives nothing and never an error.

mod colours;
mod languages;
mod meaning;
mod outline;
mod read;
mod tree;
mod weaker;

pub use colours::{Colour, colours};
pub use weaker::{tests_less, weaker};

pub use outline::{changes, outline};
pub use read::uses;
pub use tree::forget;

use knujia_core::merge::Syntax;
use std::collections::HashMap;
use std::fmt;
use std::ops::RangeInclusive;

/// Over this, a file is data or generated, and nobody wants to hear about its functions.
pub const MAX_TEXT: usize = 1 << 20;

/// Whether [`read`] will parse a file of this path and byte length.
pub fn will_read(path: &str, size: u64) -> bool {
    size <= MAX_TEXT as u64 && (outline::is_markdown(path) || languages::language(path).is_some())
}

/// Everything Knujia knows about one version of a file, read from a single syntax tree.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub outline: Vec<Symbol>,
    /// Sorted unique line numbers where each bare name is used.
    pub uses: HashMap<String, Vec<usize>>,
    /// Whether the syntax tree has an error (false for preprocessed languages).
    pub broken: bool,
}

impl File {
    /// How much room it takes, roughly.
    pub fn size(&self) -> usize {
        let symbols = self.outline.iter().map(|s| size_of::<Symbol>() + s.name.len() + s.signature.len() + s.about.len());
        let uses = self.uses.iter().map(|(name, lines)| 64 + name.len() + size_of_val(&lines[..]));
        size_of::<File>() + symbols.chain(uses).sum::<usize>()
    }
}

/// Reads a file once for its outline, uses, and whether it parses cleanly.
pub fn read(path: &str, text: &[u8]) -> File {
    if outline::is_markdown(path) {
        return File { outline: outline::headings(text), ..File::default() };
    }
    let Some(parsed) = tree::parse(path, text) else { return File::default() };
    let broken = parsed.tree.root_node().has_error() && !parsed.language.preprocessed;
    let (outline, uses) = outline::read_parsed(&parsed);
    File { outline, uses, broken }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Can be called: a function, a method, a macro.
    Function,
    /// A class, a struct, an enum, a trait, an interface, a module.
    Type,
    /// A constant, or a variable at the top of a file.
    Value,
    /// A heading, a key of a configuration file, a rule of a stylesheet.
    Section,
}

/// Something in a file that has a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// With what it belongs to, always joined by "::", such as `Queue::next`.
    pub name: String,
    pub kind: Kind,
    /// From its comment to its end. Lines count from 1.
    pub lines: RangeInclusive<usize>,
    /// Everything before its body, in one line: `pub fn next(&self) -> Option<Job>`.
    pub signature: String,
    /// The first sentence of its comment, or nothing.
    pub about: String,
    /// Whether it can be used from other files, by the rules of its language: `pub`, `export`, a
    /// capital letter. True if that isn't known.
    pub public: bool,
    /// Two hashes: of what one has to know to use it, and of what is inside it, but not inside of
    /// what has a name itself. Comments, formatting and its own name make no difference. They stay
    /// the same between runs, so they can be stored.
    pub usage: u64,
    pub inside: u64,
}

/// The innermost symbol at a line.
pub fn at(outline: &[Symbol], line: usize) -> Option<&Symbol> {
    outline.iter().filter(|s| s.lines.contains(&line)).min_by_key(|s| s.lines.end() - s.lines.start())
}

/// What became of a symbol, among those of a later version, in whichever files they are: what has its
/// name, or else the only one that is the same but for its name. `None` if it's gone, or if several
/// could be it.
pub fn became<'s>(old: &Symbol, now: &'s [Symbol]) -> Option<&'s Symbol> {
    let mut named = now.iter().filter(|s| s.name == old.name && s.kind == old.kind).peekable();
    if named.peek().is_some() {
        let named: Vec<&Symbol> = named.collect();
        let same = |s: &&&Symbol| (s.usage, s.inside) == (old.usage, old.inside);
        return named.iter().find(same).or(named.first().filter(|_| named.len() == 1)).copied();
    }
    let mut same = now.iter().filter(|s| outline::NOTHING != s.inside && (s.kind, s.usage, s.inside) == (old.kind, old.usage, old.inside));
    same.next().filter(|_| same.next().is_none())
}

/// Whether [`became`] could map `old` to `target` in some later outline.
/// If this returns false, `became(old, now)` can never return `Some(target)`.
pub fn may_become(old: &Symbol, target: &Symbol) -> bool {
    old.kind == target.kind
        && (old.name == target.name || (target.inside != outline::NOTHING && (old.usage, old.inside) == (target.usage, target.inside)))
}

/// One symbol that isn't what it was. Written out, it is the shortest way to tell an agent:
/// "new: retry(times: u8)", "go() takes wait: u64 too", "x: u16, was x: u8", "parse() is gone", "land(): body".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolChange {
    pub name: String,
    pub kind: Kind,
    /// Whether it can be used from other files, or could be before.
    pub public: bool,
    pub change: Change,
    /// Where it is now, or where it was if it is gone.
    pub lines: RangeInclusive<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Added { signature: String },
    Removed,
    Signature { before: String, after: String },
    /// Only what is inside it, so whoever uses it need not care.
    Body,
}

impl fmt::Display for SymbolChange {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let name = self.name.as_str();
        let call = if self.kind == Kind::Function { "()" } else { "" };
        match &self.change {
            Change::Added { signature } => write!(f, "new: {name}{}", after_name(name, signature)),
            Change::Removed => write!(f, "{name}{call} is gone"),
            Change::Body => write!(f, "{name}{call}: body"),
            Change::Signature { before, after } => match (after_name(name, before), after_name(name, after)) {
                // It became public, or async, or is another kind of thing now.
                (old, new) if old == new => write!(f, "{name}{call}: {after}, was {before}"),
                (old, new) if self.kind == Kind::Function && let Some(told) = parameters(old, new) => write!(f, "{name}() takes {told}"),
                (old, new) => write!(f, "{name}{new}, was {}{old}", last(name)),
            },
        }
    }
}

fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// `(a: u8) -> u8` for `pub fn next(a: u8) -> u8`: what one has to know besides the name.
fn after_name<'a>(name: &str, signature: &'a str) -> &'a str {
    let name = last(name);
    let part_of_word = |c: char| c.is_alphanumeric() || c == '_';
    let found = signature.match_indices(name).map(|(at, _)| (&signature[..at], &signature[at + name.len()..]));
    let mut whole = found.filter(|(before, after)| !before.ends_with(part_of_word) && !after.starts_with(part_of_word));
    whole.next().map_or("", |(_, after)| after.strip_prefix(['"', '\'']).unwrap_or(after))
}

/// Tells of new parameters behind the others, or of some that are gone, if nothing else changed.
fn parameters(before: &str, after: &str) -> Option<String> {
    /// What is in front of the parameters, each of them, and what is behind them.
    fn split(signature: &str) -> Option<(&str, Vec<&str>, &str)> {
        let open = signature.find('(')?;
        let (mut depth, mut start, mut list, mut last) = (0, open + 1, vec![], ' ');
        for (at, c) in signature.char_indices().skip_while(|(at, _)| *at < open) {
            match c {
                '(' | '[' | '{' | '<' => depth += 1,
                '>' if matches!(last, '-' | '=') => {}
                ')' | ']' | '}' | '>' => depth -= 1,
                '"' | '\'' => return None,
                _ => {}
            }
            if depth == 0 || depth == 1 && c == ',' {
                list.push(signature[start..at].trim());
                start = at + 1;
            }
            if depth == 0 {
                list.retain(|p| !p.is_empty());
                return Some((&signature[..open], list, &signature[start..]));
            }
            last = c;
        }
        None
    }
    let ((front, old, back), (new_front, new, new_back)) = (split(before)?, split(after)?);
    if front != new_front || back != new_back {
        return None;
    }
    if let Some(more) = new.strip_prefix(old.as_slice()) {
        return Some(format!("{} too", more.join(", ")));
    }
    let mut left = new.iter().peekable();
    let gone: Vec<&str> = old.into_iter().filter(|p| left.next_if_eq(&p).is_none()).collect();
    left.peek().is_none().then(|| format!("no {} any more", gone.join(", ")))
}

/// A place where a name is called or referred to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// The bare name, such as `next` for `queue.next()`. Which `next` that is, nobody knows without
    /// compiling the program.
    pub name: String,
    pub line: usize,
}

/// Whether a change broke a file. No grammar reads everything that is right (3% of real Rust files),
/// so what couldn't be read before the change either isn't held against it. For a new file, `before`
/// is empty.
pub fn breaks(path: &str, before: &[u8], after: &[u8]) -> bool {
    // Whoever hasn't run the preprocessor can't say whether C is right: every other header would be
    // reported.
    let is_broken = |text| tree::parse(path, text).is_some_and(|parsed| parsed.tree.root_node().has_error() && !parsed.language.preprocessed);
    is_broken(after) && !is_broken(before)
}

/// Merges by meaning: pass it as `merge::Options::syntax`.
///
/// It only returns a result it is sure of: it can be read, has every line that either side added,
/// and lacks only what one of them removed. Take it as it is.
pub struct Meaning;

impl Syntax for Meaning {
    fn merge(&self, path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
        meaning::merge(path, base, yours, trunk)
    }

    fn says_twice(&self, path: &str, versions: [&[u8]; 3], merged: &[u8]) -> bool {
        meaning::says_twice(path, versions, merged)
    }

    fn accepts(&self, path: &str, versions: [&[u8]; 3], merged: &[u8], collided: bool) -> bool {
        meaning::accepts(path, versions, merged, collided)
    }
}

#[cfg(test)]
extern crate self as knujia_code;
#[cfg(test)]
#[path = "../tests/hostile.rs"]
mod hostile;
#[cfg(test)]
#[path = "../tests/merging.rs"]
mod merging;
#[cfg(test)]
#[path = "../tests/understanding.rs"]
mod understanding;

#[cfg(test)]
mod may_become_tests {
    use super::*;

    fn sym(name: &str, kind: Kind, usage: u64, inside: u64) -> Symbol {
        Symbol {
            name: name.into(),
            kind,
            lines: 1..=1,
            signature: String::new(),
            about: String::new(),
            public: true,
            usage,
            inside,
        }
    }

    #[test]
    fn may_become_is_always_true_whenever_became_matches() {
        let names = ["a", "b", "c"];
        let kinds = [Kind::Function, Kind::Type, Kind::Value];
        let usages = [outline::NOTHING, 1, 2];
        let insides = [outline::NOTHING, 10, 20];
        let mut pool = Vec::new();
        for &n in &names {
            for &k in &kinds {
                for &u in &usages {
                    for &i in &insides {
                        pool.push(sym(n, k, u, i));
                    }
                }
            }
        }
        let seed: u64 = 0xBECA_4E00_1234_5678;
        let mut state = seed;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        for trial in 0..2000 {
            let len = 1 + (next() % 8);
            let now: Vec<Symbol> = (0..len).map(|_| pool[next() % pool.len()].clone()).collect();
            let old = &pool[next() % pool.len()];
            if let Some(target) = became(old, &now) {
                assert!(may_become(old, target), "seed={seed:#x} trial={trial}: became matched {old:?} -> {target:?}, but may_become returned false");
            }
        }
        // Empty-body NOTHING symbols with different names must never match.
        let stub_a = sym("a", Kind::Function, 1, outline::NOTHING);
        let stub_b = sym("b", Kind::Function, 1, outline::NOTHING);
        assert!(!may_become(&stub_a, &stub_b));
        assert!(may_become(&stub_a, &sym("a", Kind::Function, 99, outline::NOTHING)));
    }
}
