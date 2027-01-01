//! Runs `git`.

use crate::past::objects_of;
use crate::without_passwords;
use knujia_core::reply::short;
use knujia_core::{Error, Result, err, fail};
use std::fs::{File, OpenOptions};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Settings that hold whatever a person has configured: no hooks, no cleaning up behind our back,
/// and no addresses that run a program. On a Mac Git would take "a" and "A" for one name, and the
/// same trunk would get other commits than on Linux.
const ALWAYS: [&str; 9] = [
    "core.hooksPath=/dev/null",
    "gc.auto=0",
    "maintenance.auto=false",
    "protocol.ext.allow=never",
    "core.ignoreCase=false",
    "core.protectHFS=false",
    "core.protectNTFS=false",
    // Quicker than a file for every object, and `Mirror::exchange` tidies up.
    "fastimport.unpackLimit=1",
    // What was too large goes away with one file.
    "fetch.unpackLimit=1",
];

/// On a Mac `/usr/bin/git` only looks for the real one, every time. That takes three times as long as
/// most of what we ask it, and many seconds where it can't write down what it has found.
fn program() -> &'static Path {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    FOUND.get_or_init(|| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let first = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|git| git.exists()).unwrap_or_else(|| "git".into());
        let tools = ["/var/db/xcode_select_link", "/Applications/Xcode.app/Contents/Developer", "/Library/Developer/CommandLineTools"];
        let real = tools.iter().map(|dir| Path::new(dir).join("usr/bin/git")).find(|git| git.exists());
        real.filter(|_| first == Path::new("/usr/bin/git")).unwrap_or(first)
    })
}

fn git(repo: &Path) -> Command {
    with_settings(Command::new(program()), repo)
}

fn with_settings(mut command: Command, repo: &Path) -> Command {
    command.arg("--git-dir").arg(repo);
    ALWAYS.iter().for_each(|setting| _ = command.args(["-c", setting]));
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// For work inside the mirror. Nothing of the person's setup gets in, so the results are the same
/// for everyone.
pub fn local(repo: &Path) -> Command {
    by_itself(git(repo))
}

/// The same with so many megabytes of memory at most, for what somebody has sent. If there isn't enough for everybody
/// even so, this ends and not the hub. All of that is for Linux: a Mac doesn't look at these numbers.
pub fn bounded(repo: &Path, most: u32) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &format!("echo 1000 2>/dev/null >/proc/self/oom_score_adj; ulimit -d {}; exec \"$0\" \"$@\"", most << 10)]).arg(program());
    by_itself(with_settings(command, repo))
}

fn by_itself(mut command: Command) -> Command {
    command.env_clear().envs(std::env::vars_os().filter(|(name, _)| ["PATH", "TMPDIR", "DEVELOPER_DIR"].iter().any(|n| name == n)));
    command.envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1"), ("LC_ALL", "C"), ("TZ", "UTC"), LACKS]);
    command
}

/// What a Git may have that compares what somebody else has made.
pub const FAR: u32 = 256;

/// What a partial clone lacks Git would fetch as soon as somebody looks for it, in whatever way that repository
/// names, and that can be any program.
const LACKS: (&str, &str) = ("GIT_NO_LAZY_FETCH", "1");

/// For talking to other repositories. Uses the person's credentials, and never asks for any.
pub fn remote(repo: &Path) -> Command {
    let mut command = git(repo);
    person(&mut command);
    command
}

fn person(command: &mut Command) {
    // A repository can name a program there that Git runs whenever it looks at the index.
    command.args(["-c", "core.fsmonitor=false"]);
    // A hub that was started from a Git hook would otherwise work in that repository. And what a person can do
    // with a token in their environment, their hub can't: it has none of that.
    ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_COMMON_DIR", "GIT_NAMESPACE", "GH_TOKEN", "GITHUB_TOKEN"].iter().for_each(|name| _ = command.env_remove(name));
    command.envs([("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", ""), ("SSH_ASKPASS_REQUIRE", "never"), ("GCM_INTERACTIVE", "never"), ("LC_ALL", "C"), LACKS]);
}

