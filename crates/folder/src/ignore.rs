//! What `.gitignore` files say, exactly as Git understands them.

use std::sync::Arc;

/// Never worth keeping, or dangerous to share. A project's own file can say otherwise.
const DEFAULTS: &str = ".DS_Store\nnode_modules/\n__pycache__/\n.venv/\n.env\n.env.*\n!.env.example\n";

/// As many rules as count for one path. Nobody has that many on purpose, and with 100,000 of them a
/// look at 10,000 new files would take minutes.
pub const MOST_RULES: usize = 5000;

/// The rules of one file, on top of those from the directories above it.
pub struct Ignore {
    above: Option<Arc<Ignore>>,
    /// How much of a path belongs to the directory that the file lies in.
    prefix: usize,
    rules: Vec<Rule>,
    /// How many there still can be further down.
    room: usize,
    /// Some were left out.
    pub is_cut: bool,
}

struct Rule {
    parts: Vec<Part>,
    /// The pattern has a slash, so it counts from its own directory. Others fit a name anywhere.
    anchored: bool,
    negated: bool,
    only_dirs: bool,
}

enum Part {
    /// `**`: any number of directories.
    Any,
    Name(Vec<Piece>),
}

#[derive(PartialEq)]
enum Piece {
    Byte(u8),
    /// `?`
    One,
    /// `*`
    Many,
    Class { negated: bool, ranges: Vec<(u8, u8)> },
}

impl Ignore {
    pub fn defaults() -> Arc<Ignore> {
        Arc::new(Ignore { above: None, prefix: 0, rules: parse(DEFAULTS.as_bytes()).collect(), room: MOST_RULES, is_cut: false })
    }

    /// Adds the rules of a file in the directory `dir`, which is "" or ends with a slash.
    pub fn with(self: &Arc<Ignore>, dir: &str, text: &[u8]) -> Arc<Ignore> {
        let mut all = parse(text);
        let rules: Vec<Rule> = all.by_ref().take(self.room).collect();
        Arc::new(Ignore { above: Some(self.clone()), prefix: dir.len(), room: self.room - rules.len(), rules, is_cut: all.next().is_some() })
    }

    /// The last rule that fits decides, and a file further down comes before one further up.
    pub fn ignores(&self, path: &str, is_dir: bool) -> bool {
        let name = path.rsplit('/').next().unwrap_or_default().as_bytes();
        let mut layer = Some(self);
        while let Some(l) = layer {
            let inside: Vec<&[u8]> = path.as_bytes()[l.prefix..].split(|c| *c == b'/').collect();
            if let Some(rule) = l.rules.iter().rfind(|r| (is_dir || !r.only_dirs) && r.fits(&inside, name)) {
                return !rule.negated;
            }
            layer = l.above.as_deref();
        }
        false
    }
}

impl Rule {
    fn fits(&self, path: &[&[u8]], name: &[u8]) -> bool {
        if let [Part::Name(pieces)] = self.parts.as_slice() {
            return (!self.anchored || path.len() == 1) && name_fits(pieces, name);
        }
        let is_any = |part: &Part| matches!(part, Part::Any);
        // At the end `**` stands for everything inside, but not for the directory itself.
        rest(&self.parts, path, is_any, |part, name| matches!(part, Part::Name(pieces) if name_fits(pieces, name))).is_some_and(<[Part]>::is_empty)
    }
}

fn name_fits(pieces: &[Piece], name: &[u8]) -> bool {
    let is_many = |piece: &Piece| *piece == Piece::Many;
    let left = rest(pieces, name, is_many, |piece, c| match piece {
        Piece::Byte(b) => b == c,
        Piece::One => true,
        Piece::Many => false,
        Piece::Class { negated, ranges } => ranges.iter().any(|(from, to)| (from..=to).contains(&c)) != *negated,
    });
    left.is_some_and(|left| left.iter().all(is_many))
}

/// What is left of a pattern when all of `text` is used up, or `None` if it doesn't fit. If something
/// doesn't fit, the last wildcard takes one more and it goes on from there, so this is never slow.
fn rest<'p, P, T>(pattern: &'p [P], text: &[T], is_wild: impl Fn(&P) -> bool, fits: impl Fn(&P, &T) -> bool) -> Option<&'p [P]> {
    let (mut p, mut t) = (0, 0);
    let mut wild: Option<(usize, usize)> = None;
    while t < text.len() {
        if pattern.get(p).is_some_and(&is_wild) {
            (wild, p) = (Some((p + 1, t)), p + 1);
            if p == pattern.len() {
                break;
            }
        } else if pattern.get(p).is_some_and(|piece| fits(piece, &text[t])) {
            (p, t) = (p + 1, t + 1);
        } else {
            let (after, from) = wild?;
            (wild, p, t) = (Some((after, from + 1)), after, from + 1);
        }
    }
    Some(&pattern[p..])
}

