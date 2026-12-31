//! Understands just enough of a shell command to see what an agent is about to do.

use std::path::{Path, PathBuf};

/// One program with its arguments, and where it runs.
#[derive(Debug, PartialEq)]
pub struct Run {
    pub dir: PathBuf,
    pub words: Vec<String>,
    /// Where its output goes.
    into: Vec<String>,
}

/// The programs a command line starts, one after the other. What is in a here-document or a
/// script isn't seen: missing something is better than being in the way.
pub fn runs(line: &str, dir: &Path) -> Vec<Run> {
    let mut dir = dir.to_path_buf();
    let mut out = vec![];
    for (words, into) in split(line) {
        // Variables and programs that only start another one.
        let words = words.into_iter().skip_while(|w| {
            matches!(w.as_str(), "env" | "sudo" | "time" | "command" | "nohup" | "exec" | "then" | "do" | "else" | "{" | "!")
                || w.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        });
        let words: Vec<String> = words.collect();
        match words.first().map(String::as_str) {
            None if into.is_empty() => {}
            Some("cd") => dir = resolve(&dir, words.get(1).map_or("~", String::as_str)),
            _ => out.push(Run { dir: dir.clone(), words, into }),
        }
    }
    out
}

/// Whether something in it may go into the background. It doesn't look at quotes, because an apostrophe
/// in a comment would hide the "&" behind it.
pub fn may_run_behind(line: &str) -> bool {
    let is_escaped = ["\\&", "\\>", "\\<"].iter().any(|s| line.contains(s));
    is_escaped || ["&&", ">&", "<&", "&>"].iter().fold(line.to_string(), |line, other| line.replace(other, " ")).contains('&')
}

/// A path as a program in `dir` would understand it, without looking at the disk.
pub fn resolve(dir: &Path, path: &str) -> PathBuf {
    use std::path::Component;
    let path = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => std::env::home_dir().unwrap_or_default().join(rest.trim_start_matches('/')),
        _ => dir.join(path),
    };
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => _ = out.pop(),
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// The words of each command, and the files it writes to with ">".
fn split(line: &str) -> Vec<(Vec<String>, Vec<String>)> {
    #[derive(Default)]
    struct Split {
        done: Vec<(Vec<String>, Vec<String>)>,
        words: Vec<String>,
        into: Vec<String>,
        word: Option<String>,
        after_arrow: bool,
    }
    impl Split {
        fn end_word(&mut self) {
            if let Some(word) = self.word.take() {
                let list = if std::mem::take(&mut self.after_arrow) { &mut self.into } else { &mut self.words };
                list.push(word);
            }
        }
        fn end_command(&mut self) {
            self.end_word();
            self.after_arrow = false;
            let command = (std::mem::take(&mut self.words), std::mem::take(&mut self.into));
            if !command.0.is_empty() || !command.1.is_empty() {
                self.done.push(command);
            }
        }
    }
    let mut s = Split::default();
    let mut chars = line.chars().peekable();
    let mut quote = None;
    let mut here_document = false;
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\\', None | Some('"')) => s.word.get_or_insert_default().extend(chars.next().filter(|c| *c != '\n')),
            (c, Some(_)) => s.word.get_or_insert_default().push(c),
            ('"' | '\'', None) => {
                quote = Some(c);
                s.word.get_or_insert_default();
            }
            ('\n', None) if here_document => break,
            // 2>&1 and &> are about output, not about another command.
            ('&', None) if s.after_arrow => {
                s.after_arrow = false;
                while chars.next_if(|c| c.is_ascii_digit() || *c == '-').is_some() {}
            }
            ('&', None) if chars.peek() == Some(&'>') => {}
            (';' | '&' | '|' | '\n' | '(' | ')' | '`', None) => s.end_command(),
            ('<', None) => {
                here_document |= chars.peek() == Some(&'<');
                s.end_word();
            }
            ('>', None) => {
                // The number in 2>file isn't a word.
                s.word.take_if(|word| word.chars().all(|c| c.is_ascii_digit()));
                s.end_word();
                s.after_arrow = true;
            }
            (c, None) if c.is_whitespace() => s.end_word(),
            (c, None) => s.word.get_or_insert_default().push(c),
        }
    }
    s.end_command();
    s.done
}

/// The files a command writes, as far as its words say so.
pub fn files_written(run: &Run) -> Vec<PathBuf> {
    let program = run.words.first().and_then(|w| w.rsplit('/').next()).unwrap_or_default();
    let words = run.words.get(1..).unwrap_or_default();
    let plain = || words.iter().filter(|w| !w.starts_with('-') && !w.is_empty());
    let named: Vec<&String> = match program {
        "tee" | "touch" | "rm" | "mv" | "mkdir" => plain().collect(),
        "cp" | "ln" => plain().next_back().into_iter().collect(),
        // The first one is what to do.
        "sed" | "perl" if words.iter().any(|w| w.starts_with("-i") || w.starts_with("-pi")) => plain().skip(1).collect(),
        _ => vec![],
    };
    run.into.iter().chain(named).map(|w| resolve(&run.dir, w)).collect()
}

