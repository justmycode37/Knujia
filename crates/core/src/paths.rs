//! Paths and path patterns.

use crate::reply::written_out;
use crate::{Result, fail};
use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization;

/// Two names with the same key are one file on macOS and Windows. "ß" becomes a capital only as "SS",
/// and "ſ" only as "S", so that is where a name goes on its way.
pub fn fold_name(name: &str) -> Cow<'_, str> {
    if name.is_ascii() {
        return if name.bytes().any(|c| c.is_ascii_uppercase()) { name.to_ascii_lowercase().into() } else { name.into() };
    }
    name.chars().flat_map(char::to_lowercase).flat_map(char::to_uppercase).flat_map(char::to_lowercase).nfc().collect::<String>().into()
}

/// Zero-width and direction marks. Some file systems drop them, so ".g<ZWNJ>it" would become ".git".
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Fast check for plain lowercase ASCII without branch mispredictions on the hot path.
fn is_plain_lower_ascii(bytes: &[u8]) -> bool {
    let mut bad = 0u8;
    for &b in bytes {
        bad |= (b & 0x80) | u8::from(b.wrapping_sub(b'A') < 26);
    }
    bad == 0
}

/// Drops invisible marks and folds case as file systems do, borrowing plain lowercase ASCII without allocating.
fn fold_visible(name: &str) -> Cow<'_, str> {
    if is_plain_lower_ascii(name.as_bytes()) {
        return Cow::Borrowed(name);
    }
    if name.is_ascii() {
        return name.to_ascii_lowercase().into();
    }
    name.chars().filter(|c| !is_invisible(*c)).flat_map(char::to_lowercase).flat_map(char::to_uppercase).flat_map(char::to_lowercase).nfc().collect::<String>().into()
}

pub fn is_reserved_name(name: &str) -> bool {
    if !name.contains(['.', '~']) {
        return false;
    }
    matches!(fold_visible(name).trim_end_matches(['.', ' ']), ".git" | ".knujia" | "git~1")
}

/// Everything that walks through directories calls itself for each of them.
pub const MOST_DIRS: usize = 100;

/// A path where a line begins. A name can be a whole sentence, so one that is more than a plain path has
/// quotes.
pub fn leading(path: &str) -> String {
    let is_odd = |c: char| c.is_whitespace() || is_tricky(c) || ":()[]{}<>\"'`".contains(c);
    if path.contains(is_odd) { format!("\"{}\"", written_out(path)) } else { path.into() }
}

/// Whether something that is new in a project is a secret by its name, or by that of a directory it is
/// in. Client and hub both ask this, and the next one.
pub fn is_secret(path: &str) -> bool {
    path.split('/').any(|name| {
        let name = name.to_ascii_lowercase();
        is_env_name(&name) || name.ends_with(".p12") || name.ends_with(".pfx") || ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&&*name)
    })
}

/// Also the copies that people make: `.env.production`, `.env copy`, `prod.env`, `prod.env~`. But `.envrc` is a
/// script, and `config.env.ts` is code.
fn is_env_name(name: &str) -> bool {
    const COPIES: [&str; 9] = ["", "local", "copy", "bak", "backup", "old", "orig", "save", "swp"];
    let is_copy = |more: &str| more.split(|c: char| !c.is_alphanumeric()).all(|word| COPIES.contains(&word) || word.bytes().all(|c| c.is_ascii_digit()));
    let is_example = has_word(name, &["example", "sample", "template", "dist"]) && !has_word(name, &["local"]);
    !is_example && (name.strip_prefix(".env").is_some_and(|more| !more.starts_with(|c: char| c.is_alphanumeric())) || name.rsplit_once(".env").is_some_and(|(_, more)| is_copy(more)))
}

fn has_word(name: &str, words: &[&str]) -> bool {
    name.split(|c: char| !c.is_alphanumeric()).any(|word| words.contains(&word))
}

/// Whether a file with secrets is only for one person, such as `.env.local` and `.env.test.local`, as
/// frameworks read them.
pub fn is_mine(path: &str) -> bool {
    has_word(&path[path.rfind('/').map_or(0, |i| i + 1)..].to_ascii_lowercase(), &["local"])
}

/// Whether a file is a `.env` that belongs to all people of a project. What is called like that and is a
/// directory is a Python environment.
pub fn is_env(path: &str) -> bool {
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    is_env_name(&name.to_ascii_lowercase()) && !is_mine(name) && !is_secret(above)
}

/// Directories with a dot whose programs wait until somebody runs them, or run on the computers of a service.
const WAIT: [&str; 11] = [".well-known", ".storybook", ".vitepress", ".vuepress", ".changeset", ".streamlit", ".gitlab", ".circleci", ".forgejo", ".gitea", ".buildkite"];

/// 512-bit bloom filter over the 4-byte prefixes of every non-dot, non-`*.code-workspace` auto-run
/// segment name so ordinary path components are rejected in one cache line with no branch tree.
const SPECIAL_TAG_BITS: [u64; 8] = {
    let mut bits = [0u64; 8];
    let tags: [&[u8; 4]; 14] = [
        b"head", b"mise", b"hk.p", b"hk.l", b"prek", b"left", b"open",
        b"crus", b"cond", b"buil", b"_exr", b"_vim", b"_gvi", b"_age",
    ];
    let mut i = 0;
    while i < tags.len() {
        let h = tag_hash(u32::from_le_bytes(*tags[i]));
        bits[h >> 6] |= 1u64 << (h & 63);
        i += 1;
    }
    bits
};

const fn tag_hash(tag: u32) -> usize {
    (tag.wrapping_mul(0x9e37_79b1) >> 23) as usize
}

/// Whether a dot-file name outside a dot-directory runs by itself: for agents, editors, debuggers, and shells.
fn runs_dot_name(seg: &[u8]) -> bool {
    matches!(
        seg,
        b".mcp.json" | b".crush.json" | b".aider.conf.yml" | b".devcontainer.json" | b".exrc" | b".vimrc" | b".gvimrc" | b".nvimrc" | b".nvim.lua"
            | b".rprofile" | b".dir-locals.el" | b".dir-locals-2.el" | b".gdbinit" | b".lldbinit" | b".envrc" | b".tool-versions" | b".prototools"
    ) || (seg.starts_with(b".mise.") && seg.ends_with(b".toml"))
        || seg.strip_prefix(b".lefthook").is_some_and(|rest| rest.contains(&b'.'))
        || seg.strip_prefix(b".pre-commit-config.y").is_some_and(|rest| rest.ends_with(b"ml"))
}