/// For a person's repository, with their settings. It may be one that they only want to look at, so nothing here
/// goes over a network: an older Git doesn't know [`LACKS`].
pub fn for_person(dir: &Path) -> Command {
    let mut command = Command::new(program());
    person(&mut command);
    command.env("GIT_ALLOW_PROTOCOL", "").arg("-C").arg(dir);
    command
}

/// Asks a person's repository something. `None` if there is no answer.
pub fn ask(dir: &Path, args: &[&str]) -> Option<String> {
    let out = for_person(dir).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A question that goes over the network, about what is in a person's repository. It has seconds, and nobody to
/// talk to: SSH would ask for a password right at the terminal.
///
/// The repository's own settings don't count, for they name programs: to sign in, to sign, to connect. So an empty
/// one asks that has the same objects, which is also how the mirror talks to that place later.
pub fn ask_far(dir: &Path, args: &[&str]) -> Option<String> {
    let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |now| now.as_nanos());
    let own = Own(std::env::temp_dir().join(format!("knujia-ask-{}-{now}", std::process::id())));
    std::fs::DirBuilder::new().mode(0o700).create(&own.0).ok()?;
    make(&own.0).ok()?;
    let mut command = remote(&own.0);
    ssh_asks_nobody(&mut command, &own.0);
    // Not "file", which is every path: Git would run what is named in the repository there.
    command.envs([("GIT_ALLOW_PROTOCOL", "git:http:https:ssh")]).env("GIT_OBJECT_DIRECTORY", objects_of(dir)?).process_group(0).stderr(Stdio::null());
    let _login = add_words(&mut command, args, own.0.join("knujia.login")).ok()?;
    let out = finish(spawn(&mut command).ok()?, Some(Duration::from_secs(5)), None, &AtomicBool::new(false)).ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Otherwise SSH asks right at the terminal.
fn ssh_asks_nobody(command: &mut Command, repo: &Path) {
    let is_set = || remote(repo).args(["config", "core.sshCommand"]).output().is_ok_and(|out| out.status.success());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && !is_set() {
        command.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    }
}

/// A directory that we have made, for as long as it is needed.
struct Own(PathBuf);

impl Drop for Own {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes a repository without a working directory.
pub fn make(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    run(local(dir).args(["init", "--quiet", "--bare", "--template="]), "make a repository").map(drop)
}

/// What to say when Git couldn't read a person's repository, for it doesn't say what to do about a partial clone.
pub fn lacks(dir: &Path, error: Error) -> Error {
    if !error.is("git_failed") || ask(dir, &["config", "--get-regexp", r"^(remote\..*\.promisor|extensions\.partialclone)$"]).is_none() {
        return error;
    }
    err!("partial_clone", "Only a part of the history is in {}: Git left the rest where it came from.", dir.display())
        .next("Get all of it there, and then try again: git fetch --refetch --no-filter")
}

/// A program that ends when nobody needs it any more.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

pub fn spawn(command: &mut Command) -> Result<Running> {
    command.spawn().map(Running).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => no_git(),
        _ => error.into(),
    })
}

fn no_git() -> Error {
    err!("no_git", "Git is not installed on the computer that the hub runs on.").next("Install Git, for example with \"xcode-select --install\" or your package manager.")
}

/// What Git said about a failure, in one line.
pub fn failure(what: &str, stderr: &[u8]) -> Error {
    let text = String::from_utf8_lossy(stderr);
    // On a Mac without developer tools there is a `git` that only offers to install them.
    if text.contains("xcode-select") || text.contains("xcrun:") {
        return no_git();
    }
    let said: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("hint:")).collect();
    err!("git_failed", "Git could not {what}: {}", short(&without_passwords(&said.join(" ")), 600))
}

/// What gets well by itself, such as no network, is told from what only a person can settle.
fn kind(stdout: &str, stderr: &str) -> &'static str {
    let has = |parts: &[&str]| parts.iter().any(|part| stderr.contains(part));
    if stdout.contains("[remote rejected]") {
        // GitHub calls a password it has found a violated rule, too, so the order counts.
        if has(&["PUSH PROTECTION", "cannot contain secrets"]) {
            "git_secret"
        } else if has(&["GH001", "file size limit", "larger than the maximum"]) {
            "git_large"
        } else if stdout.contains("without `workflow") {
            "git_workflow"
        } else if has(&["rotected branch", "ule violations"]) || stdout.contains("rotected branch") {
            "git_protected"
        } else {
            "git_refused"
        }
    } else if has(&["Authentication failed", "could not read Username", "could not read Password", "Permission denied (", "Host key verification failed", "Repository not found", "' not found", "Permission to ", "The requested URL returned error: 403"]) {
        "git_sign_in"
    } else if has(&["No space left on device"]) {
        "disk_full"
    } else {
        "git_failed"
    }
}

