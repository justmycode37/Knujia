//! What lies on this computer: which hub and which project a directory belongs to, tokens, which
//! conversation is which agent, and the hub itself if it runs here.

use crate::connection::new_id;
use knujia_core::{Result, VERSION, err, fail, plug};
use knujia_checks::{can_look, inside, is_over, processes, taker};
use knujia_folder::{Own, open_or_make};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use rustix::fs::OFlags;
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, PipeReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static HOME: OnceLock<PathBuf> = OnceLock::new();

/// For tests: the home of everybody in this process, without changing the environment. The hub of this home is
/// this process too, or nobody would trust the hubs in it.
pub fn use_home(dir: PathBuf) -> Result<()> {
    private_dir(&dir.join("hub"))?;
    let mut pid = File::create(dir.join("hub/hub.pid"))?;
    write!(pid, "{}", std::process::id())?;
    pid.lock()?;
    std::mem::forget(pid);
    _ = HOME.set(dir);
    Ok(())
}

/// Where everything is that belongs to this person and not to a project.
pub fn home() -> Result<PathBuf> {
    if let Some(dir) = HOME.get() {
        return Ok(dir.clone());
    }
    match std::env::var_os("KNUJIA_HOME").filter(|home| !home.is_empty()) {
        Some(home) => Ok(home.into()),
        None => Ok(std::env::home_dir().ok_or_else(|| err!("no_home", "There is no home directory. Set KNUJIA_HOME to a directory for Knujia."))?.join(".knujia")),
    }
}

// --- Files that are whole or not there ---

fn read<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    match fs::read(file) {
        Ok(text) => serde_json::from_slice(&text).map(Some).map_err(|e| err!("damaged", "{} is damaged: {e}.", file.display()).next("Repair it. If you can't, delete it.")),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Makes a directory that only its owner can look into.
pub fn private_dir(dir: &Path) -> Result<()> {
    Ok(DirBuilder::new().recursive(true).mode(0o700).create(dir)?)
}

/// Writes a file that only its owner can read, in one step.
pub fn write_private(file: &Path, value: &impl Serialize) -> Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    private_dir(dir)?;
    // Other processes, and other threads of this one, may be writing the same file.
    let new = file.with_extension(format!("{}.new", new_id()));
    let mut out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    plug::moment();
    let written = out.write_all(format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes()).and_then(|()| out.sync_all()).and_then(|()| fs::rename(&new, file));
    if written.is_err() {
        _ = fs::remove_file(&new);
    }
    Ok(written?)
}

/// Changes a file of names and texts. Others who do the same wait, so that nothing gets lost.
fn change(file: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    private_dir(dir)?;
    let lock = open_or_make(|| File::create(file.with_extension("lock")))?;
    lock.lock()?;
    let mut all = read(file)?.unwrap_or_default();
    change(&mut all);
    write_private(file, &all)
}

fn text(file: &Path, key: &str) -> Result<Option<String>> {
    Ok(read::<Map<String, Value>>(file)?.and_then(|all| Some(all.get(key)?.as_str()?.to_string())))
}

// --- Which project ---

/// Which hub and project a directory belongs to, in its `.knujia/config.json`. An agent's
/// directory also says whose it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub hub: String,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl Config {
    pub fn read(dir: &Path) -> Result<Option<Config>> {
        read(&dir.join(".knujia/config.json"))
    }

    pub fn write(&self, dir: &Path) -> Result<()> {
        private_dir(dir)?;
        let own = Own::make(dir, ".knujia".as_ref())?;
        // Git doesn't see what is in here, whether it is there already or comes later. With `*` ripgrep would find
        // nothing for the agents either, whose directories are below.
        own.write(".gitignore", b"/*\n")?;
        own.write("config.json", format!("{}\n", serde_json::to_string_pretty(self)?).as_bytes())?;
        Ok(own.file("config.json", OFlags::RDONLY)?.sync_all()?)
    }
}

/// The token in the directory of an agent. No link leads to that of another: it would be that one.
pub fn agent_token(dir: &Path) -> Result<Option<String>> {
    let name = dir.join(".knujia/config.json");
    let text = match Own::open(dir, ".knujia".as_ref()).map_err(Into::into).and_then(|own| own.read("config.json")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        text => text.map_err(|e| err!("damaged", "{} can't be read: {e}.", name.display()))?,
    };
    // Without one it is like a new agent, and gets another.
    Ok(serde_json::from_slice::<Config>(&text).ok().and_then(|config| config.token))
}