fn is_for_github(path: &[u8]) -> bool {
    path.ends_with(b".yml") || path.ends_with(b".yaml") || path.ends_with(b"/codeowners")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunPrev {
    None,
    Dot,
    Agent,
    Mise,
    Gitlab,
    GitlabDuo,
}

#[cold]
fn runs_dot_segment(seg: &[u8], path: &[u8], as_link: bool) -> Option<RunPrev> {
    if seg.ends_with(b".code-workspace") || runs_dot_name(seg) {
        return None;
    }
    Some(match seg {
        b".gitlab" => RunPrev::Gitlab,
        b".github" if !as_link && is_for_github(path) => RunPrev::None,
        b".github" => RunPrev::Dot,
        _ if WAIT.iter().any(|w| w.as_bytes() == seg) => RunPrev::None,
        _ => RunPrev::Dot,
    })
}

#[cold]
fn runs_special_segment(seg: &[u8]) -> Option<RunPrev> {
    match seg {
        b"head" | b"hk.pkl" | b"hk.local.pkl" | b"prek.toml" | b"crush.json" | b"conductor.json" | b"buildserver.json" | b"_exrc" | b"_vimrc" | b"_gvimrc" => None,
        b"mise" => Some(RunPrev::Mise),
        b"_agent" | b"_agents" => Some(RunPrev::Agent),
        _ if seg.starts_with(b"opencode.json")
            || (seg.starts_with(b"mise.") && seg.ends_with(b".toml"))
            || seg.strip_prefix(b"lefthook").is_some_and(|rest| rest.contains(&b'.')) => None,
        _ => Some(RunPrev::None),
    }
}

/// Evaluates one already-folded segment, returning `None` on a definite auto-run hit.
#[inline(always)]
fn step_segment(seg: &[u8], path: &[u8], prev: RunPrev, as_link: bool) -> Option<RunPrev> {
    if prev != RunPrev::None {
        match prev {
            RunPrev::Dot => return None,
            RunPrev::Agent if seg.ends_with(b".json") => return None,
            RunPrev::Mise if seg.strip_prefix(b"config").is_some_and(|rest| rest.ends_with(b".toml")) => return None,
            RunPrev::GitlabDuo if seg == b"mcp.json" => return None,
            RunPrev::Gitlab if seg == b"duo" => return Some(RunPrev::GitlabDuo),
            _ => {}
        }
    }
    if seg.first() == Some(&b'.') {
        return runs_dot_segment(seg, path, as_link);
    }
    if seg.len() < 4 {
        return Some(RunPrev::None);
    }
    if seg.len() >= 15 && seg[seg.len() - 1] == b'e' && seg.ends_with(b".code-workspace") {
        return None;
    }
    let h = tag_hash(u32::from_le_bytes([seg[0], seg[1], seg[2], seg[3]]));
    if (SPECIAL_TAG_BITS[h >> 6] & (1u64 << (h & 63))) == 0 {
        return Some(RunPrev::None);
    }
    runs_special_segment(seg)
}

#[cold]
fn runs_folded(path: &[u8], as_link: bool) -> bool {
    let mut prev = RunPrev::None;
    for seg in path.split(|&b| b == b'/') {
        let Some(next) = step_segment(seg, path, prev, as_link) else {
            return true;
        };
        prev = next;
    }
    as_link && prev != RunPrev::None
}

#[cold]
fn runs_slow(path: &str, as_link: bool) -> bool {
    let bytes = path.as_bytes();
    if bytes.is_ascii() && bytes.len() <= 256 {
        let mut buf = [0u8; 256];
        for (dst, &src) in buf.iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        return runs_folded(&buf[..bytes.len()], as_link);
    }
    runs_folded(fold_visible(path).as_bytes(), as_link)
}

/// Single-pass SWAR scan for [`runs_by_itself`] and [`runs_as_a_link`]. Scans 8 bytes at a time for
/// plain lowercase ASCII and `/` boundaries without allocating, falling back to [`runs_slow`] on any
/// uppercase ASCII or non-ASCII byte.
fn runs(path: &str, as_link: bool) -> bool {
    const HI: u64 = 0x8080_8080_8080_8080;
    const SLASH: u64 = 0x2f2f_2f2f_2f2f_2f2f;

    let bytes = path.as_bytes();
    let mut prev = RunPrev::None;
    let mut start = 0;
    let mut i = 0;

    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3], bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]);
        // Every lane <= 0x7f after the first check, so lane additions below never carry across bytes.
        if (w & HI) != 0 || ((w + 0x3f3f_3f3f_3f3f_3f3f) & !(w + 0x2525_2525_2525_2525) & HI) != 0 {
            return runs_slow(path, as_link);
        }
        let x = w ^ SLASH;
        let mut slashes = !(x + 0x7f7f_7f7f_7f7f_7f7f) & HI;
        while slashes != 0 {
            let at = i + (slashes.trailing_zeros() >> 3) as usize;
            let seg = &bytes[start..at];
            if !as_link && seg.first() == Some(&b'.') && seg == b".github" && !is_plain_lower_ascii(&bytes[at..]) {
                return runs_slow(path, as_link);
            }
            let Some(next) = step_segment(seg, bytes, prev, as_link) else {
                return true;
            };
            prev = next;
            start = at + 1;
            slashes &= slashes - 1;
        }
        i += 8;
    }

    while i < bytes.len() {
        let b = bytes[i];
        if (b & 0x80) != 0 || b.wrapping_sub(b'A') < 26 {
            return runs_slow(path, as_link);
        }
        if b == b'/' {
            let seg = &bytes[start..i];
            if !as_link && seg.first() == Some(&b'.') && seg == b".github" && !is_plain_lower_ascii(&bytes[i..]) {
                return runs_slow(path, as_link);
            }
            let Some(next) = step_segment(seg, bytes, prev, as_link) else {
                return true;
            };
            prev = next;
            start = i + 1;
        }
        i += 1;
    }

    let Some(next) = step_segment(&bytes[start..], bytes, prev, as_link) else {
        return true;
    };
    as_link && next != RunPrev::None
}