/// Runs a command to its end and gives its output.
pub fn run(command: &mut Command, what: &str) -> Result<Vec<u8>> {
    let out = finish(spawn(command)?, None, None, &AtomicBool::new(false))?;
    if out.status.success() { Ok(out.stdout) } else { Err(failure(what, &out.stderr)) }
}

/// The same for a command that reads something.
pub fn run_with(command: &mut Command, input: &[u8], what: &str) -> Result<Vec<u8>> {
    let mut child = spawn(command.stdin(Stdio::piped()))?;
    let mut to = child.0.stdin.take().expect("it is piped");
    let out = thread::scope(|scope| {
        // If it ends early, it says why.
        scope.spawn(move || _ = to.write_all(input));
        finish(child, None, None, &AtomicBool::new(false))
    })?;
    if out.status.success() { Ok(out.stdout) } else { Err(failure(what, &out.stderr)) }
}

/// The same for one that may take only so long.
pub fn run_within(command: &mut Command, what: &str, limit: Duration, stop: &AtomicBool) -> Result<Vec<u8>> {
    let out = finish(spawn(command.process_group(0))?, Some(limit), None, stop)?;
    if out.status.success() { Ok(out.stdout) } else { Err(failure(what, &out.stderr)) }
}

/// The same for a question, see [`check`].
pub fn check_within(command: &mut Command, what: &str, limit: Duration, stop: &AtomicBool) -> Result<Option<Vec<u8>>> {
    said(finish(spawn(command.process_group(0))?, Some(limit), None, stop)?, what)
}

/// The same for a question: `None` if Git says no.
pub fn check(command: &mut Command, what: &str) -> Result<Option<Vec<u8>>> {
    said(finish(spawn(command)?, None, None, &AtomicBool::new(false))?, what)
}

fn said(out: Output, what: &str) -> Result<Option<Vec<u8>>> {
    match out.status.code() {
        Some(0) => Ok(Some(out.stdout)),
        Some(1) => Ok(None),
        _ => Err(failure(what, &out.stderr)),
    }
}

/// Adds what Git is told, without the passwords in addresses. Git starts other programs with them, and everybody
/// on this computer can read with what words a program was started. So they are in a file, which Git's own store
/// of passwords reads, and which goes with what this gives.
fn add_words(command: &mut Command, args: &[&str], file: PathBuf) -> Result<Option<Login>> {
    let (args, logins): (Vec<_>, Vec<_>) = args.iter().map(|arg| apart(arg)).unzip();
    let logins: String = logins.into_iter().flatten().collect();
    let mut login = None;
    if !logins.is_empty() {
        // One that a crash has left.
        _ = std::fs::remove_file(&file);
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)?.write_all(logins.as_bytes())?;
        // The empty one stands for: none of the person's own, which may know somebody else for this address.
        command.args(["-c", "credential.helper=", "-c", "credential.helper=store --file=\"$KNUJIA_LOGIN\""]).env("KNUJIA_LOGIN", &file);
        login = Some(Login(file));
    }
    command.args(args);
    Ok(login)
}

/// A file with a password, for as long as it is needed.
struct Login(PathBuf);

impl Drop for Login {
    fn drop(&mut self) {
        _ = std::fs::remove_file(&self.0);
    }
}

/// An address without its password, and with it the line that Git's store has for it.
fn apart(word: &str) -> (String, Option<String>) {
    let split = || {
        let (scheme, rest) = word.split_once("://").filter(|(scheme, _)| ["http", "https"].contains(scheme))?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (who, host) = host.rsplit_once('@').filter(|(who, _)| who.contains(':'))?;
        Some((format!("{scheme}://{host}{path}"), format!("{scheme}://{}@{host}\n", who.replace('@', "%40"))))
    };
    split().map_or_else(|| (word.into(), None), |(address, login)| (address, Some(login)))
}

