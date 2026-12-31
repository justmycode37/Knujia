//! Paths and path patterns.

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
    let is_odd = |c: char| c.is_whitespace() || c.is_control() || is_invisible(c) || ":()[]{}<>\"'`".contains(c);
    if path.contains(is_odd) { format!("\"{path}\"") } else { path.into() }
}

/// Whether something that is new in a project is a secret by its name, or by that of a directory it is
/// in. Client and hub both ask this, and the next one.
pub fn is_secret(path: &str) -> bool {
    path.split('/').any(|name| {
        let name = name.to_ascii_lowercase();
        is_env_name(&name) || name.ends_with(".p12") || name.ends_with(".pfx") || ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&&*name)
    })
}

/// Also the copies that people make: `.env.production`, `.env-old`, `.env copy`, `.env~`, `prod.env`. But
/// `.envrc` is a script.
fn is_env_name(name: &str) -> bool {
    let is_example = has_word(name, &["example", "sample", "template", "dist"]) && !has_word(name, &["local"]);
    !is_example && (name.ends_with(".env") || name.strip_prefix(".env").is_some_and(|more| !more.starts_with(|c: char| c.is_alphanumeric())))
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

/// Directories with a dot whose programs wait until somebody runs them.
const WAIT: [&str; 6] = [".well-known", ".storybook", ".vitepress", ".vuepress", ".changeset", ".streamlit"];

/// Files outside of such a directory that don't wait: for agents and editors, shells and Git, and services.
static DO_NOT_WAIT: LazyLock<Pattern> = LazyLock::new(|| {
    let files = ".mcp.json,opencode.json*,crush.json,.crush.json,.aider.conf.yml,conductor.json,_agent/*.json,_agents/*.json,.devcontainer.json,*.code-workspace,buildserver.json,.exrc,.vimrc,.nvimrc,.nvim.lua,.rprofile,\
        .envrc,.tool-versions,mise.toml,mise.*.toml,.mise.toml,.mise.*.toml,mise/config*.toml,lefthook*.*,.lefthook*.*,.pre-commit-config.y*ml,prek.toml,\
        .gitlab-ci.yml,.travis.yml,.cirrus.yml,appveyor.yml,.appveyor.yml,azure-pipelines.yml,bitbucket-pipelines.yml,jenkinsfile,ci_scripts/*";
    Pattern::new(&format!("**/{{{files}}}")).expect("it is short, and has no \"..\"")
});

/// Whether programs may run a file, or what it names, without being asked to: when somebody opens the
/// folder, enters it, commits, or pushes. Every month brings another agent or editor with a directory of
/// its own (.claude, .vscode, .husky, .github), so all of them count, except those that are known to wait.
/// A Makefile or a package.json waits as well.
pub fn runs_by_itself(path: &str) -> bool {
    let path = visible(path);
    let path = fold_name(&path);
    path.split('/').rev().skip(1).any(|dir| dir.starts_with('.') && !WAIT.contains(&dir)) || DO_NOT_WAIT.covers(&path)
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
            "mise/config.toml", "mise/config.local.toml", ".tool-versions", ".husky/pre-commit", "lefthook.yml", ".lefthook.yaml", "lefthook-local.yml", "lefthook.json", ".pre-commit-config.yaml",
            "shop.code-workspace", "buildServer.json", ".aider.conf.yml", "crush.json", ".nvim.lua", ".Rprofile", ".github/workflows/ci.yml", ".GitHub/Workflows/ci.yml", ".gitlab-ci.yml",
            ".travis.yml", "azure-pipelines.yml", "Jenkinsfile", "ios/ci_scripts/ci_post_clone.sh",
        ] {
            assert!(runs_by_itself(path), "{path}");
        }
        for path in [
            "AGENTS.md", "CLAUDE.md", "package.json", "Makefile", "Procfile", "claude/settings.json", ".claude.md", "_agents/base.py", ".gitignore", "web/.gitattributes", ".eslintrc.json", ".env.example",
            "public/.well-known/security.txt", ".storybook/main.ts", "workflows/ci.yml", "docs/mise.md", "mise/src/a.rs", "src/lefthook/a.rs", ".nvmrc", "data-pipelines.yml", "",
        ] {
            assert!(!runs_by_itself(path), "{path}");
        }
    }

    #[test]
    fn a_copy_of_an_env_is_as_secret_and_what_is_only_mine_is_not_the_teams() {
        for path in [".env", "web/.ENV", ".env.production", ".env-old", ".env copy", ".env~", ".env_1", "deploy/prod.env", "distribution.env"] {
            assert!(is_secret(path) && is_env(path), "{path}");
        }
        for path in [".env.local", ".env.test.local", ".env.local~", ".env.local copy", ".env.example.local", ".env/pyvenv.cfg", ".env/.env", "id_rsa"] {
            assert!(is_secret(path) && !is_env(path), "{path}");
        }
        for path in [".envrc", ".env.example", ".env.sample.txt", "example.env", "env.ts", ".environment", "environment"] {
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