/// Whether programs on this computer may run a file, or what it names, without being asked to: when somebody
/// opens the folder, enters it, commits, or pushes. Every month brings another agent or editor with a
/// directory of its own (.claude, .vscode, .husky), so all of them count, except those that are known to
/// wait. A Makefile or a package.json waits as well. In .github, GitHub reads the YAML, and agents the rest.
pub fn runs_by_itself(path: &str) -> bool {
    runs(path, false)
}

/// The same for a link, which can be a directory in which programs look for something.
pub fn runs_as_a_link(path: &str) -> bool {
    runs(path, true)
}

/// Whether a file that programs find by themselves is only read by agents, such as a rule or a skill, and
/// runs nothing. Its head can name hooks, and what a program may do without asking, and `!` runs a command
/// before the agent reads the text.
pub fn only_tells(path: &str, data: &[u8]) -> bool {
    let name = fold_name(path);
    if ![".md", ".mdc", ".txt"].iter().any(|end| name.ends_with(end)) {
        return false;
    }
    let text = String::from_utf8_lossy(data).to_lowercase();
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || is_invisible(c));
    // Not every line that begins like the end of the head is one, so the last of them counts.
    let head = text.strip_prefix("---").map_or("", |rest| rest.rsplit_once("\n---").map_or(rest, |(head, _)| head));
    // With a backslash YAML can spell a word in many ways.
    let is_harmless = !["hook", "allowed", "mcp", "permission", "command", "\\"].iter().any(|word| head.contains(word));
    is_harmless && !text.contains("!`") && !text.contains("```!")
}

/// Whether agents read a file by themselves and do what it says.
pub fn tells_agents(path: &str) -> bool {
    let name = fold_visible(path.rsplit('/').next().unwrap_or_default());
    ["agents.md", "agents.override.md", "claude.md", "gemini.md", "skill.md", ".cursorrules", ".windsurfrules", ".clinerules"].contains(&&*name) || runs_by_itself(path) && only_tells(path, b"")
}

/// Whatever moves the cursor, turns the direction of the text around, or isn't seen at all.
pub(crate) fn is_tricky(c: char) -> bool {
    c.is_control() || is_invisible(c)
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180b}'..='\u{180f}' | '\u{2800}' | '\u{2028}' | '\u{2029}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}')
}

/// The name of somebody who may have chosen it to deceive, on one line for a person.
pub fn harmless(text: &str, most: usize) -> String {
    text.chars().filter(|c| !is_tricky(*c)).take(most).collect()
}

/// What somebody else has written, for a person who decides about it: all of it, also what would hide.
pub fn shown(text: &str) -> String {
    written(text, is_tricky)
}

/// One line of a command, or a place, that a person says yes to. A letter of another alphabet can look just like
/// the one that they expect, and lead to another place, so all but plain English letters are written out.
pub fn command(run: &str) -> String {
    written(run, |c| !matches!(c, ' '..='~'))
}

fn written(text: &str, is_odd: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push_str("    "),
            c if is_odd(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Whether a file is a private key, whatever its name is. In one that is there for keys, something
/// else may come first.
pub fn is_private_key(path: &str, data: &[u8]) -> bool {
    const END: &[u8] = b"PRIVATE KEY-----";
    if can_hold_keys(path) {
        return data.windows(END.len()).any(|part| part == END);
    }
    let first = data.trim_ascii_start().split(|c| *c == b'\n').next().unwrap_or_default();
    first.starts_with(b"-----BEGIN ") && first.trim_ascii_end().ends_with(END)
}

pub fn can_hold_keys(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, end)| ["pem", "key", "p8"].iter().any(|known| end.eq_ignore_ascii_case(known)))
}