/// Runs a command that depends on a network. It is stopped, with everything it started, when the
/// time is up or `stop` is set.
///
/// What it says goes to files: an SSH connection that is kept for later would hold a pipe open, and we would
/// wait for it. And nobody knows how much the other side has to say.
///
/// It is stopped too once the repository has grown by more than `room`, or one of these files is too large.
pub fn run_far(repo: &Path, args: &[&str], what: &str, limit: Duration, room: u64, stop: &AtomicBool) -> Result<Vec<u8>> {
    let [answer, said] = ["knujia.answer", "knujia.said"].map(|name| repo.join(name));
    let mut command = remote(repo);
    if std::io::stdin().is_terminal() {
        ssh_asks_nobody(&mut command, repo);
    }
    let _login = add_words(&mut command, args, repo.join("knujia.login"))?;
    command.process_group(0).stdout(File::create(&answer)?).stderr(File::create(&said)?);
    let most = size(repo).saturating_add(room);
    let too_much = || {
        if [&answer, &said].iter().any(|file| std::fs::metadata(file).is_ok_and(|file| file.len() > MOST_SAID)) {
            return Some(err!("git_failed", "Git could not {what}: the other side doesn't stop talking.").next("Look whether the address is right."));
        }
        (room < u64::MAX && size(repo) > most).then(no_room)
    };
    let done = spawn(&mut command).and_then(|git| finish(git, Some(limit), Some(&too_much), stop));
    // A short one ends before anybody has looked.
    let done = done.and_then(|out| too_much().map_or(Ok(out), Err));
    // There may be an address with a password in them, so they go in any case.
    let [answer, said] = [(&answer, MOST_SAID), (&said, MOST_READ)].map(|(path, most)| {
        let mut text = vec![];
        File::open(path)?.take(most).read_to_end(&mut text)?;
        std::fs::remove_file(path).map(|()| text)
    });
    let (out, answer, said) = (done?, answer?, said?);
    if out.status.success() {
        return Ok(answer);
    }
    let mut error = failure(what, &said);
    if error.is("git_failed") {
        error = error.next("Try it in a terminal, as the person who runs the hub: it needs to work there without a question, and without a password in a variable.");
        error.code = kind(&String::from_utf8_lossy(&answer), &String::from_utf8_lossy(&said)).into();
    }
    Err(error)
}

/// Git passes on whatever the other side says. After so many bytes it has to stop.
const MOST_SAID: u64 = 1 << 20;
/// And so much of its complaints is read, to find out what went wrong.
const MOST_READ: u64 = 64 << 10;

/// How often it is looked at how much something has brought already.
const LOOK: Duration = Duration::from_millis(200);

/// How much room a directory takes on the disk. A file with two names counts half for each of them.
pub fn size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let of = |entry: std::fs::DirEntry| match entry.metadata() {
        Ok(about) if about.is_dir() => size(&entry.path()),
        Ok(about) => about.len() / about.nlink().max(1),
        Err(_) => 0,
    };
    entries.flatten().map(of).sum()
}

pub fn no_room() -> Error {
    err!("no_room", "What is there is larger than the room that is left for it here.").status(507).next("Its newest files alone may be small enough: put them into the folder of a new project, and land them.")
}

