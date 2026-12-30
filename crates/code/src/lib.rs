//! What Knujia knows about code, so that it can talk about functions instead of lines: what is in
//! a file, what changed in it, whether it is whole, and how to merge it by meaning.
//!
//! Everything takes bytes and a path, which says the language. Text may be broken, huge or not
//! code at all: an unknown language, or a file that is too long, gives nothing and never an error.

mod languages;
mod meaning;
mod outline;
mod read;
mod tree;

use knujia_core::merge::Syntax;
use std::fmt;
use std::ops::RangeInclusive;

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
}

/// What is in a file, in its order. What is inside a type comes after it. Nothing from inside a function.
pub fn outline(path: &str, text: &[u8]) -> Vec<Symbol> {
    outline::outline(path, text)
}

/// One symbol that isn't what it was. Written out, it is the shortest way to tell an agent:
/// "new: retry(times: u8)", "Queue::next(wait: u64), was next()", "parse() is gone", "land(): body".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolChange {
    pub name: String,
    pub kind: Kind,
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

/// What changed between two versions of a file, in the order of the new one, then what is gone.
/// Comments and formatting don't count, and neither does moving something elsewhere in the file.
pub fn changes(path: &str, before: &[u8], after: &[u8]) -> Vec<SymbolChange> {
    outline::changes(path, before, after)
}

/// A place where a name is called or referred to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// The bare name, such as `next` for `queue.next()`. Which `next` that is, nobody knows without
    /// compiling the program.
    pub name: String,
    pub line: usize,
}

/// Which names a file uses that something else could define: calls, types and imports. In its order,
/// each name once per line.
pub fn uses(path: &str, text: &[u8]) -> Vec<Use> {
    read::uses(path, text)
}

/// The first place where a file can't be read as its language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken {
    pub line: usize,
    /// What is wrong there, for whoever has to repair it: `missing "}"`, `can't read "fn fn"`.
    pub what: String,
}

/// `None` if the file is fine, or if its language isn't known.
pub fn broken(path: &str, text: &[u8]) -> Option<Broken> {
    read::broken(path, text)
}

/// Whether the promised code is in a file, however it is formatted and whatever its body is.
/// Comments don't count. In a language that isn't known, only spaces may differ.
pub fn holds(path: &str, text: &[u8], promised: &str) -> bool {
    read::holds(path, text, promised)
}

/// Merges by meaning: pass it as `merge::Options::syntax`.
///
/// It only returns a result it is sure of: it can be read, has every line that either side added,
/// and lacks only what one of them removed. Take it as it is.
pub struct Meaning;

impl Syntax for Meaning {
    fn is_valid(&self, path: &str, text: &[u8]) -> Option<bool> {
        tree::parse(path, text).map(|parsed| !parsed.tree.root_node().has_error())
    }

    fn merge(&self, path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
        meaning::merge(path, base, yours, trunk)
    }
}
