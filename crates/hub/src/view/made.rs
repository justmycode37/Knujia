//! Who made a project, and in which languages.

use super::{Face, Faces, Mood};
use crate::counts::{LARGE, Sum, is_made};
use crate::project::{Project, View};
use crate::talk;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{FileRef, Kind, Node, Source};
use knujia_core::{Hash, Result};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

#[derive(Debug, PartialEq)]
pub struct Made {
    /// How many changes everybody made together.
    pub changes: i64,
    /// With how many changes, also those of their agents. Whoever did most stands first.
    pub people: Vec<(Face, i64)>,
    /// The agents of these people, in the same order.
    pub agents: Vec<(Face, i64)>,
    /// The largest first. "Other" is the last one.
    pub languages: Vec<Language>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Language {
    pub name: &'static str,
    /// Which of the colours it has, everywhere. "Other" has none.
    pub colour: Option<usize>,
    /// In tenths of a per cent. All of them together are 1000.
    pub share: u64,
}

/// More names than this are a list that nobody reads.
const NAMED: usize = 8;

/// What lies in these, right at the top, explains a project. It is written in something else.
const ASIDE: [&str; 4] = ["docs", "doc", "examples", "example"];

/// Directories with what others wrote, a program made, or a test only reads.
const NOT_OURS: [&str; 10] = ["node_modules", "bower_components", "vendor", "third_party", "third-party", "Pods", "dist", "samples", "fixtures", "testdata"];

/// A language, its colour, and what tells it: the end of a name, a whole name, or the program in the first
/// line of a script. No data and no prose, so neither JSON nor Markdown is here.
const LANGUAGES: [(&str, usize, &str); 49] = [
    ("Assembly", 13, ".s .asm"),
    ("Astro", 5, ".astro"),
    ("Batchfile", 12, ".bat .cmd"),
    ("C", 11, ".c"),
    ("C#", 3, ".cs"),
    ("C++", 4, ".cpp .cc .cxx .hpp .hh .hxx"),
    ("Clojure", 0, ".clj .cljs .cljc"),
    ("CMake", 0, ".cmake cmakelists.txt"),
    ("CSS", 1, ".css"),
    ("Dart", 9, ".dart"),
    ("Dockerfile", 7, ".dockerfile dockerfile"),
    ("Elixir", 1, ".ex .exs"),
    ("Elm", 6, ".elm"),
    ("Erlang", 8, ".erl .hrl"),
    ("F#", 8, ".fs .fsx"),
    ("Fortran", 1, ".f .f90"),
    ("GLSL", 7, ".glsl .vert .frag"),
    ("Go", 6, ".go"),
    ("Groovy", 3, ".groovy .gradle"),
    ("Haskell", 1, ".hs"),
    ("HCL", 8, ".tf .hcl"),
    ("HTML", 0, ".html .htm"),
    ("Java", 5, ".java"),
    ("JavaScript", 2, ".js .mjs .cjs .jsx #!node"),
    ("Julia", 8, ".jl"),
    ("Kotlin", 1, ".kt .kts"),
    ("Less", 7, ".less"),
    ("Lua", 7, ".lua #!lua"),
    ("Makefile", 3, ".mk makefile"),
    ("Nim", 2, ".nim"),
    ("Nix", 11, ".nix"),
    ("Objective-C", 7, ".m .mm"),
    ("OCaml", 5, ".ml .mli"),
    ("Perl", 7, ".pl .pm #!perl"),
    ("PHP", 7, ".php"),
    ("PowerShell", 7, ".ps1 .psm1"),
    ("Python", 6, ".py .pyi #!python"),
    ("R", 7, ".r #!rscript"),
    ("Ruby", 13, ".rb rakefile gemfile #!ruby"),
    ("Rust", 10, ".rs"),
    ("Scala", 13, ".scala"),
    ("SCSS", 4, ".scss .sass"),
    ("Shell", 12, ".sh .bash .zsh .fish #!sh #!bash #!zsh #!fish"),
    ("Solidity", 10, ".sol"),
    ("Svelte", 5, ".svelte"),
    ("Swift", 5, ".swift"),
    ("TypeScript", 7, ".ts .tsx .mts .cts #!deno #!bun"),
    ("Vue", 3, ".vue"),
    ("Zig", 5, ".zig"),
];

/// Headers of C, C++ or Objective-C look the same. They count as whichever of these a project has most of.
const HEADERS: usize = LANGUAGES.len();

static SIGNS: LazyLock<HashMap<&str, usize>> = LazyLock::new(|| LANGUAGES.iter().enumerate().flat_map(|(n, (.., signs))| signs.split(' ').map(move |sign| (sign, n))).chain([(".h", HEADERS)]).collect());

impl Project {
    /// Outsiders see nothing of who did what up to `begins`.
    pub fn made(&self, begins: Option<ChangeId>) -> Result<Made> {
        self.read(|view| {
            let faces = Faces::read(view)?;
            let (mut people, mut agents) = (BTreeMap::new(), BTreeMap::new());
            for (person, name, _, sum) in contributions(&faces, begins)? {
                // An agent is never here without its person.
                let Some(person) = person else { continue };
                if name != person {
                    *agents.entry(name).or_default() += sum.changes;
                }
                *people.entry(person).or_default() += sum.changes;
            }
            let sorted = |all: BTreeMap<String, i64>| {
                let mut all: Vec<_> = all.into_iter().map(|(name, n)| (faces.face(&name, Mood::Waiting), n)).collect();
                all.sort_by_key(|(_, n)| Reverse(*n));
                all
            };
            Ok(Made { changes: people.values().sum(), people: sorted(people), agents: sorted(agents), languages: shares(&weights(view, view.head()?.tree)?) })
        })
    }
}

/// What everybody has contributed on each day, and for which person. For nobody, if that isn't known.
pub(super) fn contributions(people: &Faces, begins: Option<ChangeId>) -> Result<Vec<(Option<String>, String, i64, Sum)>> {
    let view = people.view;
    let mut found: Vec<(Option<String>, String, i64, Sum)> = vec![];
    let mut last = None;
    for (who, day, sum) in view.contributed_by_day(begins)? {
        // All days of somebody stand together, so each is looked up once.
        let person = match last.take() {
            Some((known, person)) if known == who => person,
            _ => match &who.person {
                None if view.is_person(&who.name)? => Some(Some(who.name.clone())),
                None if people.all.contains_key(&who.name) => Some(talk::owner(view, &who.name)?),
                // It isn't here any more.
                None => None,
                person => Some(person.clone()),
            },
        };
        if let Some(person) = &person {
            found.push((person.clone(), who.name.clone(), day, sum));
        }
        last = Some((who, person));
    }
    Ok(found)
}

/// How many bytes a project has of each language.
fn weights(view: &View, tree: Hash) -> Result<BTreeMap<usize, u64>> {
    let all = weigh(view, tree)?;
    let mut ours = (*all).clone();
    for entry in view.tree(tree)?.entries() {
        if let Node::Dir(hash) = entry.node && ASIDE.contains(&&*entry.name.to_lowercase()) {
            weigh(view, hash)?.iter().for_each(|(n, size)| *ours.entry(*n).or_default() -= size);
        }
    }
    // If there is nothing else, that is what it is written in.
    if ours.values().all(|size| *size == 0) {
        ours = (*all).clone();
    }
    if let Some(size) = ours.remove(&HEADERS) {
        let known = |name| LANGUAGES.iter().position(|(known, ..)| *known == name);
        // Of equals the last.
        if let Some(n) = ["Objective-C", "C++", "C"].into_iter().filter_map(known).max_by_key(|n| ours.get(n)) {
            *ours.entry(n).or_default() += size;
        }
    }
    Ok(ours)
}

/// How many bytes a directory has of each language. A landing changes few of them, so the others are known.
fn weigh(view: &View, tree: Hash) -> Result<Arc<BTreeMap<usize, u64>>> {
    view.versions.weights.get("", &[Some(tree)], || {
        let mut all = BTreeMap::new();
        for entry in view.tree(tree)?.entries() {
            match entry.node {
                Node::Dir(hash) if !NOT_OURS.contains(&&*entry.name) => weigh(view, hash)?.iter().for_each(|(n, size)| *all.entry(*n).or_default() += size),
                Node::File(file) if !is_made(&entry.name) => {
                    if let Some(n) = language(view, &entry.name, file)? {
                        *all.entry(n).or_default() += view.size(file.hash)?;
                    }
                }
                _ => {}
            }
        }
        Ok(all)
    })
}

fn language(view: &View, name: &str, file: FileRef) -> Result<Option<usize>> {
    if !matches!(file.kind, Kind::File | Kind::Executable) {
        return Ok(None);
    }
    let name = name.to_lowercase();
    let known = SIGNS.get(&*name).or_else(|| SIGNS.get(&name[name.rfind('.')?..]));
    if known.is_some() || file.kind != Kind::Executable || name.contains('.') || view.size(file.hash)? > LARGE {
        return Ok(known.copied());
    }
    let text = view.blob(file.hash)?;
    let line = String::from_utf8_lossy(text.split(|c| *c == b'\n').next().unwrap_or_default());
    // `#!/usr/bin/env -S python3 -u`
    let program = line.strip_prefix("#!").and_then(|line| line.split_whitespace().map(|word| word.rsplit('/').next().unwrap_or(word)).find(|word| *word != "env" && !word.starts_with('-')));
    Ok(program.and_then(|program| SIGNS.get(&*format!("#!{}", program.to_lowercase().trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')))).copied())
}

fn shares(weights: &BTreeMap<usize, u64>) -> Vec<Language> {
    let all: u64 = weights.values().sum();
    // Whatever isn't at least 0.1 % when it is rounded can't be seen.
    let is_seen = |size: u64| size > 0 && size * 2000 >= all;
    let mut large: Vec<(usize, u64)> = weights.iter().map(|(n, size)| (*n, *size)).filter(|(_, size)| is_seen(*size)).collect();
    large.sort_by_key(|(_, size)| Reverse(*size));
    large.truncate(NAMED);
    let mut sizes: Vec<u64> = large.iter().map(|(_, size)| *size).collect();
    let other = all - sizes.iter().sum::<u64>();
    if is_seen(other) {
        sizes.push(other);
    }
    let named = large.iter().map(|(n, _)| (LANGUAGES[*n].0, Some(LANGUAGES[*n].1))).chain([("Other", None)]);
    named.zip(share_out(1000, &sizes)).map(|((name, colour), share)| Language { name, colour, share }).collect()
}

/// So many parts of a whole, shared out by size without one being left over. Everybody gets at least one.
pub fn share_out(parts: u64, sizes: &[u64]) -> Vec<u64> {
    let all: u64 = sizes.iter().sum();
    let mut given = vec![1; sizes.len()];
    for _ in sizes.len() as u64..if sizes.is_empty() { 0 } else { parts } {
        let missing = |n: &usize| i128::from(sizes[*n]) * i128::from(parts) - i128::from(given[*n]) * i128::from(all);
        // Of equals the first.
        if let Some(n) = (0..sizes.len()).rev().max_by_key(missing) {
            given[n] += 1;
        }
    }
    given
}