/// Waits for a program while reading what it says. With a limit it must lead its own process group, and it is asked
/// now and then whether it has done `too_much`.
fn finish(mut running: Running, limit: Option<Duration>, too_much: Option<&dyn Fn() -> Option<Error>>, stop: &AtomicBool) -> Result<Output> {
    let started = Instant::now();
    let child = &mut running.0;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    thread::scope(|scope| {
        let read = |pipe: Option<Box<dyn Read + Send>>| {
            scope.spawn(move || {
                let mut data = vec![];
                pipe.map(|mut pipe| pipe.read_to_end(&mut data)).transpose().map(|_| data)
            })
        };
        let out = read(stdout.map(|p| Box::new(p) as _));
        let err = read(stderr.map(|p| Box::new(p) as _));
        let (mut late, mut wrong, mut looked) = (false, None, started);
        let status = match limit {
            None => child.wait()?,
            Some(limit) => {
                let mut nap = Duration::from_millis(1);
                loop {
                    if let Some(status) = child.try_wait()? {
                        break status;
                    }
                    if looked.elapsed() > LOOK {
                        wrong = too_much.and_then(|too_much| too_much());
                        looked = Instant::now();
                    }
                    if wrong.is_some() || started.elapsed() > limit || stop.load(Ordering::Relaxed) {
                        late = true;
                        if let Some(group) = rustix::process::Pid::from_raw(child.id() as i32) {
                            _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                        }
                        break child.wait()?;
                    }
                    thread::sleep(nap);
                    nap = (nap * 2).min(Duration::from_millis(50));
                }
            }
        };
        if let Some(wrong) = wrong {
            return Err(wrong);
        }
        if late {
            fail!("git_timeout", "Git got no answer within {} s.", started.elapsed().as_secs());
        }
        let done = |data: thread::Result<std::io::Result<Vec<u8>>>| data.map_err(|_| err!("internal", "Reading from Git failed.").status(500))?.map_err(Error::from);
        Ok(Output { status, stdout: done(out.join())?, stderr: done(err.join())? })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever names an address can name one that never ends.
    #[test]
    fn what_takes_too_much_room_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut grows = Command::new("sh");
        grows.current_dir(&dir).process_group(0).args(["-c", "i=0; while [ $i -lt 3000 ]; do head -c 1000 /dev/zero >>film; sleep 0.01; i=$((i+1)); done"]);
        let too_much = || (size(dir.path()) > 20_000).then(no_room);
        let error = finish(spawn(&mut grows).unwrap(), Some(Duration::from_secs(300)), Some(&too_much), &AtomicBool::new(false)).err().unwrap();
        assert!(error.is("no_room") && size(dir.path()) < 3_000_000, "{error:?}");
    }

    #[test]
    fn what_a_person_has_to_settle_is_told_from_a_bad_network() {
        for (said, code) in [
            ("fatal: could not read Username for 'https://github.com': terminal prompts disabled", "git_sign_in"),
            ("git@github.com: Permission denied (publickey).", "git_sign_in"),
            ("remote: Permission to pat/shop.git denied to kim.", "git_sign_in"),
            ("fatal: repository 'https://github.com/pat/shop.git/' not found", "git_sign_in"),
            ("fatal: unable to access 'https://github.com/x/': Could not resolve host: github.com", "git_failed"),
            ("ssh: connect to host github.com port 22: Operation timed out", "git_failed"),
        ] {
            assert_eq!(kind("", said), code, "{said}");
        }
        for (reason, said, code) in [
            ("protected branch hook declined", "remote: error: GH006: Protected branch update failed for refs/heads/main.", "git_protected"),
            ("push declined due to repository rule violations", "remote: error: GH013: Repository rule violations found for refs/heads/main.", "git_protected"),
            ("pre-receive hook declined", "remote: GitLab: You are not allowed to push code to protected branches on this project.", "git_protected"),
            ("push declined due to repository rule violations", "remote: error: GH013: Repository rule violations found for refs/heads/main.\nremote: - GITHUB PUSH PROTECTION", "git_secret"),
            ("pre-receive hook declined", "remote: error: File a.zip is 120.00 MB; this exceeds GitHub's file size limit of 100.00 MB\nremote: error: GH001: Large files detected.", "git_large"),
            ("refusing to allow an OAuth App to create or update workflow `.github/workflows/a.yml` without `workflow` scope", "", "git_workflow"),
            ("pre-receive hook declined", "remote: No room for you.", "git_refused"),
        ] {
            assert_eq!(kind(&format!("!\tHEAD:refs/heads/main\t[remote rejected] ({reason})"), said), code, "{reason}: {said}");
        }
        let error = failure("push", format!("fatal: 'ftp://a:geheim@b/c' and\nssh://{}@b are gone, ask x@y", "geheim".repeat(200)).as_bytes());
        assert_eq!(error.message, "Git could not push: fatal: 'ftp://…@b/c' and ssh://…@b are gone, ask x@y");
        // Somebody else was quicker, and the next try takes that in first.
        assert_eq!(kind("!\tHEAD:refs/heads/main\t[rejected] (fetch first)", "error: failed to push some refs"), "git_failed");
    }
}