fn parse(text: &[u8]) -> impl Iterator<Item = Rule> {
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    text.split(|c| *c == b'\n').filter_map(rule)
}

/// `None` for lines that say nothing, and for patterns that can't fit anything.
fn rule(line: &[u8]) -> Option<Rule> {
    let mut line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.starts_with(b"#") {
        return None;
    }
    // Spaces at the end don't count, unless there is a backslash before them.
    while let Some(rest) = line.strip_suffix(b" ") {
        if rest.iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1 {
            break;
        }
        line = rest;
    }
    let negated = line.starts_with(b"!");
    line = &line[negated as usize..];
    let only_dirs = line.ends_with(b"/");
    line = &line[..line.len() - only_dirs as usize];
    let anchored = line.contains(&b'/');
    line = line.strip_prefix(b"/").unwrap_or(line);
    let mut parts = vec![];
    for part in line.split(|c| *c == b'/') {
        if part.len() > 1 && part.iter().all(|c| *c == b'*') && anchored {
            if !matches!(parts.last(), Some(Part::Any)) {
                parts.push(Part::Any);
            }
        } else {
            parts.push(Part::Name(pieces(part)?));
        }
    }
    (!line.is_empty()).then_some(Rule { parts, anchored, negated, only_dirs })
}

fn pieces(mut text: &[u8]) -> Option<Vec<Piece>> {
    let mut out = vec![];
    while let Some((c, rest)) = text.split_first() {
        text = rest;
        out.push(match c {
            b'*' if out.last() == Some(&Piece::Many) => continue,
            b'*' => Piece::Many,
            b'?' => Piece::One,
            b'[' => class(&mut text)?,
            b'\\' => {
                let (c, rest) = text.split_first()?;
                text = rest;
                Piece::Byte(*c)
            }
            c => Piece::Byte(*c),
        });
    }
    Some(out)
}

/// Reads what comes after a "[", such as `a-z]`, `!0-9]` or `[:alpha:]_]`.
fn class(text: &mut &[u8]) -> Option<Piece> {
    let mut take = || {
        let (c, rest) = text.split_first()?;
        *text = rest;
        Some((*c, rest))
    };
    let (mut c, mut rest) = take()?;
    let negated = c == b'!' || c == b'^';
    if negated {
        (c, rest) = take()?;
    }
    let mut ranges: Vec<(u8, u8)> = vec![];
    loop {
        if c == b'[' && rest.starts_with(b":") {
            let end = rest.windows(2).position(|w| w == b":]").filter(|end| *end > 0)?;
            ranges.extend_from_slice(named_class(&rest[1..end])?);
            (0..end + 2).try_for_each(|_| take().map(|_| ()))?;
        } else {
            if c == b'\\' {
                c = take()?.0;
                rest = &rest[1..];
            }
            if rest.starts_with(b"-") && rest.get(1).is_some_and(|c| *c != b']') {
                take()?;
                let mut to = take()?.0;
                if to == b'\\' {
                    to = take()?.0;
                }
                ranges.push((c, to));
            } else {
                ranges.push((c, c));
            }
        }
        (c, rest) = take()?;
        if c == b']' {
            return Some(Piece::Class { negated, ranges });
        }
    }
}

