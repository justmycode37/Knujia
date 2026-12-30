//! Paths and path patterns.

use crate::{Result, fail};
use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::is_nfc;

/// Two names with the same key are one file on macOS and Windows.
pub fn fold_name(name: &str) -> Cow<'_, str> {
    if name.is_ascii() {
        return if name.bytes().any(|c| c.is_ascii_uppercase()) { name.to_ascii_lowercase().into() } else { name.into() };
    }
    let lower = name.to_lowercase();
    if is_nfc(&lower) { lower.into() } else { lower.nfc().collect::<String>().into() }
}

/// Zero-width and direction marks. Some file systems drop them, so ".g<ZWNJ>it" would become ".git".
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

pub fn is_reserved_name(name: &str) -> bool {
    if !name.contains(['.', '~']) {
        return false;
    }
    let visible: String = name.chars().filter(|c| !is_invisible(*c)).collect();
    matches!(fold_name(&visible).trim_end_matches(['.', ' ']), ".git" | ".knujia" | "git~1")
}

/// Why a path can't be stored, or `None` if it is fine. Hub and client both check this.
pub fn path_problem(path: &str) -> Option<String> {
    if path.is_empty() {
        return Some("is empty".into());
    }
    if path.len() > 4096 {
        return Some("is longer than 4096 bytes".into());
    }
    if path.bytes().any(|c| c < 0x20 || c == 0x7f || c == b'\\') {
        return Some("contains a control character or backslash".into());
    }
    path.split('/').find_map(|part| match part {
        "" => Some("has an empty part (leading, trailing or double slash)".into()),
        "." | ".." => Some("contains \".\" or \"..\"".into()),
        _ if part.len() > 255 => Some("has a name longer than 255 bytes".into()),
        _ if is_reserved_name(part) => Some(format!("contains the reserved name \"{part}\"")),
        _ => None,
    })
}

pub fn check_path(path: &str) -> Result<()> {
    match path_problem(path) {
        Some(problem) => fail!("bad_path", "Path \"{}\" {problem}.", crate::reply::short(path, 200)),
        None => Ok(()),
    }
}

/// A path pattern such as `src/auth`, `src/**/*.ts` or `docs/{a,b}.md`. It covers everything
/// below what it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    text: String,
    /// The pattern without braces, each split into its parts.
    options: Vec<Vec<Part>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// `**`: any number of directories.
    Any,
    /// A plain name.
    Name(String),
    /// A name with `*` or `?`.
    Glob(Vec<char>),
}