/// What Git would change with this, as "commit". `None` if it only looks. Also says where: Git
/// has an option for that.
pub fn git_change(run: &Run) -> Option<(PathBuf, String)> {
    let program = run.words.first()?.rsplit('/').next()?;
    let mut words = run.words[1..].iter().map(String::as_str);
    let mut dir = run.dir.clone();
    if program == "gh" {
        let (what, how) = (words.next()?, words.next()?);
        let changes = matches!(what, "pr" | "issue") && !matches!(how, "list" | "view" | "status" | "diff" | "checks");
        return changes.then(|| (dir, format!("gh {what} {how}")));
    }
    if program != "git" {
        return None;
    }
    let command = loop {
        match words.next()? {
            "-C" => dir = resolve(&dir, words.next()?),
            "-c" | "--git-dir" | "--work-tree" | "--namespace" => _ = words.next(),
            option if option.starts_with('-') => {}
            command => break command,
        }
    };
    const CHANGES: [&str; 21] = [
        "add", "am", "apply", "checkout", "cherry-pick", "clean", "commit", "fetch", "init", "merge", "mv", "pull", "push", "rebase", "reset", "restore",
        "revert", "rm", "stash", "switch", "worktree",
    ];
    CHANGES.contains(&command).then(|| (dir, format!("git {command}")))
}

/// The files a command prints for the agent to read, and which lines of them.
pub fn files_read(run: &Run) -> Vec<(PathBuf, Option<(u32, u32)>)> {
    let Some((program, words)) = run.words.split_first() else { return vec![] };
    let program = program.rsplit('/').next().unwrap_or_default();
    let number = |word: &String| word.trim_start_matches('-').parse::<u32>().ok();
    let lines = match program {
        "cat" | "bat" | "nl" | "less" | "more" => None,
        "head" => {
            let after = words.iter().position(|w| w == "-n").and_then(|i| words.get(i + 1));
            Some((1, after.or(words.first()).and_then(number).unwrap_or(10)))
        }
        // sed -n 10,40p: everything else changes what it shows.
        "sed" if words.iter().any(|w| w == "-n") => {
            let Some(range) = words.iter().find_map(|w| {
                let (from, to) = w.strip_suffix('p')?.split_once(',')?;
                Some((from.parse().ok()?, to.parse().unwrap_or(u32::MAX)))
            }) else { return vec![] };
            Some(range)
        }
        _ => return vec![],
    };
    words.iter().filter(|w| !w.starts_with('-') && !w.is_empty()).map(|w| (resolve(&run.dir, w), lines)).filter(|(path, _)| path.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(line: &str) -> Vec<String> {
        runs(line, Path::new("/p")).iter().filter_map(git_change).map(|(dir, what)| format!("{} in {}", what, dir.display())).collect()
    }

    #[test]
    fn it_sees_what_git_would_change() {
        assert_eq!(changes("cd src && git add -A && git commit -m \"a; git push\""), ["git add in /p/src", "git commit in /p/src"]);
        assert_eq!(changes("GIT_PAGER=cat git -C ../x --no-pager push origin main | tail"), ["git push in /x"]);
        assert_eq!(changes("(cd /tmp/y; git init .)\ngh pr create --fill"), ["git init in /tmp/y", "gh pr create in /tmp/y"]);
        assert!(changes("git status; git log --oneline; git diff HEAD; gh pr list; echo git push; cargo add git").is_empty());
        assert!(changes("cat > notes.md <<'E'\ngit commit\nE\n").is_empty());
        assert!(changes("git").is_empty() && changes("git -C").is_empty() && changes("").is_empty() && changes("'").is_empty());
    }

    #[test]
    fn it_sees_what_is_written() {
        let written = |line: &str| runs(line, Path::new("/p")).iter().flat_map(files_written).map(|p| p.display().to_string()).collect::<Vec<_>>();
        assert_eq!(written("cat > calc.py <<'E'\nx > y\nE\n"), ["/p/calc.py"]);
        assert_eq!(written("cd src; echo a >>'b c' 2>&1; make 2>/dev/null | tee log | grep x"), ["/p/src/b c", "/dev/null", "/p/src/log"]);
        assert_eq!(written("sed -i '' s/a/b/ x.rs; mv a b; cp c d; rm -rf e"), ["/p/x.rs", "/p/a", "/p/b", "/p/d", "/p/e"]);
        assert!(written("cargo test 2>&1 | tail; sed -n 1,2p x; echo '> no'; if [ 1 ]; then ls; fi").is_empty());
    }

    #[test]
    fn it_sees_what_may_go_into_the_background() {
        for line in ["a & b", "a&b", "a &", "a && b & c", "a >&2 & b", "a &> x & b", "# don't\na & b", "echo \\&& b", "cat <<E &&\nx\nE\na & b", "a |& b"] {
            assert!(may_run_behind(line), "{line}");
        }
        for line in ["a && b", "a; b || c", "a 2>&1 | b", "a &> x", "a >& x && b <&3", "cat <<'E'\nx\nE", ""] {
            assert!(!may_run_behind(line), "{line}");
        }
    }

    #[test]
    fn it_sees_what_is_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a b.rs"), "x").unwrap();
        let read = |line: &str| runs(line, dir.path()).iter().flat_map(files_read).map(|(_, lines)| lines).collect::<Vec<_>>();
        assert_eq!(read("cat 'a b.rs' missing.rs | head -5"), [None]);
        assert_eq!(read("sed -n '10,40p' \"a b.rs\"; head -n 5 a\\ b.rs; head -20 'a b.rs'"), [Some((10, 40)), Some((1, 5)), Some((1, 20))]);
        assert!(read("sed -i s/a/b/ 'a b.rs'; rm 'a b.rs'").is_empty());
    }
}