/// The nearest directory that belongs to a project, looking upwards.
pub fn find(from: &Path) -> Result<Option<(PathBuf, Config)>> {
    for dir in from.ancestors() {
        if let Some(config) = Config::read(dir)? {
            return Ok(Some((dir.to_path_buf(), config)));
        }
        if let Some(main) = main_of(dir)
            && let Some(config) = Config::read(&main)?
        {
            return Ok(Some((main, config)));
        }
    }
    Ok(None)
}

/// The folder that this directory is a worktree of. Programs give their agents one, and it is another
/// door to the same project. Git writes it down on both sides, so a file that somebody has brought
/// along opens no project of the person.
pub fn main_of(dir: &Path) -> Option<PathBuf> {
    let read = |file: &Path| {
        let mut text = String::new();
        file.is_file().then(|| File::open(file).ok()?.take(1 << 14).read_to_string(&mut text).ok()).flatten()?;
        Some(text)
    };
    let git = dir.join(".git");
    let place = dir.join(read(&git)?.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
    let back = place.join(read(&place.join("gitdir"))?.trim()).canonicalize().ok()?;
    let all = place.parent().filter(|all| all.ends_with(".git/worktrees") && Some(back) == git.canonicalize().ok())?;
    all.ancestors().nth(2).map(Path::to_path_buf)
}

// --- Who ---

/// A person's token for a hub.
pub fn person_token(hub: &str) -> Result<Option<String>> {
    text(&home()?.join("credentials.json"), hub)
}

pub fn save_token(hub: &str, token: &str) -> Result<()> {
    change(&home()?.join("credentials.json"), |all| _ = all.insert(hub.into(), token.into()))
}

/// Which agent each conversation is. Those behind walls must not read that, and are known by the
/// directory they are in.
fn sessions(project_dir: &Path) -> Result<Map<String, Value>> {
    let file = project_dir.join(".knujia/sessions.json");
    if File::open(&file).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
        return Ok(Map::new());
    }
    Ok(read(&file)?.unwrap_or_default())
}

/// Which agent a conversation is. Conversations outlive processes: a resumed one is the same agent.
pub fn session_agent(project_dir: &Path, session: &str) -> Result<Option<String>> {
    Ok(sessions(project_dir)?.get(session).and_then(Value::as_str).map(String::from))
}

/// Whether an agent works in this conversation, also as a helper in it. `None` if it isn't known in
/// which one it works.
pub fn works_in(project_dir: &Path, agent: &str, session: Option<&str>) -> Result<Option<bool>> {
    let all = sessions(project_dir)?;
    let mut own = all.iter().filter(|(_, name)| *name == agent).map(|(own, _)| own).peekable();
    Ok(own.peek().is_some().then(|| own.any(|own| own.split('/').next() == session)))
}

/// More than anyone can have open. The oldest are forgotten.
const SESSIONS: usize = 1000;

pub fn remember_session(project_dir: &Path, session: &str, agent: &str) -> Result<()> {
    change(&project_dir.join(".knujia/sessions.json"), |all| {
        all.shift_remove(session);
        all.insert(session.into(), agent.into());
        let too_many = all.len().saturating_sub(SESSIONS);
        *all = std::mem::take(all).into_iter().skip(too_many).collect();
    })
}

fn crew(project_dir: &Path) -> PathBuf {
    project_dir.join(".knujia/crew.json")
}

/// The hub starts this agent by itself, behind walls. That is written down where it can't write.
pub fn remember_crew(project_dir: &Path, agent: &str) -> Result<()> {
    change(&crew(project_dir), |all| _ = all.insert(agent.into(), true.into()))
}

pub fn is_in_crew(project_dir: &Path, agent: &str) -> Result<bool> {
    Ok(read::<Map<String, Value>>(&crew(project_dir))?.is_some_and(|all| all.contains_key(agent)))
}

// --- The hub on this computer ---

/// The hub of this home, which also looks after all folders on this computer, whatever hub they belong to.
/// The first time it begins.
pub fn own_hub() -> Result<String> {
    known_hub()?.map_or_else(|| begin(None), Ok)
}

/// The hub of this home, if there ever was one.
pub fn known_hub() -> Result<Option<String>> {
    let known = read::<Map<String, Value>>(&home()?.join("credentials.json"))?.unwrap_or_default();
    Ok(known.keys().find(|hub| is_local(hub)).cloned())
}

fn address(hub: &str) -> &str {
    hub.strip_prefix("http://").unwrap_or(hub).split('/').next().unwrap_or_default()
}