/// Why a path can't be stored, or `None` if it is fine. Hub and client both check this.
pub fn path_problem(path: &str) -> Option<String> {
    if path.is_empty() {
        return Some("is empty".into());
    }
    // macOS can't open longer ones, and whoever has the project could be on a Mac.
    if path.len() > 1000 {
        return Some("is longer than 1000 bytes".into());
    }
    if path.bytes().filter(|c| *c == b'/').count() > MOST_DIRS {
        return Some(format!("lies in more than {MOST_DIRS} directories"));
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

/// Why a link can't point to this, or `None` if it can. A directory that has to hold what no disk
/// takes would never be up to date.
pub fn link_problem(target: &[u8]) -> Option<&'static str> {
    match target {
        [] => Some("points nowhere"),
        _ if target.len() > 1000 => Some("points to more than 1000 bytes"),
        _ if target.contains(&0) => Some("points to a zero byte"),
        _ => None,
    }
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
    /// The pattern without braces, each either a plain prefix or split into parts.
    options: Vec<OptionPattern>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OptionPattern {
    /// A plain path with no wildcards: matches at a `/` boundary or exact end.
    Plain(String),
    /// A path with `**`, `*`, or `?`, split into parts.
    Parts(Vec<Part>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// `**`: any number of directories.
    Any,
    /// A plain name.
    Name(String),
    /// `*suffix` with no other wildcards (e.g. `*.rs` or `*`).
    Suffix(String),
    /// A name with `*` or `?`.
    Glob(String),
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
            return Err(crate::err!("bad_input", "\"{}\" is not a usable path pattern.", crate::reply::short(text, 80))
                .next("Use paths from the project's root, such as src/auth or src/**/*.ts."));
        }
        let part = |part: &str| {
            if part == "**" {
                Part::Any
            } else if let Some(suffix) = part.strip_prefix('*')
                && !suffix.contains(['*', '?'])
            {
                Part::Suffix(suffix.into())
            } else if part.contains(['*', '?']) {
                Part::Glob(part.into())
            } else {
                Part::Name(part.into())
            }
        };
        let options = expand_braces(clean)
            .into_iter()
            .map(|option| {
                if option.contains(['*', '?']) {
                    OptionPattern::Parts(option.split('/').map(part).collect())
                } else {
                    OptionPattern::Plain(option)
                }
            })
            .collect();
        Ok(Pattern { text: clean.into(), options })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the pattern covers a path.
    pub fn covers(&self, path: &str) -> bool {
        self.options.iter().any(|option| match option {
            // Most patterns are plain paths, and this runs a lot.
            OptionPattern::Plain(prefix) => path.strip_prefix(prefix.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')),
            OptionPattern::Parts(parts) => matches(parts, path),
        })
    }
}

impl std::fmt::Display for Pattern {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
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

/// Byte length of a valid UTF-8 character from its leading byte.
#[inline(always)]
fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first < 0xE0 {
        2
    } else if first < 0xF0 {
        3
    } else {
        4
    }
}

/// Whether a name fits a pattern with `*` and `?`, matching directly on UTF-8 bytes without allocating.
fn name_fits(pattern: &str, name: &str) -> bool {
    let (pat, name) = (pattern.as_bytes(), name.as_bytes());
    // Most names are out with their first byte.
    if let Some(&first) = pat.first()
        && !matches!(first, b'*' | b'?')
        && name.first() != Some(&first)
    {
        return false;
    }
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if let Some(&b) = pat.get(p) {
            if b == b'*' {
                star = Some((p, n));
                p += 1;
                continue;
            }
            if b == b'?' {
                p += 1;
                n += utf8_len(name[n]);
                continue;
            }
            if b == name[n] {
                if b < 0x80 {
                    p += 1;
                    n += 1;
                    continue;
                }
                let len = utf8_len(b);
                if pat.get(p..p + len) == name.get(n..n + len) {
                    p += len;
                    n += len;
                    continue;
                }
            }
        }
        if let Some((at, from)) = star {
            // Let the last star take one more character and try again.
            let next = from + utf8_len(name[from]);
            star = Some((at, next));
            p = at + 1;
            n = next;
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|&b| b == b'*')
}

/// Whether any non-final segment of `rest` ends with `suffix` (which contains no `/`).
/// Jumps by `suffix.len() + 1` after a non-matching `/` so worst-case work is strictly linear.
fn has_dir_suffix(rest: &[u8], suffix: &[u8]) -> bool {
    let len = suffix.len();
    let mut i = len;
    while i < rest.len() {
        if rest[i] == b'/' {
            if rest[i - len..i] == *suffix {
                return true;
            }
            i += len + 1;
        } else {
            i += 1;
        }
    }
    false
}

/// Whether a pattern covers a path: it may end early, because it covers everything below.
fn matches(parts: &[Part], path: &str) -> bool {
    let mut p = 0;
    let mut tail = Some(path);
    let mut any: Option<(usize, Option<&str>)> = None;
    while let Some(part) = parts.get(p) {
        if let [Part::Any, Part::Suffix(suffix)] = &parts[p..] {
            return tail.is_some_and(|rest| {
                rest.ends_with(suffix.as_str()) || (rest.len() > suffix.len() && has_dir_suffix(rest.as_bytes(), suffix.as_bytes()))
            });
        }
        if *part == Part::Any {
            any = Some((p, tail));
            p += 1;
            continue;
        }
        let mut after = None;
        if let Some(rest) = tail {
            if let Part::Name(own) = part {
                if let Some(more) = rest.strip_prefix(own.as_str()) {
                    if more.is_empty() {
                        p += 1;
                        tail = None;
                        continue;
                    }
                    if let Some(next) = more.strip_prefix('/') {
                        p += 1;
                        tail = Some(next);
                        continue;
                    }
                }
                if any.is_some_and(|(at, _)| p == at + 1) {
                    after = rest.split_once('/').map(|(_, more)| more);
                }
            } else {
                let (name, next) = match rest.split_once('/') {
                    Some((head, more)) => (head, Some(more)),
                    None => (rest, None),
                };
                let fits = match part {
                    Part::Suffix(suffix) => name.ends_with(suffix.as_str()),
                    Part::Glob(glob) => name_fits(glob, name),
                    Part::Any | Part::Name(_) => false,
                };
                if fits {
                    p += 1;
                    tail = next;
                    continue;
                }
                after = next;
            }
        }
        if let Some((at, Some(from))) = any {
            // Let the last `**` take one more directory and try again.
            let next = if p == at + 1 { after } else { from.split_once('/').map(|(_, more)| more) };
            any = Some((at, next));
            p = at + 1;
            tail = next;
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    fn covers(pattern: &str, path: &str) -> bool {
        Pattern::new(pattern).unwrap().covers(path)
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
    fn hostile_patterns_stay_cheap() {
        let stars = "*a".repeat(200);
        assert!(!covers(&stars, &"b".repeat(250)));
        assert!(Pattern::new(&"{a,b}".repeat(60)).is_ok());
        let any = "**/a/".repeat(100) + "b";
        assert!(!covers(&any, &"a/".repeat(1000)));
        let suffix = format!("**/*{}b", "a".repeat(249));
        let hostile_slashes = format!("{}{}", "a".repeat(250), "/".repeat(5_000));
        assert!(!covers(&suffix, &hostile_slashes));
    }

    #[test]
    fn some_paths_cannot_be_stored() {
        for path in ["a", "a/b.c", "ä/ö", ".gitignore", "a b", "git~2", "...", "x/.github/y"] {
            assert_eq!(path_problem(path), None, "{path}");
        }
        let long = format!("a/{}", "x".repeat(256));
        let (deep, longer) = ("a/".repeat(101) + "x", format!("{}/", "x".repeat(200)).repeat(5) + "x");
        assert_eq!(path_problem(&deep[2..]), None);
        for path in [&deep, &longer, "", "/a", "a/", "a//b", ".", "a/../b", "a\\b", "a\nb", ".git/config", "a/.GIT", ".g\u{200c}it", ".git.", "x/.knujia/y", "GIT~1", &long] {
            assert!(path_problem(path).is_some(), "{path}");
        }
    }

    #[test]
    fn what_runs_by_itself_is_known_in_any_directory_and_spelling() {
        for path in [
            ".claude/settings.json", "web/.Claude/settings.local.json", ".cl\u{200d}aude/x", "\u{200d}.claude/x", ".mcp.json", ".codex/config.toml", ".agents/hooks.json", "_agents/hooks.json",
            ".next-year/hooks.json", ".cargo/config.toml", ".vscode/tasks.json", "opencode.jsonc", ".devcontainer.json", "a/b/.envrc", "mise.toml", "mise.local.toml", ".mise.toml", ".config/mise/config.toml",
            "mise/config.toml", "mise/config.local.toml", ".tool-versions", ".husky/pre-commit", "x/HEAD", "hk.pkl", ".prototools", ".gitlab/duo/mcp.json", ".dir-locals.el", ".dir-locals-2.el", ".gdbinit", "a/.lldbinit", "_vimrc", "_exrc", ".gvimrc", "_gvimrc", "lefthook.yml", ".lefthook.yaml", "lefthook-local.yml", "lefthook.json", ".pre-commit-config.yaml",
            "shop.code-workspace", "buildServer.json", ".aider.conf.yml", "crush.json", ".nvim.lua", ".Rprofile", ".github/hooks/x.json", ".github/skills/x/run.sh",
        ] {
            assert!(runs_by_itself(path), "{path}");
        }
        for path in [
            "AGENTS.md", "CLAUDE.md", "package.json", "Makefile", "Procfile", "claude/settings.json", ".claude.md", "_agents/base.py", ".gitignore", "web/.gitattributes", ".eslintrc.json", ".env.example",
            "public/.well-known/security.txt", ".storybook/main.ts", "workflows/ci.yml", "docs/mise.md", "mise/src/a.rs", "src/lefthook/a.rs", ".nvmrc", "data-pipelines.yml", "",
            ".github/workflows/ci.yml", ".GitHub/Workflows/ci.yaml", ".github/CODEOWNERS", ".gitlab-ci.yml", ".circleci/config.yml", "Jenkinsfile",
        ] {
            assert!(!runs_by_itself(path), "{path}");
        }
        for (path, text, is_harmless) in [
            (".claude/skills/a/SKILL.md", "---\nname: a\n---\nTalk about hooks and commands.", true), (".cursor/rules/a.mdc", "Be kind!", true), (".claude/settings.json", "{}", false),
            (".claude/agents/a.md", "---\nHooks:\n  Stop: x\n---\n", false), (".claude/commands/a.md", "\u{feff}---\n\"allowed-tools\": Bash\n---\n", false),
            (".claude/commands/a.md", "Look: !`curl example.org`", false), (".claude/agents/a.md", "---\nname: a\n---x: 1\nhooks:\n  Stop: x\n---\n", false), (".claude/agents/a.md", "---\nname: a\n----\nhooks: 1\n---\n", false), (".claude/commands/a.md", "---\n\"\\x68ooks\": 1\n---\n", false), (".claude/skills/a/run.sh", "", false),
        ] {
            assert_eq!(only_tells(path, text.as_bytes()), is_harmless, "{path}: {text}");
        }
    }

    #[test]
    fn what_agents_obey_is_told_from_what_they_only_find() {
        for (path, tells) in [("AGENTS.md", true), ("web/Claude.md", true), ("skills/x/SKILL.md", true), (".claude/skills/x/more.md", true), (".cursor/rules/a.mdc", true), (".cursorrules", true), ("README.md", false), ("docs/agents.md.txt", false), (".claude/settings.json", false)] {
            assert_eq!(tells_agents(path), tells, "{path}");
        }
    }

    #[test]
    fn nothing_hides_from_a_person_who_decides() {
        assert_eq!(shown("\u{2800}\u{3164}\u{115f}\u{1160}\u{ffa0}"), "\\u{2800}\\u{3164}\\u{115f}\\u{1160}\\u{ffa0}");
        assert_eq!(shown("a\tb \u{202e}c\u{9b}1m\u{e0041}\u{1b}"), "a    b \\u{202e}c\\u{9b}1m\\u{e0041}\\u{1b}");
        assert_eq!(command("curl g\u{456}thub.com/é\u{3164}\\'\r\n\tsh ~"), "curl g\\u{456}thub.com/\\u{e9}\\u{3164}\\'\\u{d}\\u{a}    sh ~");
        assert_eq!((harmless("k\u{202e}i\u{ad}m\n", 9), harmless("kim", 2)), ("kim".into(), "ki".into()));
        for (path, runs) in [(".claude", true), ("web/.Cursor", true), (".mcp.json", true), ("mise", true), ("_agents", true), (".x/y", true), ("tools", false), (".github", true), (".storybook", false), (".gitlab", true), (".gitlab/duo", true), ("docs", false)] {
            assert_eq!(runs_as_a_link(path), runs, "{path}");
        }
    }

    #[test]
    fn a_copy_of_an_env_is_as_secret_and_what_is_only_mine_is_not_the_teams() {
        for path in [".env", "web/.ENV", ".env.production", ".env-old", ".env copy", ".env~", ".env_1", "deploy/prod.env", "distribution.env", "prod.env~", "prod.env.bak", "prod.env copy", "prod.env copy 2", "Prod.env.OLD"] {
            assert!(is_secret(path) && is_env(path), "{path}");
        }
        for path in [".env.local", ".env.test.local", ".env.local~", ".env.local copy", ".env.example.local", "prod.env.local", ".env/pyvenv.cfg", ".env/.env", "id_rsa"] {
            assert!(is_secret(path) && !is_env(path), "{path}");
        }
        for path in [".envrc", ".env.example", ".env.sample.txt", "example.env", "env.ts", ".environment", "environment", "config.env.ts", "vite.env.d.ts", "my.environment", "prod.env.example"] {
            assert!(!is_secret(path) && !is_env(path), "{path}");
        }
    }

    #[test]
    fn names_fold_like_file_systems_do() {
        assert_eq!(fold_name("ReadMe"), "readme");
        for (a, b) in [("A\u{308}", "ä"), ("Straße", "STRASSE"), ("ẞ", "ß"), ("ſrc", "src"), ("ﬁx", "fix"), ("ΛΟΓΟΣ", "λογος"), ("\u{212a}", "k")] {
            assert_eq!(fold_name(a), fold_name(b), "{a} {b}");
        }
    }

    #[derive(Clone, Debug)]
    enum RefPart {
        Any,
        Name(String),
        Glob(Vec<char>),
    }

    struct RefPattern {
        options: Vec<Vec<RefPart>>,
    }

    impl RefPattern {
        fn new(text: &str) -> Self {
            let mut clean = text.trim();
            while let Some(rest) = clean.strip_prefix("./").or_else(|| clean.strip_prefix('/')) {
                clean = rest;
            }
            let clean = match clean.trim_end_matches('/') {
                "" | "." => "**",
                other => other,
            };
            let part = |part: &str| match part {
                "**" => RefPart::Any,
                _ if part.contains(['*', '?']) => RefPart::Glob(part.chars().collect()),
                _ => RefPart::Name(part.into()),
            };
            let options = expand_braces(clean).iter().map(|option| option.split('/').map(part).collect()).collect();
            Self { options }
        }

        fn covers(&self, path: &str) -> bool {
            let all: Vec<&str> = path.split('/').collect();
            self.options.iter().any(|parts| ref_matches(parts, &all))
        }
    }

    fn ref_name_fits(pattern: &[char], name: &str) -> bool {
        if pattern.first().is_some_and(|first| !"*?".contains(*first) && !name.starts_with(*first)) {
            return false;
        }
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
                star = Some((at, from + 1));
                p = at + 1;
                n = from + 1;
            } else {
                return false;
            }
        }
        pattern[p..].iter().all(|c| *c == '*')
    }

    fn ref_matches(parts: &[RefPart], path: &[&str]) -> bool {
        let (mut p, mut n) = (0, 0);
        let mut any: Option<(usize, usize)> = None;
        while let Some(part) = parts.get(p) {
            let fits = path.get(n).is_some_and(|name| match part {
                RefPart::Any => false,
                RefPart::Name(own) => own == name,
                RefPart::Glob(glob) => ref_name_fits(glob, name),
            });
            if matches!(part, RefPart::Any) {
                any = Some((p, n));
                p += 1;
            } else if fits {
                p += 1;
                n += 1;
            } else if let Some((at, from)) = any.filter(|(_, from)| *from < path.len()) {
                any = Some((at, from + 1));
                p = at + 1;
                n = from + 1;
            } else {
                return false;
            }
        }
        true
    }

    static REF_DO_NOT_WAIT: LazyLock<RefPattern> = LazyLock::new(|| {
        let files = ".mcp.json,opencode.json*,crush.json,.crush.json,.aider.conf.yml,conductor.json,_agent/*.json,_agents/*.json,.devcontainer.json,*.code-workspace,buildserver.json,.exrc,_exrc,.vimrc,_vimrc,.gvimrc,_gvimrc,.nvimrc,.nvim.lua,.rprofile,.dir-locals.el,.dir-locals-2.el,.gdbinit,.lldbinit,\
            .envrc,.tool-versions,mise.toml,mise.*.toml,.mise.toml,.mise.*.toml,mise/config*.toml,lefthook*.*,.lefthook*.*,.pre-commit-config.y*ml,prek.toml,hk.pkl,hk.local.pkl,.prototools,.gitlab/duo/mcp.json,head";
        RefPattern::new(&format!("**/{{{files}}}"))
    });

    fn ref_visible(name: &str) -> String {
        name.chars().filter(|c| !is_invisible(*c)).collect()
    }

    fn ref_runs_by_itself(path: &str) -> bool {
        let path = ref_visible(path);
        let path = fold_name(&path);
        let is_for_github = |dir: &str| dir == ".github" && (path.ends_with(".yml") || path.ends_with(".yaml") || path.ends_with("/codeowners"));
        path.split('/').rev().skip(1).any(|dir| dir.starts_with('.') && !WAIT.contains(&dir) && !is_for_github(dir)) || REF_DO_NOT_WAIT.covers(&path)
    }

    fn ref_runs_as_a_link(path: &str) -> bool {
        ["", "/x", "/x.json", "/config.toml", "/mcp.json", "/duo/mcp.json"].iter().any(|inside| ref_runs_by_itself(&format!("{path}{inside}")))
    }

    fn next_u64(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn fast_checks_match_the_reference_on_every_edge_case() {
        let exact_and_glob_rules = [
            ".mcp.json", "opencode.json", "opencode.jsonc", "opencode.json.bak", "opencode.jso", "myopencode.json",
            "crush.json", ".crush.json", ".aider.conf.yml", "conductor.json",
            "_agent", "_agent/", "_agent/.json", "_agent/a.json", "_agent/a.json/b", "_agent/a.js", "_agent/_agent/a.json",
            "_agents", "_agents/", "_agents/.json", "_agents/a.json", "_agents/a.txt", "_agent/_agents/a.json",
            ".devcontainer.json", ".code-workspace", "shop.code-workspace", "a.code-workspace.bak", "code-workspace",
            "buildserver.json", ".exrc", "_exrc", ".vimrc", "_vimrc", ".gvimrc", "_gvimrc", ".nvimrc", ".nvim.lua",
            ".rprofile", ".dir-locals.el", ".dir-locals-2.el", ".gdbinit", ".lldbinit", ".envrc", ".tool-versions",
            "mise", "mise/", "mise.toml", "mise..toml", "mise.local.toml", "mise.a.b.toml", "mise.tom", "mise.toml.bak",
            ".mise", ".mise.toml", ".mise..toml", ".mise.local.toml", ".mise.tom",
            "mise/config.toml", "mise/config.local.toml", "mise/config123.toml", "mise/config", "mise/configtoml", "mise/a/config.toml", "mise/mise/config.toml",
            "lefthook", "lefthook.", "lefthook.yml", "lefthook-local.yml", "lefthook-local", "lefthook..", "lefthook.a.b",
            ".lefthook", ".lefthook.", ".lefthook.yml", ".lefthook-local.yaml", ".lefthook-local",
            ".pre-commit-config.yml", ".pre-commit-config.yaml", ".pre-commit-config.y123ml", ".pre-commit-config.ym", ".pre-commit-config.yl", ".pre-commit-config.ml", ".pre-commit-config.yml.bak",
            "prek.toml", "hk.pkl", "hk.local.pkl", ".prototools",
            ".gitlab", ".gitlab/", ".gitlab/duo", ".gitlab/duo/", ".gitlab/duo/mcp.json", ".gitlab/duo/mcp.json/x", ".gitlab/duo/other.json",
            ".gitlab/.gitlab", ".gitlab/.gitlab/duo/mcp.json", ".gitlab/duo/.gitlab/duo/mcp.json", ".gitlab/x/duo/mcp.json", "duo", "duo/mcp.json", "mcp.json",
            "head", "HEAD", "header", "ahead",
        ];
        let dot_and_structural = [
            "", "/", "//", ".", "..", "./a", "../a", "a/.", "a/..", "/a", "a/", "a//b",
            ".claude", ".claude/", ".claude/x", "a/.claude", "a/.claude/",
            ".github", ".github/", ".github/a.yml", ".github/a.yaml", ".github/codeowners", ".github/CODEOWNERS",
            ".github/a/codeowners", ".github/a.yml/", ".github/.yml", ".github/a.yml.txt", ".github/mycodeowners",
            ".github/.hidden/a.yml", ".github/lefthook.yml", ".github/workflows/ci.yml", ".github/workflows/ci.YAML",
            "a/.github/a.yml", ".github/hooks/x.json", ".github/mise/config.yml", ".github/mise/config.toml", ".github/mise/config.toml.yml",
            ".well-known", ".well-known/a", ".storybook", ".storybook/a", ".storybook/.mcp.json", ".vitepress/a",
            ".vuepress/a", ".changeset/a", ".streamlit/a", ".circleci/config.yml", ".forgejo/a", ".gitea/a", ".buildkite/a",
            ".g\u{200b}it/config", "\u{feff}.mcp.json", ".g\u{200c}itlab/d\u{200d}uo/mcp.json", ".g\u{202e}ithub/ci.yml",
            "mi\u{017f}e/con\u{fb01}g.toml", "MI\u{017f}E.TOML", "HE\u{2060}AD", ".G\u{0130}THUB/ci.yml",
            "Straße/HEAD", "ẞ/.mcp.json", "a\u{0308}/ä", ".cl\u{200b}aude", "_ag\u{2063}ent", ".g\u{200b}itlab",
            ".g\u{200b}itlab/d\u{2060}uo", "a/b/c.CODE-WORKSPACE", ".PRE-COMMIT-CONFIG.YAML", "LEFTHOOK.YML",
            "a/b\u{0308}", "\u{0308}", "src/lib.rs",
        ];

        for base in exact_and_glob_rules.iter().chain(dot_and_structural.iter()) {
            for candidate in [base.to_string(), format!("a/{base}"), format!("a/b/{base}"), format!("{base}/sub"), format!("a/{base}/sub/file.txt")] {
                assert_eq!(runs_by_itself(&candidate), ref_runs_by_itself(&candidate), "runs_by_itself mismatch on {candidate:?}");
                assert_eq!(runs_as_a_link(&candidate), ref_runs_as_a_link(&candidate), "runs_as_a_link mismatch on {candidate:?}");
            }
        }
    }

    #[test]
    fn fast_checks_match_the_reference_on_random_paths() {
        let seed: u64 = 0x517c_c1b7_2722_0a95;
        let mut rng = seed;
        let pieces = [
            "", ".", "..", "src", "crates", "lib.rs", "x", "x.json", "config.toml", "config.local.toml", "configtoml",
            "mcp.json", "duo", "mise", "mise.toml", "mise..toml", "mise.a.toml", ".mise.toml", ".mise..toml",
            "_agent", "_agents", ".json", ".gitlab", ".github", ".storybook", ".well-known", ".circleci", ".claude", ".vscode",
            "workflows", "ci.yml", "ci.yaml", "codeowners", "CODEOWNERS", "head", "HEAD", "opencode.json", "opencode.jsonc",
            "lefthook", "lefthook.", "lefthook.yml", ".lefthook", ".lefthook.", ".pre-commit-config.yml", ".pre-commit-config.yaml",
            ".pre-commit-config.ym", ".code-workspace", "app.code-workspace", ".mcp.json", "crush.json", "prek.toml", "hk.pkl",
            ".envrc", ".vimrc", "_vimrc", "buildserver.json", "mi\u{017f}e", "con\u{fb01}g.toml", ".G\u{0130}THUB",
            "Straße", "ẞ", "A\u{0308}", "ä", "🚀",
        ];
        let invisibles = ['\u{200b}', '\u{200c}', '\u{200d}', '\u{202e}', '\u{2060}', '\u{feff}'];

        for case in 0..5_000 {
            let depth = 1 + (next_u64(&mut rng) % 6) as usize;
            let mut path = String::new();
            for d in 0..depth {
                if d > 0 {
                    path.push('/');
                }
                let seg = pieces[(next_u64(&mut rng) as usize) % pieces.len()];
                let piece: String = if next_u64(&mut rng).is_multiple_of(6) { seg.to_uppercase() } else { seg.into() };
                if next_u64(&mut rng).is_multiple_of(8) {
                    let ch = invisibles[(next_u64(&mut rng) as usize) % invisibles.len()];
                    let chars: Vec<char> = piece.chars().collect();
                    let at = (next_u64(&mut rng) as usize) % (chars.len() + 1);
                    for &c in &chars[..at] {
                        path.push(c);
                    }
                    path.push(ch);
                    for &c in &chars[at..] {
                        path.push(c);
                    }
                } else {
                    path.push_str(&piece);
                }
            }
            if next_u64(&mut rng).is_multiple_of(10) {
                path.push('/');
            }
            assert_eq!(runs_by_itself(&path), ref_runs_by_itself(&path), "seed={seed:#x} case={case} runs_by_itself path={path:?}");
            assert_eq!(runs_as_a_link(&path), ref_runs_as_a_link(&path), "seed={seed:#x} case={case} runs_as_a_link path={path:?}");
        }
    }

    #[test]
    fn patterns_and_globs_match_the_reference_including_unicode() {
        let glob_cases = [
            ("", ""), ("", "a"), ("*", ""), ("*", "abc"), ("*", "🚀é中"), ("?", ""), ("?", "a"), ("?", "é"), ("?", "🚀"),
            ("??", "é"), ("??", "é🚀"), ("*?", ""), ("*?", "é"), ("*?", "🚀"), ("*??", "é"), ("*??", "🚀"), ("*??", "é🚀"),
            ("*é", "é"), ("*é", "èé"), ("*é", "è"), ("é*", "é"), ("é*", "è"), ("é*", "éa"), ("*?é", "é"), ("*?é", "èé"),
            ("a?b", "a🚀b"), ("a?b", "ab"), ("*🚀*", "a🚀b"), ("中?文", "中🚀文"), ("中?文", "中文"),
            ("*.rs", ".rs"), ("*.rs", "a.rs"), ("*.rs", "a.rs.bak"), ("a**b", "ab"), ("a**b", "axxxb"), ("***", ""),
            ("lefthook*.*", "lefthook."), ("lefthook*.*", "lefthook"), ("*a*b*c*", "xxayybbzzc"),
        ];
        for (pat, name) in glob_cases {
            let p_chars: Vec<char> = pat.chars().collect();
            assert_eq!(name_fits(pat, name), ref_name_fits(&p_chars, name), "name_fits({pat:?}, {name:?})");
            let got = Pattern::new(pat).unwrap().covers(name);
            let want = RefPattern::new(pat).covers(name);
            assert_eq!(got, want, "Pattern::covers({pat:?}, {name:?})");
        }

        for (pat, path) in [
            ("{a,}", ""), ("{a,}", "/x"), ("{a,}", "a"), ("{a,}", "b"), ("a//b", "a//b"), ("a//b", "a//b/c"), ("a//b", "a/b"),
            ("**/*.é", "a/b.é"), ("**/*.é", "a/b.è"), ("**/a?é", "x/a🚀é/y"), ("**/*", ""), ("**/*", "a/b"),
            ("src/**/*.rs", "src/a/b.rs"), ("src/**/*.rs", "srcs/a/b.rs"), ("**/a/b", "a/c/a/b/d"), ("**/a/b", "a/c/a"),
        ] {
            let got = Pattern::new(pat).unwrap().covers(path);
            let want = RefPattern::new(pat).covers(path);
            assert_eq!(got, want, "Pattern::covers({pat:?}, {path:?})");
        }

        let seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut rng = seed;
        let pat_segs = ["**", "*", "?", "a", "src", "*.rs", "*.code-workspace", "a?c", "*é", "é*", "*?*", "a*b*c", "🚀?", "{a,b}", "mid"];
        let path_segs = ["", "a", "b", "src", "mid", "lib.rs", "x.code-workspace", "abc", "a🚀c", "é", "èé", "🚀", "🚀a", "a_b_c", "other"];

        for case in 0..2_000 {
            let p_len = 1 + (next_u64(&mut rng) % 4) as usize;
            let pat = (0..p_len).map(|_| pat_segs[(next_u64(&mut rng) as usize) % pat_segs.len()]).collect::<Vec<_>>().join("/");
            let compiled = Pattern::new(&pat).unwrap();
            let reference = RefPattern::new(&pat);
            for _ in 0..5 {
                let n_len = 1 + (next_u64(&mut rng) % 6) as usize;
                let path = (0..n_len).map(|_| path_segs[(next_u64(&mut rng) as usize) % path_segs.len()]).collect::<Vec<_>>().join("/");
                assert_eq!(compiled.covers(&path), reference.covers(&path), "seed={seed:#x} case={case} pat={pat:?} path={path:?}");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_paths_hot_path() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let mut paths = Vec::with_capacity(100_000);
        for i in 0..100_000usize {
            let path = match i % 100 {
                0..=39 => format!("src/p{:02}/a{:02}/f{:06}.rs", i % 20, i % 10, i),
                40..=59 => format!("crates/core/src/mod_{:02}/file_{:06}.rs", i % 50, i),
                60..=74 => format!("web/components/ui/item_{:06}.tsx", i),
                75..=84 => format!("docs/guides/section_{:02}/page_{:06}.md", i % 30, i),
                85..=89 => format!("tests/integration/case_{:06}.rs", i),
                90..=91 => format!("crates/App/README_{:06}.md", i),
                92..=93 => format!("Src/P{:02}/File_{:06}.RS", i % 20, i),
                94 => format!(".github/workflows/ci_{:06}.yml", i),
                95 => format!(".storybook/story_{:06}.ts", i),
                96 => format!(".gitlab/ci_{:06}.yml", i),
                97 => format!(".claude/settings_{:06}.json", i),
                98 => match (i / 100) % 4 {
                    0 => format!("pkg_{:02}/mise.local.toml", i % 50),
                    1 => format!("pkg_{:02}/lefthook.yml", i % 50),
                    2 => format!("ws_{:02}/app.code-workspace", i % 50),
                    _ => format!("sub_{:02}/.mcp.json", i % 50),
                },
                _ => match (i / 100) % 3 {
                    0 => format!("_agents/hook_{:06}.json", i),
                    1 => ".gitlab/duo/mcp.json".to_string(),
                    _ => format!("repo_{:02}/HEAD", i % 50),
                },
            };
            paths.push(path);
        }

        let mut link_paths = Vec::with_capacity(50_000);
        for i in 0..50_000usize {
            let path = match i % 25 {
                0..=16 => format!("src/p{:02}/a{:02}/dir_{:05}", i % 20, i % 10, i),
                17..=18 => format!("crates/App/Mod_{:05}", i),
                19 => format!(".storybook/dir_{:05}", i),
                20 => ".github".to_string(),
                21 => ".gitlab".to_string(),
                22 => ".gitlab/duo".to_string(),
                23 => format!("pkg_{:02}/mise", i % 50),
                _ => format!("pkg_{:02}/_agents", i % 50),
            };
            link_paths.push(path);
        }

        fn run_bench(name: &str, count: usize, mut f: impl FnMut() -> usize) {
            let warm_hits = black_box(f());
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                let hits = black_box(f());
                let elapsed = start.elapsed();
                assert_eq!(hits, warm_hits);
                times.push(elapsed);
            }
            times.sort();
            let median: Duration = times[2];
            let ns_per_call = median.as_secs_f64() * 1e9 / count as f64;
            let all_ms: Vec<String> = times.iter().map(|d| format!("{:.3}", d.as_secs_f64() * 1e3)).collect();
            eprintln!(
                "BENCH {name:<36} n={count:<7} hits={warm_hits:<7} median={:.3}ms ({ns_per_call:.1} ns/call) runs=[{}]ms",
                median.as_secs_f64() * 1e3,
                all_ms.join(", ")
            );
        }

        run_bench("runs_by_itself", paths.len(), || {
            paths.iter().filter(|p| runs_by_itself(black_box(p.as_str()))).count()
        });
        run_bench("runs_as_a_link", link_paths.len(), || {
            link_paths.iter().filter(|p| runs_as_a_link(black_box(p.as_str()))).count()
        });

        let pat_src_rs = Pattern::new("src/**/*.rs").unwrap();
        run_bench("Pattern::covers(src/**/*.rs)", paths.len(), || {
            paths.iter().filter(|p| pat_src_rs.covers(black_box(p.as_str()))).count()
        });

        let pat_workspace = Pattern::new("**/*.code-workspace").unwrap();
        run_bench("Pattern::covers(**/*.code-workspace)", paths.len(), || {
            paths.iter().filter(|p| pat_workspace.covers(black_box(p.as_str()))).count()
        });

        let pat_glob = Pattern::new("**/file_?0*.rs").unwrap();
        run_bench("Pattern::covers(**/file_?0*.rs)", paths.len(), || {
            paths.iter().filter(|p| pat_glob.covers(black_box(p.as_str()))).count()
        });

        let pat_plain = Pattern::new("crates/core/src").unwrap();
        run_bench("Pattern::covers(crates/core/src)", paths.len(), || {
            paths.iter().filter(|p| pat_plain.covers(black_box(p.as_str()))).count()
        });
    }
}
