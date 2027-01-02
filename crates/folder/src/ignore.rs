//! What `.gitignore` files say, exactly as Git understands them.

use std::sync::{Arc, OnceLock};

/// Never worth keeping, or dangerous to share. A project's own file can say otherwise.
const DEFAULTS: &str = ".DS_Store\nnode_modules/\n__pycache__/\n.venv/\n.env\n.env.*\n!.env.example\n";

/// As many rules as count for one path. Nobody has that many on purpose, and with 100,000 of them a
/// look at 10,000 new files would take minutes.
pub const MOST_RULES: usize = 5000;

/// Path segments kept on the stack before falling back to a heap `Vec`.
const STACK_SEGS: usize = 128;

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

/// One step of a file-name glob. Merging consecutive literal bytes and boxing the 256-bit class
/// table keeps every piece compact instead of paying 32 bytes per literal character.
#[derive(PartialEq)]
enum Piece {
    Lit(Box<[u8]>),
    /// `?`
    One,
    /// `*`
    Many,
    /// `[...]` compiled into a 256-bit byte membership bitmap.
    Class(Box<[u64; 4]>),
}

/// Splits `rel` on `/` into a stack buffer for paths up to 128 segments, spilling to a `Vec` only
/// for deeper paths, and passes the slice to `run`.
fn with_segments<'a, R>(rel: &'a [u8], run: impl FnOnce(&[&'a [u8]]) -> R) -> R {
    let mut stack = [&b""[..]; STACK_SEGS];
    let mut len = 0;
    let mut iter = rel.split(|&c| c == b'/');
    for seg in iter.by_ref() {
        if len < STACK_SEGS {
            stack[len] = seg;
            len += 1;
        } else {
            let mut heap = Vec::with_capacity(STACK_SEGS + 16);
            heap.extend_from_slice(&stack);
            heap.push(seg);
            heap.extend(iter);
            return run(&heap);
        }
    }
    run(&stack[..len])
}

impl Ignore {
    pub fn defaults() -> Arc<Ignore> {
        static BASE: OnceLock<Arc<Ignore>> = OnceLock::new();
        BASE.get_or_init(|| Arc::new(Ignore {
            above: None,
            prefix: 0,
            rules: parse(DEFAULTS.as_bytes()).collect(),
            room: MOST_RULES,
            is_cut: false,
        })).clone()
    }

    /// Adds the rules of a file in the directory `dir`, which is "" or ends with a slash.
    pub fn with(self: &Arc<Ignore>, dir: &str, text: &[u8]) -> Arc<Ignore> {
        let mut all = parse(text);
        let rules: Vec<Rule> = all.by_ref().take(self.room).collect();
        Arc::new(Ignore { above: Some(self.clone()), prefix: dir.len(), room: self.room - rules.len(), rules, is_cut: all.next().is_some() })
    }

    /// The last rule that fits decides, and a file further down comes before one further up.
    pub fn ignores(&self, path: &str, is_dir: bool) -> bool {
        let bytes = path.as_bytes();
        let last_slash = bytes.iter().rposition(|&b| b == b'/');
        let name = match last_slash {
            Some(i) => &bytes[i + 1..],
            None => bytes,
        };
        let mut layer = Some(self);
        while let Some(l) = layer {
            let is_single = last_slash.is_none_or(|i| i < l.prefix);
            let mut i = l.rules.len();
            while i > 0 {
                i -= 1;
                let r = &l.rules[i];
                if !is_dir && r.only_dirs {
                    continue;
                }
                if let [Part::Name(pieces)] = r.parts.as_slice() {
                    if (!r.anchored || is_single) && name_fits(pieces, name) {
                        return !r.negated;
                    }
                    continue;
                }
                // First multi-part rule reached: split once on the stack for the rest of the layer.
                if let Some(negated) = with_segments(&bytes[l.prefix..], |inside| {
                    l.rules[..=i].iter().rfind(|r| {
                        if !is_dir && r.only_dirs {
                            return false;
                        }
                        match r.parts.as_slice() {
                            [Part::Name(pieces)] => (!r.anchored || is_single) && name_fits(pieces, name),
                            _ => r.fits_multi(inside),
                        }
                    }).map(|r| r.negated)
                }) {
                    return !negated;
                }
                break;
            }
            layer = l.above.as_deref();
        }
        false
    }
}

impl Rule {
    fn fits_multi(&self, path: &[&[u8]]) -> bool {
        let is_any = |part: &Part| matches!(part, Part::Any);
        // At the end `**` stands for everything inside, but not for the directory itself.
        rest_parts(&self.parts, path, is_any, |part, seg| matches!(part, Part::Name(pieces) if name_fits(pieces, seg))).is_some_and(<[Part]>::is_empty)
    }
}

fn class_has(bits: &[u64; 4], c: u8) -> bool {
    (bits[(c >> 6) as usize] >> (c & 63)) & 1 != 0
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    if haystack.len() < needle.len() {
        return false;
    }
    let last = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last {
        let Some(off) = haystack[i..=last].iter().position(|&b| b == first) else { return false };
        let at = i + off;
        if haystack[at + 1..].starts_with(rest) {
            return true;
        }
        i = at + 1;
    }
    false
}

fn name_fits(pieces: &[Piece], name: &[u8]) -> bool {
    match pieces {
        [] => return name.is_empty(),
        [Piece::Lit(lit)] => return name == &**lit,
        [Piece::Many] => return true,
        [Piece::Many, Piece::Lit(suf)] => return name.ends_with(suf),
        [Piece::Lit(pre), Piece::Many] => return name.starts_with(pre),
        [Piece::Lit(pre), Piece::Many, Piece::Lit(suf)] => {
            return name.len() >= pre.len() + suf.len() && name.starts_with(pre) && name.ends_with(suf);
        }
        [Piece::Many, Piece::Lit(mid), Piece::Many] => return contains_bytes(name, mid),
        _ => {}
    }
    let (mut p, mut t) = (0, 0);
    let mut wild: Option<(usize, usize)> = None;
    while t < name.len() {
        match pieces.get(p) {
            Some(Piece::Many) => {
                p += 1;
                if p == pieces.len() {
                    return true;
                }
                wild = Some((p, t));
            }
            Some(Piece::Lit(lit)) if name[t..].starts_with(lit) => {
                p += 1;
                t += lit.len();
            }
            Some(Piece::One) => {
                p += 1;
                t += 1;
            }
            Some(Piece::Class(bits)) if class_has(bits, name[t]) => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, from)) = wild else { return false };
                let next = from + 1;
                (wild, p, t) = (Some((after, next)), after, next);
            }
        }
    }
    pieces[p..].iter().all(|piece| matches!(piece, Piece::Many))
}

