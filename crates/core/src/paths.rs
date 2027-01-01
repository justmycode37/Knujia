//! Paths and path patterns.

use crate::reply::written_out;
use crate::{Result, fail};
use std::borrow::Cow;
use std::sync::LazyLock;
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

fn visible(name: &str) -> String {
    name.chars().filter(|c| !is_invisible(*c)).collect()
}

pub fn is_reserved_name(name: &str) -> bool {
    if !name.contains(['.', '~']) {
        return false;
    }
    matches!(fold_name(&visible(name)).trim_end_matches(['.', ' ']), ".git" | ".knujia" | "git~1")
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

/// Files outside of such a directory that don't wait: for agents, editors and debuggers, shells and Git. With a `HEAD`
/// a directory is a repository, and Git runs what the `config` in there names.
static DO_NOT_WAIT: LazyLock<Pattern> = LazyLock::new(|| {
    let files = ".mcp.json,opencode.json*,crush.json,.crush.json,.aider.conf.yml,conductor.json,_agent/*.json,_agents/*.json,.devcontainer.json,*.code-workspace,buildserver.json,.exrc,_exrc,.vimrc,_vimrc,.gvimrc,_gvimrc,.nvimrc,.nvim.lua,.rprofile,.dir-locals.el,.dir-locals-2.el,.gdbinit,.lldbinit,\
        .envrc,.tool-versions,mise.toml,mise.*.toml,.mise.toml,.mise.*.toml,mise/config*.toml,lefthook*.*,.lefthook*.*,.pre-commit-config.y*ml,prek.toml,hk.pkl,hk.local.pkl,.prototools,.gitlab/duo/mcp.json,head";
    Pattern::new(&format!("**/{{{files}}}")).expect("it is short, and has no \"..\"")
});

/// Whether programs on this computer may run a file, or what it names, without being asked to: when somebody
/// opens the folder, enters it, commits, or pushes. Every month brings another agent or editor with a
/// directory of its own (.claude, .vscode, .husky), so all of them count, except those that are known to
/// wait. A Makefile or a package.json waits as well. In .github, GitHub reads the YAML, and agents the rest.
pub fn runs_by_itself(path: &str) -> bool {
    let path = visible(path);
    let path = fold_name(&path);
    let is_for_github = |dir: &str| dir == ".github" && (path.ends_with(".yml") || path.ends_with(".yaml") || path.ends_with("/codeowners"));
    path.split('/').rev().skip(1).any(|dir| dir.starts_with('.') && !WAIT.contains(&dir) && !is_for_github(dir)) || DO_NOT_WAIT.covers(&path)
}

/// The same for a link, which can be a directory in which programs look for something.
pub fn runs_as_a_link(path: &str) -> bool {
    ["", "/x", "/x.json", "/config.toml", "/mcp.json", "/duo/mcp.json"].iter().any(|inside| runs_by_itself(&format!("{path}{inside}")))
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
    let shown = visible(path);
    let name = fold_name(shown.rsplit('/').next().unwrap_or_default());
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
            return Err(crate::err!("bad_input", "\"{}\" is not a usable path pattern.", crate::reply::short(text, 80))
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
        let all: Vec<&str> = path.split('/').collect();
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
            matches(parts, &all)
        })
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
    // Most names are out with their first letter.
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
    let (mut p, mut n) = (0, 0);
    let mut any: Option<(usize, usize)> = None;
    while let Some(part) = parts.get(p) {
        let fits = path.get(n).is_some_and(|name| match part {
            Part::Any => false,
            Part::Name(own) => own == name,
            Part::Glob(glob) => name_fits(glob, name),
        });
        if *part == Part::Any {
            any = Some((p, n));
            p += 1;
        } else if fits {
            p += 1;
            n += 1;
        } else if let Some((at, from)) = any.filter(|(_, from)| *from < path.len()) {
            // Let the last `**` take one more directory and try again.
            any = Some((at, from + 1));
            p = at + 1;
            n = from + 1;
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
