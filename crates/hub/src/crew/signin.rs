//! How a program behind walls gets the person's sign-in for it, and nothing else of theirs.
//!
//! Programs renew their sign-in, and the one before stops working then. So whatever is new inside
//! has to come out again, or the person would find themselves signed out.

use knujia_core::Result;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, CWD, Mode, OFlags, openat, renameat, unlinkat};
use std::fs::{File, Permissions};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// No sign-in is longer.
const LIMIT: u64 = 1 << 20;

/// Makes two copies of a sign-in the same: the one that changed last counts. `name` is below the
/// person's home, and below `home` in the directory of the agent.
pub fn share(person: &Path, dir: &Path, home: &str, name: &str) -> Result<()> {
    // Their dotfiles may be links. What the agent has may not: it could lead to other keys.
    let Ok(theirs) = person.join(name).canonicalize() else { return Ok(()) };
    let (at, own) = below(dir, Path::new(home).join(name).as_path())?;
    let mut outside = File::open(&theirs)?;
    let inside = openat(&at, &*own, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).ok().map(File::from);
    let time = |file: &File| file.metadata().and_then(|meta| meta.modified());
    match inside {
        Some(inside) if inside.metadata()?.is_file() && time(&inside)? == time(&outside)? => Ok(()),
        Some(mut inside) if inside.metadata()?.is_file() && time(&inside)? > time(&outside)? => {
            let (at, name) = below(theirs.parent().unwrap_or(person), Path::new(theirs.file_name().unwrap_or_default()))?;
            copy(&mut inside, &at, &name)
        }
        _ => copy(&mut outside, &at, &own),
    }
}

/// Opens the directory that a file is in, and makes it if necessary, without following any link.
fn below(dir: &Path, name: &Path) -> Result<(OwnedFd, PathBuf)> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut at = openat(CWD, dir, flags, Mode::empty())?;
    for part in name.parent().into_iter().flatten() {
        _ = rustix::fs::mkdirat(&at, part, Mode::RWXU);
        at = openat(&at, part, flags, Mode::empty())?;
    }
    Ok((at, name.file_name().unwrap_or_default().into()))
}