/// What is left of a pattern when all of `text` is used up, or `None` if it doesn't fit. If something
/// doesn't fit, the last wildcard takes one more and it goes on from there, so this is never slow.
fn rest_parts<'p>(pattern: &'p [Part], text: &[&[u8]], is_wild: impl Fn(&Part) -> bool, fits: impl Fn(&Part, &&[u8]) -> bool) -> Option<&'p [Part]> {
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
    let mut lit = vec![];
    let flush = |lit: &mut Vec<u8>, out: &mut Vec<Piece>| {
        if !lit.is_empty() {
            out.push(Piece::Lit(std::mem::take(lit).into_boxed_slice()));
        }
    };
    while let Some((&c, rest)) = text.split_first() {
        text = rest;
        match c {
            b'*' => {
                flush(&mut lit, &mut out);
                if out.last() != Some(&Piece::Many) {
                    out.push(Piece::Many);
                }
            }
            b'?' => {
                flush(&mut lit, &mut out);
                out.push(Piece::One);
            }
            b'[' => {
                flush(&mut lit, &mut out);
                out.push(class(&mut text)?);
            }
            b'\\' => {
                let (&escaped, rest) = text.split_first()?;
                text = rest;
                lit.push(escaped);
            }
            b => lit.push(b),
        }
    }
    flush(&mut lit, &mut out);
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
    let mut bits = [0u64; 4];
    let mut set_range = |from: u8, to: u8| {
        for b in from..=to {
            bits[(b >> 6) as usize] |= 1u64 << (b & 63);
        }
    };
    loop {
        if c == b'[' && rest.starts_with(b":") {
            let end = rest.windows(2).position(|w| w == b":]").filter(|end| *end > 0)?;
            for &(from, to) in named_class(&rest[1..end])? {
                set_range(from, to);
            }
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
                set_range(c, to);
            } else {
                set_range(c, c);
            }
        }
        (c, rest) = take()?;
        if c == b']' {
            if negated {
                for word in &mut bits {
                    *word = !*word;
                }
            }
            return Some(Piece::Class(Box::new(bits)));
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

    /// Reference implementation matching the original brute-force matcher, used to prove exact
    /// semantic equivalence across randomized multi-layer rule sets.
    mod reference {
        use super::{DEFAULTS, MOST_RULES};
        use std::sync::Arc;

        pub struct RefIgnore {
            above: Option<Arc<RefIgnore>>,
            prefix: usize,
            rules: Vec<Rule>,
            room: usize,
            pub is_cut: bool,
        }

        struct Rule {
            parts: Vec<Part>,
            anchored: bool,
            negated: bool,
            only_dirs: bool,
        }

        enum Part {
            Any,
            Name(Vec<Piece>),
        }

        #[derive(PartialEq)]
        enum Piece {
            Byte(u8),
            One,
            Many,
            Class { negated: bool, ranges: Vec<(u8, u8)> },
        }

        impl RefIgnore {
            pub fn defaults() -> Arc<RefIgnore> {
                Arc::new(RefIgnore { above: None, prefix: 0, rules: parse(DEFAULTS.as_bytes()).collect(), room: MOST_RULES, is_cut: false })
            }

            pub fn with(self: &Arc<RefIgnore>, dir: &str, text: &[u8]) -> Arc<RefIgnore> {
                let mut all = parse(text);
                let rules: Vec<Rule> = all.by_ref().take(self.room).collect();
                Arc::new(RefIgnore { above: Some(self.clone()), prefix: dir.len(), room: self.room - rules.len(), rules, is_cut: all.next().is_some() })
            }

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

        fn rule(line: &[u8]) -> Option<Rule> {
            let mut line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.starts_with(b"#") {
                return None;
            }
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
                    ranges.extend_from_slice(super::named_class(&rest[1..end])?);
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
    }

    #[test]
    fn shape_edge_cases_match_reference() {
        let cases: &[(&str, &[(&str, bool)])] = &[
            // Exact, suffix, prefix, negation, and dir-only ordering.
            ("*.log\n!keep.log\nkeep.log/\n", &[("keep.log", false), ("keep.log", true), ("a/keep.log", false), ("a/keep.log", true), ("x.log", false)]),
            ("foo*\n!*bar\nfoo*bar\n", &[("foobar", false), ("foobaz", false), ("xxbar", false), ("a/foobar", true)]),
            ("*.min.js\n!*.js\n*.js\n", &[("a.min.js", false), ("a.js", false), ("dir/a.min.js", true)]),
            // Wildcard-only and double-star rules.
            ("*\n!*.rs\n", &[("a.txt", false), ("a.rs", false), ("src/a.rs", false), ("src", true)]),
            ("/**\n!/keep\n", &[("keep", false), ("keep", true), ("a/keep", false), ("other", false)]),
            ("**/\n!src/\n", &[("src", true), ("src", false), ("a/src", true), ("build", true), ("build", false)]),
            ("/**/\n!keep/\n", &[("keep", true), ("a/keep", true), ("keep", false), ("x", true)]),
            ("**/foo\n!foo\n", &[("foo", false), ("a/b/foo", false), ("foo/bar", false)]),
            ("**/foo/\n!a/foo/\n", &[("foo", true), ("foo", false), ("a/foo", true), ("b/foo", true)]),
            ("a/**\n!a/b\na/b/**\n", &[("a", true), ("a/b", true), ("a/b", false), ("a/b/c", false), ("a/x", false)]),
            ("a/b/**/\n!a/b/c/\n", &[("a/b", true), ("a/b/c", true), ("a/b/c", false), ("a/b/d", true), ("a/b/d", false)]),
            // Anchored exact paths vs nested paths and empty segments.
            ("/a\n", &[("a", false), ("a", true), ("x/a", false), ("a/b", false)]),
            ("a/b\n", &[("a/b", false), ("a/b", true), ("a/b/c", false), ("x/a/b", false)]),
            ("a//b\n///\n//a/**\n", &[("a//b", false), ("a/b", false), ("/", false), ("/", true), ("/a/x", false), ("a/x", false)]),
            // Escapes, classes, reversed ranges, and non-ASCII bytes.
            ("\\*.o\n!\\*.o\n[z-a]x\n[!z-a]x\n*café\ncafé*\n", &[("*.o", false), ("a.o", false), ("bx", false), ("1café", false), ("café1", false)]),
            // Trailing spaces and CRLF.
            ("foo  \r\nbar\\ \r\n", &[("foo", false), ("foo  ", false), ("bar ", false), ("bar", false)]),
        ];
        for (rules, paths) in cases {
            let actual = Ignore::defaults().with("", rules.as_bytes());
            let expected = reference::RefIgnore::defaults().with("", rules.as_bytes());
            assert_eq!(actual.is_cut, expected.is_cut, "is_cut mismatch for {rules:?}");
            for &(path, is_dir) in *paths {
                assert_eq!(
                    actual.ignores(path, is_dir),
                    expected.ignores(path, is_dir),
                    "mismatch for rules={rules:?} path={path:?} is_dir={is_dir}",
                );
            }
        }
        // Non-UTF-8 bytes in .gitignore never panic and behave identically to the reference matcher.
        let raw_rules: &[u8] = b"\xff\xfe*\n*\xff\n[!\xff]a\n\x80/b\n";
        let actual = Ignore::defaults().with("", raw_rules);
        let expected = reference::RefIgnore::defaults().with("", raw_rules);
        for &(path, is_dir) in &[("xa", false), ("a", false), ("x/xa", true), ("b", false)] {
            assert_eq!(actual.ignores(path, is_dir), expected.ignores(path, is_dir), "raw bytes {path:?}");
        }
    }

    #[test]
    fn deep_paths_and_rule_limits_match_reference() {
        // Deeper than any stack buffer (> 128 segments) to exercise heap fallback.
        let deep_prefix = "d/".repeat(160);
        let deep_file = format!("{deep_prefix}target.log");
        let deep_nested = format!("a/{deep_prefix}leaf.rs");
        let rules = b"*.log\na/**/leaf.rs\n!a/**/keep.rs\n";
        let actual = Ignore::defaults().with("", rules);
        let expected = reference::RefIgnore::defaults().with("", rules);
        for (path, is_dir) in [(&deep_file, false), (&deep_file, true), (&deep_nested, false), (&format!("a/{deep_prefix}keep.rs"), false)] {
            assert_eq!(actual.ignores(path, is_dir), expected.ignores(path, is_dir), "{path}");
        }

        // Exact MOST_RULES boundary and overflow across layers.
        let mut many = String::new();
        for i in 0..MOST_RULES + 5 {
            many.push_str(&format!("file_{i}\n"));
        }
        let cut = Ignore::defaults().with("", many.as_bytes());
        let ref_cut = reference::RefIgnore::defaults().with("", many.as_bytes());
        assert!(cut.is_cut && ref_cut.is_cut);
        assert!(cut.ignores("file_4999", false) && ref_cut.ignores("file_4999", false));
        assert!(!cut.ignores("file_5000", false) && !ref_cut.ignores("file_5000", false));

        // Exact MOST_RULES without cutting, followed by child layer with 1 rule (cut).
        let exact: String = (0..MOST_RULES).map(|i| format!("f_{i}\n")).collect();
        let top = Ignore::defaults().with("", exact.as_bytes());
        let ref_top = reference::RefIgnore::defaults().with("", exact.as_bytes());
        assert!(!top.is_cut && !ref_top.is_cut);
        let child = top.with("sub/", b"extra\n");
        let ref_child = ref_top.with("sub/", b"extra\n");
        assert!(child.is_cut && ref_child.is_cut);
        assert!(!child.ignores("sub/extra", false) && !ref_child.ignores("sub/extra", false));
    }

    #[test]
    fn random_multi_layer_rules_match_reference() {
        let seed = 0x51a7_cafe_u64;
        let mut r = Random(seed);
        let rule_shapes = [
            "a", "b", "foo", "bar.log", "node_modules", ".env", "a/", "foo/", "/a", "/a/", "a/b", "a/b/", "a/b/c",
            "*.o", "*.log", "*.min.js", "*~", "*_gen.rs", "*.log/", "foo*", ".env.*", "tmp_*", "tmp*/",
            "a/**", "a/b/**", "a/**/", "**/a", "**/a/", "**/*.log", "**/foo*", "a/**/b", "a/**/b/", "a/*/b",
            "a*b", "a*b*c", "a?b", "[ab]x", "[!a-b]x", "[[:digit:]]*", "*", "**", "/**", "**/", "/**/",
            "\\#a", "\\!a", "a\\ ", "a//b", "///", "[a", "a\\", "", "#comment",
        ];
        let segs = ["a", "b", "c", "foo", "bar.log", "x.o", "x.min.js", "foo1", "foo~", ".env.local", "a1b", "a_b_c", "ax", "dx", "3z", "#a", "!a", "a ", "node_modules", "tmp_x", "x_gen.rs"];

        let gen_rules = |r: &mut Random, count: usize| {
            let mut out = String::new();
            for _ in 0..count {
                if r.below(5) == 0 {
                    out.push('!');
                }
                if r.below(3) == 0 {
                    let tokens = ["a", "b", "foo", ".log", "*", "**", "?", "/", "/**/", "[ab]", "[!a]", "\\", " ", "!", "#"];
                    for _ in 0..1 + r.below(5) {
                        out.push_str(tokens[r.below(tokens.len())]);
                    }
                } else {
                    out.push_str(rule_shapes[r.below(rule_shapes.len())]);
                }
                if r.below(6) == 0 {
                    out.push_str("\r\n");
                } else {
                    out.push('\n');
                }
            }
            out
        };

        for round in 0..80 {
            let (n0, n1, n2) = (1 + r.below(25), 1 + r.below(15), 1 + r.below(10));
            let (r0, r1, r2) = (gen_rules(&mut r, n0), gen_rules(&mut r, n1), gen_rules(&mut r, n2));

            let actual = Ignore::defaults().with("", r0.as_bytes()).with("a/", r1.as_bytes()).with("a/b/", r2.as_bytes());
            let expected = reference::RefIgnore::defaults().with("", r0.as_bytes()).with("a/", r1.as_bytes()).with("a/b/", r2.as_bytes());
            assert_eq!(actual.is_cut, expected.is_cut, "seed {seed} round {round}");

            for _ in 0..40 {
                let depth = 1 + r.below(4);
                let mut path = String::from("a/b/");
                for d in 0..depth {
                    if d > 0 {
                        path.push('/');
                    }
                    path.push_str(segs[r.below(segs.len())]);
                }
                for is_dir in [false, true] {
                    assert_eq!(
                        actual.ignores(&path, is_dir),
                        expected.ignores(&path, is_dir),
                        "seed {seed} round {round} path={path:?} is_dir={is_dir}\nr0={r0:?}\nr1={r1:?}\nr2={r2:?}",
                    );
                }
            }
        }
    }

    fn bench_rules(seed: u64, count: usize) -> Vec<u8> {
        let mut r = Random(seed);
        let mut out = String::with_capacity(count * 20);
        for i in 0..count {
            let neg = i % 13 == 12;
            if neg {
                out.push('!');
            }
            match i % 100 {
                // Exact unanchored basenames (files and dirs).
                0..=27 => {
                    let fixed = ["node_modules/", "dist/", "target/", "coverage/", "build/", ".DS_Store", "Thumbs.db", "__pycache__/", ".next/", ".turbo/"];
                    if i < fixed.len() && !neg {
                        out.push_str(fixed[i]);
                    } else if r.below(2) == 0 {
                        out.push_str(&format!("cache_dir_{i}/"));
                    } else {
                        out.push_str(&format!("artifact_{i}.bin"));
                    }
                }
                // Unanchored suffixes / extensions.
                28..=52 => {
                    let fixed = ["*.log", "*.o", "*.pyc", "*.min.js", "*.tmp", "*.bak", "*.swp", "*~", "*_generated.go", "*.map"];
                    if i % 50 < fixed.len() && !neg {
                        out.push_str(fixed[i % 50]);
                    } else if r.below(3) == 0 {
                        out.push_str(&format!("*_gen_{i}.ts"));
                    } else {
                        out.push_str(&format!("*.ext{i}"));
                    }
                }
                // Unanchored prefixes.
                53..=64 => {
                    let prefixes = [".env.*", "tmp_*", "debug_*", "build-*", "~lock.*", ".cache_*"];
                    if i % 20 < prefixes.len() && !neg {
                        out.push_str(prefixes[i % 20]);
                    } else {
                        out.push_str(&format!("pref_{i}_*"));
                    }
                }
                // Anchored exact paths.
                65..=78 => {
                    if r.below(2) == 0 {
                        out.push_str(&format!("/top_out_{i}"));
                    } else {
                        out.push_str(&format!("generated/schema_{i}.ts"));
                    }
                }
                // Anchored subtrees and double-star prefixes.
                79..=89 => {
                    if r.below(2) == 0 {
                        out.push_str(&format!("vendor/cache_{i}/**"));
                    } else {
                        out.push_str(&format!("**/gen_mod_{i}"));
                    }
                }
                // Complex globs (mid-star, classes, `?`, `/**/`).
                _ => match i % 4 {
                    0 => out.push_str(&format!("test_{i}_*.tmp")),
                    1 => out.push_str(&format!("src/**/auto_{i}_*.ts")),
                    2 => out.push_str(&format!("pkg_[0-9]_x{i}.js")),
                    _ => out.push_str(&format!("mod?_{i}_out.txt")),
                },
            }
            out.push('\n');
        }
        out.into_bytes()
    }

    fn bench_paths(seed: u64, count: usize) -> Vec<(String, bool)> {
        let mut r = Random(seed);
        let dirs = ["src/components", "src/hooks", "src/pages", "src/utils", "src/api", "src/models", "tests/unit", "generated", "vendor/cache_79", "scripts"];
        let exts = ["ts", "tsx", "rs", "css", "json", "md", "sql", "toml"];
        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let dir = dirs[r.below(dirs.len())];
            let (path, is_dir) = match i % 20 {
                // ~15% realistic ignored / negated / directory hits.
                0 => (format!("packages/web/{dir}/node_modules"), true),
                1 => (format!("packages/web/{dir}/app_{}.log", i % 50), false),
                2 => match i % 60 {
                    2 => (format!("packages/web/{dir}/tmp_{}.txt", i % 30), false),
                    22 => (format!("packages/web/generated/schema_{}.ts", 65 + (i % 10)), false),
                    _ => (format!("packages/web/src/deep/auto_97_{}.ts", i % 10), false),
                },
                // ~10% tracked directories.
                3 | 4 => (format!("packages/web/{dir}/mod_{}", i % 500), true),
                // ~75% tracked source files (non-ignored worst case).
                _ => {
                    let ext = exts[r.below(exts.len())];
                    (format!("packages/web/{dir}/mod_{}/file_{}.{ext}", i % 200, i % 1000), false)
                }
            };
            paths.push((path, is_dir));
        }
        paths
    }

    /// Reproducible `--release` benchmark for matching, layer construction, and cloning.
    /// Run with: `cargo test -p knujia-folder --release -- --ignored --nocapture bench_ignore`
    #[test]
    #[ignore]
    fn bench_ignore() {
        use std::hint::black_box;
        use std::time::Instant;

        let paths = bench_paths(0xbee_f00d, 50_000);
        for total_rules in [200usize, 1_000, 3_000] {
            let n0 = total_rules * 60 / 100;
            let n1 = total_rules * 25 / 100;
            let n2 = total_rules - n0 - n1;
            let r0 = bench_rules(100 + total_rules as u64, n0);
            let r1 = bench_rules(200 + total_rules as u64, n1);
            let r2 = bench_rules(300 + total_rules as u64, n2);

            let build_stack = || {
                Ignore::defaults()
                    .with("", black_box(&r0))
                    .with("packages/", black_box(&r1))
                    .with("packages/web/", black_box(&r2))
            };
            let stack = build_stack();

            // Warmup + 5 timed runs for ignores() over 50,000 paths.
            let run_match = || {
                let mut hits = 0usize;
                for (path, is_dir) in &paths {
                    if stack.ignores(black_box(path), black_box(*is_dir)) {
                        hits += 1;
                    }
                }
                hits
            };
            let checksum = black_box(run_match());
            let mut match_ns = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                assert_eq!(black_box(run_match()), checksum);
                match_ns.push(start.elapsed().as_nanos());
            }
            match_ns.sort_unstable();
            let med_match_ns = match_ns[2];

            // Warmup + 5 timed runs for 3-layer construction + 1,000 Arc clones.
            let run_build_clone = || {
                let built = build_stack();
                let mut last = built.clone();
                for _ in 0..1_000 {
                    last = black_box(built.clone());
                }
                black_box(last.is_cut)
            };
            black_box(run_build_clone());
            let mut build_ns = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                black_box(run_build_clone());
                build_ns.push(start.elapsed().as_nanos());
            }
            build_ns.sort_unstable();
            let med_build_ns = build_ns[2];

            println!(
                "rules={total_rules:>4} | ignores(50k): {:>8.3} ms ({:>7.1} ns/path, hits={checksum}) | build+1k_clone: {:>7.3} ms",
                med_match_ns as f64 / 1e6,
                med_match_ns as f64 / paths.len() as f64,
                med_build_ns as f64 / 1e6,
            );
        }
    }
}