/// Whether a hub is one that we may start. Another name for this computer, such as localhost, can be
/// the end of a tunnel to a hub elsewhere.
pub fn is_local(hub: &str) -> bool {
    hub.starts_with("http://") && address(hub).split(':').next() == Some("127.0.0.1")
}

#[derive(Debug, Deserialize)]
struct About {
    /// Its version.
    knujia: String,
    pid: u32,
}

/// How long the hub may take to accept a connection. It does nothing else in that place.
const ACCEPTS: Duration = Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 5 });

/// Whether this home's hub has taken a connection. Anybody can listen on a port that the hub has left, say that they
/// are the hub, and wait for a token. But only the hub has its file locked, and nobody behind walls can write that.
/// `false` if we can't know, because we are behind walls ourselves. The error says who has it instead.
pub fn is_with_hub(stream: &TcpStream) -> io::Result<bool> {
    let home = home().map_err(|e| io::Error::other(e.to_string()))?;
    let hidden = match File::open(home.join("hub/hub.pid")) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => true,
        // An agent that the hub has started has a home of its own, which never had a hub.
        Err(_) => inside(),
        Ok(_) => false,
    };
    if hidden || std::env::var_os("CODEX_SANDBOX").is_some() {
        return Ok(false);
    }
    let (begun, mut seen, mut pause) = (Instant::now(), Instant::now(), Duration::from_millis(1));
    loop {
        let hub = running(&home).and_then(|pid| i32::try_from(pid).ok());
        if hub.is_some_and(|pid| taker(stream, [pid]).is_some()) {
            return Ok(true);
        }
        // It went to a hub that has ended since. The one that is there now doesn't know of it.
        if is_over(stream) {
            return Err(io::Error::new(ErrorKind::ConnectionReset, "it hung up before it had heard anything"));
        }
        // One that is just ending can't be looked into either.
        if hub.is_none_or(can_look) {
            seen = Instant::now();
        } else if seen.elapsed() > Duration::from_secs(1) {
            return Ok(false);
        }
        if hub.is_none() || begun.elapsed() > ACCEPTS {
            let hub = hub.map_or("no hub runs in this home".into(), |pid| format!("the hub is process {pid}"));
            let taker = taker(stream, processes()).map_or("nobody that we can see".into(), |pid| format!("process {pid}"));
            return Err(io::Error::new(ErrorKind::ConnectionRefused, format!("{hub}, but {taker} has taken the connection to its port")));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

/// Asks who is there. `None` if nobody answers, or not a hub, or on this computer another one than ours.
fn about(hub: &str) -> Option<About> {
    let patience = Duration::from_secs(2);
    // A name such as localhost has several, and not each of them leads to a hub.
    let mut stream = address(hub).to_socket_addrs().ok()?.find_map(|address| TcpStream::connect_timeout(&address, patience).ok())?;
    if is_local(hub) {
        is_with_hub(&stream).ok()?;
    }
    stream.set_read_timeout(Some(patience)).ok()?;
    stream.write_all(format!("GET /api HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", address(hub)).as_bytes()).ok()?;
    let mut answer = String::new();
    stream.take(64 * 1024).read_to_string(&mut answer).ok()?;
    serde_json::from_str(answer.split_once("\r\n\r\n")?.1).ok()
}

/// Whether a hub answers, asked once.
pub fn is_there(hub: &str) -> bool {
    about(hub).is_some()
}

/// Set in the shells of agents. The hub isn't part of anyone's conversation, and neither are the
/// agents it starts.
const CONVERSATION: [&str; 12] = [
    "AI_AGENT", "ANTIGRAVITY_AGENT", "ANTIGRAVITY_CONVERSATION_ID", "CLAUDECODE", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_TASK_LIST_ID", "CODEX_SESSION_ID", "CODEX_THREAD_ID", "GEMINI_SESSION_ID",
];

/// The PATH without the tools that the program of an agent has put in front for itself. Checks get the PATH of
/// the hub, and can't read there.
fn path_of_a_person() -> Option<OsString> {
    let own = [".claude", ".codex", ".gemini"].map(|name| std::env::home_dir().unwrap_or_default().join(name));
    let path = std::env::var_os("PATH")?;
    std::env::join_paths(std::env::split_paths(&path).filter(|dir| !own.iter().any(|own| dir.starts_with(own)))).ok()
}

/// Closes what whoever started us had open. For what stays, before it opens anything: who reads the output
/// of another program to its end would wait for us. On macOS nobody who starts two at once can prevent that.
pub fn let_go() {
    let open: Vec<i32> = std::fs::read_dir("/dev/fd").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    // SAFETY: nothing in here has opened a file yet, so none of them belongs to anybody.
    open.into_iter().filter(|fd| *fd > 2).for_each(|fd| _ = unsafe { libc::close(fd) });
}

/// How long a hub may take to begin, and to end. Tests run beside many others, and have more time.
const SLOW: Duration = Duration::from_secs(if cfg!(debug_assertions) { 300 } else { 20 });

/// Makes sure that a hub on this computer runs, and isn't older than we are.
pub fn ensure(hub: &str) -> Result<()> {
    if about(hub).is_some_and(|there| !is_older(&there.knujia, VERSION) || there.pid == std::process::id()) {
        return Ok(());
    }
    begin(Some(hub)).map(drop)
}

/// Starts this home's hub, unless somebody else has done so meanwhile. The first time there is no address yet, and
/// it gets the first port that is free: others on this computer may have a hub too.
fn begin(hub: Option<&str>) -> Result<String> {
    // It would be locked in with whoever started it.
    if std::env::var_os("CODEX_SANDBOX").is_some() {
        return Err(err!("hub_down", "The hub can't be started or reached from inside this sandbox.").status(503).next("Use Knujia's tools instead of the command line: they run outside of it."));
    }
    let home = home()?;
    // The hub itself, whose keeper still looks after a directory while it ends. It can't wait for itself, and
    // whoever needs the next one starts it.
    if running(&home) == Some(std::process::id()) {
        fail!("hub_down", "The hub ends.");
    }
    let data = home.join("hub");
    let lock = DirBuilder::new().recursive(true).mode(0o700).create(&data).and_then(|()| open_or_make(|| File::create(home.join("start.lock"))));
    let lock = match lock {
        // Behind walls. Somebody outside starts it again, so it is only away for a moment.
        Err(e) if e.kind() == ErrorKind::PermissionDenied && hub.is_some() => return Ok(hub.unwrap_or_default().into()),
        lock => lock?,
    };
    lock.lock()?;
    let free = || (7420..7520).find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok()).unwrap_or(7420);
    let hub = match hub.map(String::from) {
        Some(hub) => hub,
        // By now it is written down, if somebody else was quicker.
        None => known_hub()?.unwrap_or_else(|| format!("http://127.0.0.1:{}", free())),
    };
    // Somebody else may have done it while we waited.
    if let Some(there) = about(&hub) {
        if !is_older(&there.knujia, VERSION) {
            return Ok(hub);
        }
        stop()?;
    }
    let mut log = OpenOptions::new().create(true).read(true).append(true).mode(0o600).open(data.join("hub.log"))?;
    let (mut begin, mut begins, mut tries) = (0, None, 0);
    let until = Instant::now() + SLOW;
    while Instant::now() < until {
        if about(&hub).is_some() {
            return Ok(hub);
        }
        match begins.as_mut().map(|says: &mut PipeReader| says.read(&mut [0])) {
            Some(Err(e)) if e.kind() == ErrorKind::WouldBlock => {}
            // It has ended, and says why. If it doesn't, somebody has stopped it, which says nothing about the next one.
            Some(Ok(0)) if running(&home).is_none() && log.metadata()?.len() > begin => break,
            Some(_) => begins = None,
            // On a busy computer one can be there, and take long to answer. Another one would only fail.
            None if running(&home).is_some() => {}
            None if tries == 3 => break,
            None => {
                (begin, tries) = (log.metadata()?.len(), tries + 1);
                begins = Some(start(&home, &hub, &log)?);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ended = running(&home).map_or(String::new(), |pid| format!(": process {pid} is the hub of this home, but doesn't answer at {hub}"));
    let mut said = String::new();
    log.seek(SeekFrom::Start(begin))?;
    _ = log.take(4000).read_to_string(&mut said);
    Err(err!("hub_down", "The hub on this computer did not start{ended}. {}", said.split_whitespace().collect::<Vec<_>>().join(" ")).status(503).next(format!("See {}.", data.join("hub.log").display())))
}

/// Starts the hub as nobody's child. The programs of agents end what their conversations have started, with all
/// that comes from it, and the hub is there for everybody. What it says comes to its end without a word if it
/// ends before it is there.
fn start(home: &Path, hub: &str, log: &File) -> Result<PipeReader> {
    let (hears, says) = std::io::pipe()?;
    rustix::io::ioctl_fionbio(&hears, true)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("serve").arg("--port").arg(address(hub).rsplit_once(':').map_or("80", |(_, port)| port));
    CONVERSATION.iter().for_each(|name| _ = command.env_remove(name));
    command.envs(path_of_a_person().map(|path| ("PATH", path)));
    command.current_dir(home).stdin(Stdio::null()).stdout(says).stderr(log.try_clone()?).process_group(0);
    // SAFETY: between fork and exec it makes system calls only.
    unsafe {
        command.pre_exec(|| match libc::fork() {
            0 => Ok(()),
            -1 => Err(std::io::Error::last_os_error()),
            _ => libc::_exit(0),
        });
    }
    command.spawn()?.wait()?;
    Ok(hears)
}

/// The process of this home's hub. It keeps its file locked as long as it lives, and only then is the number in
/// it surely its own. After a crash it may belong to any program.
pub fn running(home: &Path) -> Option<u32> {
    use rustix::fs::{FlockOperation, flock};
    let mut file = File::open(home.join("hub/hub.pid")).ok()?;
    if flock(&file, FlockOperation::NonBlockingLockShared) != Err(rustix::io::Errno::WOULDBLOCK) {
        _ = flock(&file, FlockOperation::Unlock);
        return None;
    }
    let mut pid = String::new();
    file.read_to_string(&mut pid).ok()?;
    pid.trim().parse().ok()
}

/// Stops the hub of this home. It starts again when somebody needs it, and goes on with what it
/// was doing. Says whether it ran.
pub fn stop() -> Result<bool> {
    use rustix::process::{Pid, Signal, kill_process};
    let home = home()?;
    let Some(pid) = running(&home) else { return Ok(false) };
    if let Some(process) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
        kill_process(process, Signal::TERM)?;
    }
    let until = Instant::now() + SLOW;
    while running(&home) == Some(pid) {
        if Instant::now() > until {
            fail!("busy", "The hub (process {pid}) does not stop.");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(true)
}

/// Compares versions such as 0.10.2. What isn't a number counts as 0.
pub(crate) fn is_older(this: &str, that: &str) -> bool {
    let parts = |version: &str| version.split(['.', '-']).take(3).map(|n| n.parse().unwrap_or(0)).collect::<Vec<u32>>();
    parts(this) < parts(that)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_knows_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { hub: "http://127.0.0.1:7420".into(), project: "p".into(), agent: None, token: None };
        config.write(dir.path()).unwrap();
        let deep = dir.path().join("a/b");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(find(&deep).unwrap(), Some((dir.path().to_path_buf(), config)));
        fs::write(dir.path().join(".knujia/config.json"), "{").unwrap();
        assert!(find(&deep).unwrap_err().is("damaged"));
    }

    #[test]
    fn sessions_are_kept_when_many_come_at_once() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for n in 0..16 {
                let dir = dir.path();
                scope.spawn(move || remember_session(dir, &format!("s{n}"), &format!("a{n}")).unwrap());
            }
        });
        for n in 0..16 {
            assert_eq!(session_agent(dir.path(), &format!("s{n}")).unwrap(), Some(format!("a{n}")));
        }
        assert_eq!(session_agent(dir.path(), "x").unwrap(), None);
        // As behind the walls of an agent that the hub has started.
        fs::set_permissions(dir.path().join(".knujia/sessions.json"), std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        assert_eq!(session_agent(dir.path(), "s1").unwrap(), None);
    }

    #[test]
    fn files_are_private_and_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/credentials.json");
        write_private(&file, &"secret").unwrap();
        write_private(&file, &"other").unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_is_whole_when_many_threads_write_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/config.json");
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let file = &file;
                scope.spawn(move || (0..20).for_each(|i| write_private(file, &(thread, i)).unwrap()));
            }
        });
        assert!(read::<(i32, i32)>(&file).unwrap().is_some());
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn only_a_hub_on_this_computer_is_ours() {
        for hub in ["http://127.0.0.1:7420", "http://127.0.0.1"] {
            assert!(is_local(hub), "{hub}");
        }
        for hub in ["http://localhost:7420", "https://127.0.0.1", "http://example.org:7420", "http://127.0.0.1.example.org", ""] {
            assert!(!is_local(hub), "{hub}");
        }
    }

    #[test]
    fn versions_have_an_order() {
        assert!(is_older("0.2.0", "0.10.0") && is_older("0.2.0", "0.2.1") && !is_older("0.2.0", "0.2.0") && !is_older("1.0.0", "0.9.9"));
    }
}