fn named_class(name: &[u8]) -> Option<&'static [(u8, u8)]> {
    Some(match name {
        b"alnum" => &[(b'0', b'9'), (b'A', b'Z'), (b'a', b'z')],
        b"alpha" => &[(b'A', b'Z'), (b'a', b'z')],
        b"blank" => &[(b' ', b' '), (b'\t', b'\t')],
        b"cntrl" => &[(0, 31), (127, 127)],
        b"digit" => &[(b'0', b'9')],
        b"graph" => &[(33, 126)],
        b"lower" => &[(b'a', b'z')],
        b"print" => &[(32, 126)],
        b"punct" => &[(33, 47), (58, 64), (91, 96), (123, 126)],
        b"space" => &[(9, 13), (b' ', b' ')],
        b"upper" => &[(b'A', b'Z')],
        b"xdigit" => &[(b'0', b'9'), (b'A', b'F'), (b'a', b'f')],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Random;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn ignored(rules: &str, path: &str) -> bool {
        let (path, is_dir) = path.strip_suffix('/').map_or((path, false), |p| (p, true));
        Arc::new(Ignore { above: None, prefix: 0, rules: parse(rules.as_bytes()).collect(), room: 0, is_cut: false }).ignores(path, is_dir)
    }

    #[test]
    fn rules_mean_what_git_says_they_mean() {
        for (rules, path) in [
            ("a", "x/a"), ("a/", "a/"), ("/a", "a"), ("x/a", "x/a"), ("*.o", "x/y.o"), ("a/**", "a/b/c"), ("**/a", "x/y/a"), ("**/a", "a"),
            ("a/**/b", "a/b"), ("a/**/b", "a/x/y/b"), ("a?c", "abc"), ("[a-c]x", "bx"), ("[!a-c]x", "dx"), ("[]]", "]"), ("[]-a]", "^"), ("\\#a", "#a"),
            ("\\!a", "!a"), ("a\\ ", "a "), ("a  ", "a"), ("a\r\n", "a"), ("!a\na", "a"), ("[[:digit:]]*", "4x"), ("\u{feff}a", "a"), ("x**y", "xaby"), ("a\\*", "a*"),
        ] {
            assert!(ignored(rules, path), "{rules:?} {path}");
        }
        for (rules, path) in [
            ("a/", "a"), ("/a", "x/a"), ("x/a", "y/x/a"), ("a/**", "a/"), ("a?c", "a/c"), ("a\n!a", "a"), ("#a", "#a"), ("[a", "a"), ("a\\", "a"),
            ("/", "a"), ("", "a"), ("x/*", "x/a/b"), ("[[:nope:]]", "a"), ("a\\*", "ab"),
        ] {
            assert!(!ignored(rules, path), "{rules:?} {path}");
        }
    }

    #[test]
    fn the_nearest_file_decides() {
        let top = Ignore::defaults().with("", b"*.log\n/only-top\n");
        let below = top.with("src/", b"!keep.log\n/here\n");
        assert!(top.ignores("src/keep.log", false) && !below.ignores("src/keep.log", false));
        assert!(below.ignores("src/x.log", false) && below.ignores("src/here", false) && !below.ignores("src/a/here", false));
        assert!(top.ignores("a/node_modules", true) && top.ignores(".env.local", false) && !top.ignores(".env.example", false));
        assert!(!top.with("", b"!.env\n").ignores(".env", false));
    }

    #[test]
    fn a_hostile_pattern_stays_cheap() {
        assert!(!ignored(&"*a".repeat(500), &"b".repeat(255)));
        assert!(!ignored(&"**/a/".repeat(500), &("a/".repeat(500) + "b")));
    }

    /// Git itself says what is right, for patterns and paths that nobody would think of.
    #[test]
    fn git_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut c = Command::new("git");
            c.args(args).current_dir(&dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
            c
        };
        // Knujia doesn't need Git, so it may be missing.
        let Ok(status) = git(&["init", "-q"]).status() else { return };
        assert!(status.success());
        let mut r = Random(7);
        for round in 0..25 {
            let pick = |r: &mut Random, from: &[&str], n: usize| (0..1 + r.below(n)).map(|_| from[r.below(from.len())]).collect::<String>();
            let rules: Vec<String> = (0..6).map(|_| pick(&mut r, &["a", "b", "ab", "*", "**", "?", "/", "/", "/**/", "[ab]", "[!a]", "[a-", "\\", "!", " ", "[[:alpha:]]", "]", "-", "#"], 6)).collect();
            let paths: Vec<String> = (0..60).map(|_| pick(&mut r, &["a", "b", "ab", "/", "/", " ", "-", "]", "*", "!", "#"], 6)).collect();
            let paths: Vec<&String> = paths.iter().filter(|p| knujia_core::paths::path_problem(p).is_none()).collect();
            let rules = rules.join("\n");
            std::fs::write(dir.path().join(".gitignore"), &rules).unwrap();
            let mut child = git(&["-c", "core.ignorecase=false", "check-ignore", "--stdin", "-z", "--no-index"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let input: String = paths.iter().map(|p| format!("{p}\0")).collect();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap().stdout;
            let says: std::collections::HashSet<&[u8]> = out.split(|c| *c == 0).collect();
            for path in paths {
                // Git also looks at the directories above, as a walk through them does.
                let above = path.match_indices('/').any(|(i, _)| ignored(&rules, &path[..=i]));
                assert_eq!(above || ignored(&rules, path), says.contains(path.as_bytes()), "round {round}: {rules:?} {path:?}");
            }
        }
    }
}