/// Replaces a file in one step, with the time of the one it is a copy of.
fn copy(from: &mut File, at: &OwnedFd, name: &Path) -> Result<()> {
    let mut text = vec![];
    from.take(LIMIT + 1).read_to_end(&mut text)?;
    if text.is_empty() || text.len() as u64 > LIMIT {
        // Half written, or not what it says it is.
        return Ok(());
    }
    let new = format!(".{}.knujia", name.display());
    _ = unlinkat(at, &*new, AtFlags::empty());
    let mut file = File::from(openat(at, &*new, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?);
    file.write_all(&text)?;
    file.set_modified(from.metadata()?.modified()?)?;
    Ok(renameat(at, &*new, at, name)?)
}

/// Claude Code has its sign-in in the Mac's keychain, among the person's keys to everything else,
/// and asks for it with the command `security`. This is a directory with a command of that name,
/// which asks us, and gets only what is Claude Code's own.
pub struct Keychain {
    pub dir: PathBuf,
    over: Arc<AtomicBool>,
}

const COMMAND: &str = r#"#!/bin/sh
{ printf '%s\n' "$@"; [ "$1" != -i ] || cat; } | /usr/bin/nc -U "${0%/*}/ask" | { read code; cat; exit "${code:-1}"; }
"#;

impl Keychain {
    /// `security` is the real one.
    pub fn open(security: PathBuf) -> Result<Keychain> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // The path of a socket can't be longer than about a hundred characters, so it can't be with the agent.
        let dir = std::env::temp_dir().join(format!("knujia-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir)?;
        let over = Arc::new(AtomicBool::new(false));
        let keychain = Keychain { dir, over: over.clone() };
        std::fs::set_permissions(&keychain.dir, Permissions::from_mode(0o700))?;
        std::fs::write(keychain.dir.join("security"), COMMAND)?;
        std::fs::set_permissions(keychain.dir.join("security"), Permissions::from_mode(0o755))?;
        let listener = UnixListener::bind(keychain.dir.join("ask"))?;
        std::thread::spawn(move || {
            for asked in listener.incoming() {
                if over.load(Ordering::Relaxed) {
                    break;
                }
                _ = asked.and_then(|asked| answer(asked, &security));
            }
        });
        Ok(keychain)
    }
}

impl Drop for Keychain {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        // Wakes the thread up.
        _ = UnixStream::connect(self.dir.join("ask"));
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn answer(mut asked: UnixStream, security: &Path) -> std::io::Result<()> {
    asked.set_read_timeout(Some(Duration::from_secs(5)))?;
    asked.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut text = String::new();
    (&asked).take(LIMIT).read_to_string(&mut text)?;
    let Some(words) = allowed(&text) else { return asked.write_all(b"1\n") };
    // As words of a command, everybody on this computer could read a new sign-in.
    let mut tool = Command::new(security).arg("-i").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let line = words.iter().map(|word| format!("\"{word}\"")).collect::<Vec<_>>().join(" ") + "\n";
    tool.stdin.take().ok_or(Error::from(ErrorKind::BrokenPipe))?.write_all(line.as_bytes())?;
    let out = tool.wait_with_output()?;
    asked.write_all(format!("{}\n", out.status.code().unwrap_or(1)).as_bytes())?;
    asked.write_all(&out.stdout)
}

/// The words of a call of `security`, if it is one that Claude Code needs for its own sign-in.
fn allowed(text: &str) -> Option<Vec<String>> {
    let mut lines: Vec<&str> = text.lines().collect();
    let words = if lines.first() == Some(&"-i") {
        lines.retain(|line| !line.is_empty());
        let [_, line] = lines[..] else { return None };
        split(line)?
    } else {
        lines.into_iter().map(String::from).collect()
    };
    let (with_value, alone): (&[&str], &[&str]) = match words.first()?.as_str() {
        "find-generic-password" => (&["-a", "-s"], &["-w"]),
        "add-generic-password" => (&["-a", "-s", "-X"], &["-U"]),
        _ => return None,
    };
    let mut rest = words[1..].iter();
    let mut is_its_own = false;
    while let Some(word) = rest.next() {
        if with_value.contains(&&**word) {
            let value = rest.next()?;
            is_its_own |= word == "-s";
            if word == "-s" && value != "Claude Code" && !value.starts_with("Claude Code-") || value.contains(['"', '\\']) || value.contains(char::is_control) {
                return None;
            }
        } else if !alone.contains(&&**word) {
            return None;
        }
    }
    is_its_own.then_some(words)
}

/// Words, some of them in quotes.
fn split(line: &str) -> Option<Vec<String>> {
    let mut words = vec![];
    let mut rest = line.trim();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => rest.split_once(' ').unwrap_or((rest, "")),
        };
        words.push(word.to_string());
        rest = after.trim_start();
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_sign_in_of_claude_code_leaves_the_keychain() {
        for fine in [
            "find-generic-password\n-a\nann\n-w\n-s\nClaude Code-credentials\n",
            "find-generic-password\n-a\nann\n-w\n-s\nClaude Code\n",
            "-i\nadd-generic-password -U -a \"ann\" -s \"Claude Code-credentials\" -X \"7b7d\"\n",
        ] {
            assert!(allowed(fine).is_some(), "{fine}");
        }
        for not in [
            "",
            "-i\n",
            "dump-keychain\n-d\n",
            "find-generic-password\n-w\n",
            "find-generic-password\n-w\n-s\ngh:github.com\n",
            "find-generic-password\n-w\n-s\nClaude Codes\n",
            "find-generic-password\n-w\n-s\nClaude Code\n-s\ngh:github.com\n",
            "find-generic-password\n-s\nClaude Code\n-g\n",
            "find-generic-password\n-s\nClaude Code\n/Library/Keychains/System.keychain\n",
            "find-generic-password\n-s\nClaude Code\n-a\n\"\n",
            "delete-generic-password\n-s\nClaude Code-credentials\n",
            "add-generic-password\n-A\n-s\nClaude Code\n-X\n00\n",
            "-i\nfind-generic-password -s \"Claude Code\"\nfind-generic-password -w -s gh:github.com\n",
            "-i\nfind-generic-password -w -s \"Claude Code\" -a \"x\\\"\n",
        ] {
            assert!(allowed(not).is_none(), "{not}");
        }
    }

    #[test]
    fn a_program_asks_the_keychain_as_it_always_does() {
        let root = tempfile::tempdir().unwrap();
        // In place of the real one. It repeats what it is asked.
        let real = root.path().join("real");
        fs::write(&real, "#!/bin/sh\ncat\nexit 7\n").unwrap();
        fs::set_permissions(&real, Permissions::from_mode(0o755)).unwrap();
        let keychain = Keychain::open(real).unwrap();
        let ask = |words: &[&str]| {
            let out = Command::new(keychain.dir.join("security")).args(words).stdin(Stdio::null()).output().unwrap();
            (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap())
        };
        assert_eq!(ask(&["find-generic-password", "-w", "-s", "Claude Code"]), (7, "\"find-generic-password\" \"-w\" \"-s\" \"Claude Code\"\n".into()));
        assert_eq!(ask(&["find-generic-password", "-w", "-s", "gh:github.com"]), (1, String::new()));
        let dir = keychain.dir.clone();
        drop(keychain);
        assert!(!dir.exists());
    }

    #[test]
    fn a_sign_in_that_is_renewed_on_one_side_is_new_on_the_other() {
        let root = tempfile::tempdir().unwrap();
        let (person, dir) = (root.path().join("ann"), root.path().join("agent"));
        fs::create_dir_all(person.join(".codex")).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let (theirs, own) = (person.join(".codex/auth.json"), dir.join("home/.codex/auth.json"));
        let share = || share(&person, &dir, "home", ".codex/auth.json");
        share().unwrap();
        assert!(!own.exists());
        let later = |file: &Path, text: &str, seconds: u64| {
            fs::write(file, text).unwrap();
            File::options().write(true).open(file).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds)).unwrap();
        };
        later(&theirs, "first", 1000);
        share().unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "first");
        later(&own, "second", 2000);
        share().unwrap();
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "second");
        assert_eq!(fs::metadata(&theirs).unwrap().permissions().mode() & 0o777, 0o600);
        later(&theirs, "third", 3000);
        share().unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "third");
        // Somebody who is just writing it has emptied it first.
        later(&own, "", 4000);
        share().unwrap();
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "third");
    }

    #[test]
    fn an_agent_gets_no_other_file_out_with_a_link() {
        let root = tempfile::tempdir().unwrap();
        let (person, dir) = (root.path().join("ann"), root.path().join("agent"));
        for (file, text) in [(person.join(".codex/auth.json"), "mine"), (person.join(".other/auth.json"), "SECRET"), (dir.join("x"), "")] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        // The secret is newer, so it would be taken for the renewed one.
        let share = || share(&person, &dir, "home", ".codex/auth.json");
        let secret = person.join(".other");
        for (link, to) in [("home/.codex/auth.json", secret.join("auth.json")), ("home/.codex", secret.clone()), ("home", root.path().into())] {
            _ = fs::remove_dir_all(dir.join("home"));
            fs::create_dir_all(dir.join(link).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, dir.join(link)).unwrap();
            _ = share();
            assert_eq!(fs::read_to_string(person.join(".codex/auth.json")).unwrap(), "mine", "{link}");
            assert_eq!(fs::read_to_string(secret.join("auth.json")).unwrap(), "SECRET", "{link}");
            fs::remove_file(dir.join(link)).unwrap();
        }
    }
}