impl Pattern {
    /// Reads what an agent wrote: "./src/" means `src`.
    pub fn new(text: &str) -> Result<Pattern> {
        let mut clean = text.trim();
        while let Some(rest) = clean.strip_prefix("./").or_else(|| clean.strip_prefix('/')) {
            clean = rest;
        }
        let clean = match clean.trim_end_matches('/') {
            "" | "." => "**",
            other => other,
        };
        if clean.len() > 512 || clean.split('/').any(|part| part == "..") {
            return Err(crate::err!("bad_pattern", "\"{}\" is not a usable path pattern.", crate::reply::short(text, 80))
                .next("Use paths from the project's root, such as src/auth or src/**/*.ts."));
        }
        let part = |part: &str| match part {
            "**" => Part::Any,
            _ if part.contains(['*', '?']) => Part::Glob(part.chars().collect()),
            _ => Part::Name(part.into()),
        };
        let options = expand_braces(clean).iter().map(|option| option.split('/').map(part).collect()).collect();
        Ok(Pattern { text: clean.into(), options })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the pattern covers a path.
    pub fn covers(&self, path: &str) -> bool {
        self.options.iter().any(|parts| {
            if let Some(names) = plain(parts) {
                // Most patterns are plain paths, and this runs a lot.
                let mut rest = path;
                return names.enumerate().all(|(i, name)| {
                    let Some(after) = (if i == 0 { Some(rest) } else { rest.strip_prefix('/') }).and_then(|r| r.strip_prefix(name)) else {
                        return false;
                    };
                    rest = after;
                    rest.is_empty() || rest.starts_with('/')
                });
            }
            let path: Vec<&str> = path.split('/').collect();
            matches(parts, &path)
        })
    }

    /// Whether some path is covered by both patterns.
    pub fn overlaps(&self, other: &Pattern) -> bool {
        self.options.iter().any(|a| other.options.iter().any(|b| meet(a, b)))
    }

    /// The directory or file that everything covered lies in, as far as it is written out. Lets a
    /// caller look at a small range of sorted paths instead of all of them.
    pub fn root(&self) -> String {
        let [parts] = self.options.as_slice() else { return String::new() };
        let names: Vec<&str> = parts.iter().map_while(|part| if let Part::Name(name) = part { Some(name.as_str()) } else { None }).collect();
        names.join("/")
    }

    /// Whether this is just a path, without any wildcard.
    pub fn is_plain(&self) -> bool {
        self.options.len() == 1 && plain(&self.options[0]).is_some()
    }
}

impl std::fmt::Display for Pattern {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

fn plain(parts: &[Part]) -> Option<impl Iterator<Item = &str>> {
    parts.iter().all(|p| matches!(p, Part::Name(_))).then(|| parts.iter().map(|p| if let Part::Name(name) = p { name.as_str() } else { "" }))
}

/// Expands `{a,b}` groups. Stops at 64 results so a pattern can't blow up.
fn expand_braces(pattern: &str) -> Vec<String> {
    let mut todo = vec![pattern.to_string()];
    loop {
        let mut next = vec![];
        let mut expanded = false;
        for p in &todo {
            // The innermost group: a "}" and the last "{" before it.
            let group = p.match_indices('}').find_map(|(end, _)| p[..end].rfind('{').map(|start| (start, end)).filter(|&(start, end)| p[start..end].contains(',')));
            match group {
                None => next.push(p.clone()),
                Some((start, end)) => {
                    expanded = true;
                    next.extend(p[start + 1..end].split(',').map(|option| format!("{}{option}{}", &p[..start], &p[end + 1..])));
                }
            }
        }
        if !expanded {
            return next;
        }
        if next.len() > 64 {
            return todo;
        }
        todo = next;
    }
}

/// Whether a name fits a pattern with `*` and `?`.
fn name_fits(pattern: &[char], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, from)) = star {
            // Let the last star take one more character and try again.
            star = Some((at, from + 1));
            p = at + 1;
            n = from + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// Whether a pattern covers a path: it may end early, because it covers everything below.
fn matches(parts: &[Part], path: &[&str]) -> bool {
    match (parts.split_first(), path.split_first()) {
        (None, _) => true,
        (Some((Part::Any, rest)), None) => matches(rest, path),
        (Some((Part::Any, rest)), Some((_, below))) => matches(rest, path) || matches(parts, below),
        (Some(_), None) => false,
        (Some((Part::Name(name), rest)), Some((first, below))) => name == first && matches(rest, below),
        (Some((Part::Glob(glob), rest)), Some((first, below))) => name_fits(glob, first) && matches(rest, below),
    }
}

/// Whether two patterns can cover the same path. When one ends, it covers whatever the other wants.
fn meet(a: &[Part], b: &[Part]) -> bool {
    match (a.split_first(), b.split_first()) {
        (None, _) | (_, None) => true,
        (Some((Part::Any, rest)), Some((_, below))) => meet(rest, b) || meet(a, below),
        (Some((_, below)), Some((Part::Any, rest))) => meet(a, rest) || meet(below, b),
        (Some((x, a)), Some((y, b))) => names_meet(x, y) && meet(a, b),
    }
}

fn names_meet(a: &Part, b: &Part) -> bool {
    match (a, b) {
        (Part::Name(a), Part::Name(b)) => a == b,
        (Part::Name(name), Part::Glob(glob)) | (Part::Glob(glob), Part::Name(name)) => name_fits(glob, name),
        (Part::Glob(a), Part::Glob(b)) => globs_meet(a, b),
        (Part::Any, _) | (_, Part::Any) => true,
    }
}

/// Whether some name fits both patterns. One row of a table at a time: `row[j]` says whether what
/// is left of `a` can meet what is left of `b` from `j` on.
fn globs_meet(a: &[char], b: &[char]) -> bool {
    let mut row: Vec<bool> = (0..=b.len()).map(|j| b[j..].iter().all(|c| *c == '*')).collect();
    for x in a.iter().rev() {
        let mut next = vec![false; b.len() + 1];
        next[b.len()] = *x == '*' && row[b.len()];
        for j in (0..b.len()).rev() {
            next[j] = match (x, b[j]) {
                ('*', _) | (_, '*') => row[j] || next[j + 1],
                (x, y) => (*x == y || *x == '?' || y == '?') && row[j + 1],
            };
        }
        row = next;
    }
    row[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(pattern: &str, path: &str) -> bool {
        Pattern::new(pattern).unwrap().covers(path)
    }

    fn overlap(a: &str, b: &str) -> bool {
        let (a, b) = (Pattern::new(a).unwrap(), Pattern::new(b).unwrap());
        assert_eq!(a.overlaps(&b), b.overlaps(&a));
        a.overlaps(&b)
    }

    #[test]
    fn a_pattern_covers_everything_below_it() {
        for (pattern, path) in [
            ("src", "src/a/b.ts"), ("src/", "src"), ("./src/a", "src/a/b.ts"), ("**", "x"), (".", "a/b"), ("/", "a"), ("src/**/*.ts", "src/a.ts"),
            ("src/**/*.ts", "src/x/y/a.ts"), ("*.md", "a.md"), ("src/{a,b}", "src/b/c"), ("{a,b/{c,d}}/x", "b/d/x"), ("a?c", "abc/d"), ("**/test", "x/test/y"),
        ] {
            assert!(covers(pattern, path), "{pattern} {path}");
        }
        for (pattern, path) in [
            ("src", "srcs/a"), ("src/a", "src"), ("src/a", "src/ab"), ("*.md", "a/b.md"), ("src/**/*.ts", "src/a.js"), ("a?c", "ac"), ("a", ""),
        ] {
            assert!(!covers(pattern, path), "{pattern} {path}");
        }
    }

    #[test]
    fn patterns_overlap_if_a_path_fits_both() {
        for (a, b) in [
            ("src", "src/a.ts"), ("src/**", "src/a/b"), ("**/*.ts", "src"), ("src/*.ts", "src/a*"), ("a/**/z", "a/b/**"), ("*a", "b*"), ("{a,b}", "{b,c}"),
            ("a*b*c", "*bc"), ("?", "a"),
        ] {
            assert!(overlap(a, b), "{a} {b}");
        }
        for (a, b) in [("src", "test"), ("src/*.ts", "src/*.js"), ("a/b", "a/c"), ("a?", "abc"), ("*.ts", "*.tsx"), ("x*", "y*")] {
            assert!(!overlap(a, b), "{a} {b}");
        }
    }

    #[test]
    fn hostile_patterns_stay_cheap() {
        let stars = "*a".repeat(200);
        assert!(!covers(&stars, &"b".repeat(250)));
        assert!(overlap(&stars, &"a*".repeat(200)));
        assert!(Pattern::new(&"{a,b}".repeat(60)).is_ok());
    }

    #[test]
    fn some_paths_cannot_be_stored() {
        for path in ["a", "a/b.c", "ä/ö", ".gitignore", "a b", "git~2", "...", "x/.github/y"] {
            assert_eq!(path_problem(path), None, "{path}");
        }
        let long = format!("a/{}", "x".repeat(256));
        for path in ["", "/a", "a/", "a//b", ".", "a/../b", "a\\b", "a\nb", ".git/config", "a/.GIT", ".g\u{200c}it", ".git.", "x/.knujia/y", "GIT~1", &long] {
            assert!(path_problem(path).is_some(), "{path}");
        }
    }

    #[test]
    fn names_fold_like_file_systems_do() {
        assert_eq!(fold_name("ReadMe"), "readme");
        assert_eq!(fold_name("A\u{308}"), fold_name("ä"));
    }

    #[test]
    fn the_root_of_a_pattern_is_written_out() {
        let root = |p: &str| Pattern::new(p).unwrap().root();
        assert_eq!([root("src/a.ts"), root("src/**/x"), root("*.md"), root("{a,b}")], ["src/a.ts", "src", "", ""]);
    }
}
