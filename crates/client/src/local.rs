//! What lies on this computer: which hub and which project a directory belongs to, tokens, which
//! conversation is which agent, and the hub itself if it runs here.

use crate::connection::new_id;
use crate::line::{Address, Line};
use knujia_core::{Hash, Result, VERSION, err, fail, plug};
use crate::other_end::{can_look, has_taken, is_over};
use knujia_folder::{Own, open_or_make};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use rustix::fs::OFlags;
use rustix::io::Errno;
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, PipeReader, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static HOME: OnceLock<PathBuf> = OnceLock::new();
static IS_HUB: AtomicBool = AtomicBool::new(false);

/// For the process of a hub: it never starts another one. When it ends, its home may belong to the next one already.
pub(crate) fn is_a_hub() {
    IS_HUB.store(true, Ordering::Relaxed);
}

/// For tests: the home of everybody in this process, without changing the environment. The hub of this home is
/// this process too, or nobody would trust the hubs in it.
pub fn use_home(dir: PathBuf) -> Result<()> {
    private_dir(&dir.join("hub"))?;
    let mut pid = File::create(dir.join("hub/hub.pid"))?;
    write!(pid, "{}", std::process::id())?;
    pid.lock()?;
    std::mem::forget(pid);
    is_a_hub();
    _ = HOME.set(dir);
    make_key()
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

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// How any shell of this person starts this program.
pub fn program() -> String {
    match std::env::var("KNUJIA_HOME") {
        Ok(home) => format!("KNUJIA_HOME={0} {0}/bin/knujia", quoted(&home)),
        Err(_) => "~/.knujia/bin/knujia".into(),
    }
}

/// What to type for it here. Nobody has put it into the PATH for them, so its name alone may say nothing to a shell.
pub fn typed() -> String {
    let is_known = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("knujia").is_file()));
    let is_there = home().is_ok_and(|home| home.join("bin/knujia").is_file());
    if is_known || !is_there { "knujia".into() } else { program() }
}

// --- Files that are whole or not there ---

pub(crate) fn read<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    parse(file, fs::read(file))
}

fn parse<T: DeserializeOwned>(file: &Path, text: io::Result<Vec<u8>>) -> Result<Option<T>> {
    match text {
        Ok(text) => serde_json::from_slice(&text).map(Some).map_err(|e| err!("damaged", "{} is damaged: {e}.", file.display()).next("Repair it. If you can't, delete it.")),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Makes a directory that only its owner can look into.
pub fn private_dir(dir: &Path) -> Result<()> {
    Ok(DirBuilder::new().recursive(true).mode(0o700).create(dir)?)
}

/// Whether something new can be made in a directory.
pub fn may_write(dir: &Path) -> io::Result<()> {
    Ok(rustix::fs::access(dir, rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK)?)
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
pub(crate) fn change(file: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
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

/// What is in the file. The mark says that this computer has connected the directory itself. Without it, whoever clones a
/// repository or unpacks an archive could get one that says it is their folder of a project of theirs, and all that is in
/// it would be taken for their own edits.
#[derive(Serialize, Deserialize)]
struct Marked {
    #[serde(flatten)]
    config: Config,
    #[serde(default)]
    mark: String,
}

impl Config {
    /// `None` too if it is from somewhere else.
    pub fn read(dir: &Path) -> Result<Option<Config>> {
        // First, because whoever makes it changes the files.
        let key = key()?;
        let Some(Marked { config, mark }) = marked(dir)? else { return Ok(None) };
        let is_ours = match key {
            Some(key) => config.mark(&key) == mark,
            // It is written down where the folders are, and behind walls nobody sees either.
            None => note("places", dir)?.try_exists().unwrap_or(true),
        };
        Ok(is_ours.then_some(config))
    }

    pub fn write(&self, dir: &Path) -> Result<()> {
        self.write_with(key()?, dir)
    }

    fn mark(&self, key: &str) -> String {
        Hash::of_parts(&[key, &self.hub, "\n", &self.project].map(str::as_bytes)).to_string()
    }

    fn write_with(&self, key: Option<String>, dir: &Path) -> Result<()> {
        let marked = Marked { mark: key.map_or_else(String::new, |key| self.mark(&key)), config: self.clone() };
        private_dir(dir)?;
        let own = Own::make(dir, ".knujia".as_ref()).map_err(|e| err!("no_place", "Knujia can't write into {}: {e}.", dir.join(".knujia").display()).next("If that is a link or a file from somebody else, put it away and do the same again."))?;
        // Git doesn't see what is in here, whether it is there already or comes later. With `*` ripgrep would find
        // nothing for the agents either, whose directories are below.
        own.write(".gitignore", b"/*\n")?;
        own.write("config.json", format!("{}\n", serde_json::to_string_pretty(&marked)?).as_bytes())?;
        Ok(own.file("config.json", OFlags::RDONLY)?.sync_all()?)
    }
}

/// A link would lead to that of another directory, whose mark is good.
fn marked(dir: &Path) -> Result<Option<Marked>> {
    let own = dir.join(".knujia");
    let text = match Own::open(&own, "".as_ref()) {
        // Walls that hide ~/.knujia have it above everything in there.
        Err(Errno::PERM | Errno::ACCESS) => return Ok(None),
        own => own.map_err(io::Error::from).and_then(|own| own.read("config.json")),
    };
    match text {
        Err(e) if e.raw_os_error() == Some(Errno::LOOP.raw_os_error()) => Ok(None),
        text => parse(&own.join("config.json"), text),
    }
}

/// What only this computer knows, so that nobody else can make a mark. `None` before there is one, and in a sandbox that
/// doesn't let us read it: whoever is in there has no access to anything but their own directory anyway.
fn key() -> Result<Option<String>> {
    let file = home()?.join(KEY);
    if File::open(&file).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) { Ok(None) } else { text(&file, "key") }
}

const KEY: &str = "mark.json";

/// The random part of the token that this computer gets for a code. It is the same if it has to ask again.
pub fn mine(code: &str) -> Result<String> {
    make_key()?;
    Ok(Hash::of_parts(&[key()?.unwrap_or_else(new_id).as_bytes(), b" comes in with ", code.as_bytes()]).to_string()[..48].into())
}

/// Makes the key if there is none. What was looked after before that is the person's, and gets its mark.
pub fn make_key() -> Result<()> {
    let home = home()?;
    let file = home.join(KEY);
    if file.exists() {
        return Ok(());
    }
    change(&file, |all| {
        all.entry("key").or_insert_with(|| {
            let key = new_id();
            for dir in places(&home) {
                if let Ok(Some(marked)) = marked(&dir) {
                    _ = marked.config.write_with(Some(key.clone()), &dir);
                }
            }
            key.into()
        });
    })
}

/// Where this computer writes down something about a folder. Not in there, because a folder can be from anybody.
pub fn note(what: &str, folder: &Path) -> Result<PathBuf> {
    Ok(home()?.join(what).join(&Hash::of(folder.as_os_str().as_encoded_bytes()).to_string()[..16]))
}

/// The folders on this computer that anybody has worked in.
pub fn places(home: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(home.join("places")).into_iter().flatten().flatten();
    all.filter_map(|place| serde_json::from_slice(&fs::read(place.path()).ok()?).ok()).collect()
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
    save_moved(hub, hub, token)
}

/// The same for the hub of this home, which was somewhere else before.
pub fn save_moved(was: &str, hub: &str, token: &str) -> Result<()> {
    change(&home()?.join("credentials.json"), |all| {
        if was != hub {
            all.shift_remove(was);
        }
        all.insert(hub.into(), token.into());
    })
}

/// Which agent each conversation is.
fn sessions(project_dir: &Path) -> Result<Map<String, Value>> {
    Ok(read(&project_dir.join(".knujia/sessions.json"))?.unwrap_or_default())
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

/// The hubs on other computers on which this person has an account.
pub fn hubs_elsewhere() -> Result<Vec<String>> {
    let known = read::<Map<String, Value>>(&home()?.join("credentials.json"))?.unwrap_or_default();
    Ok(known.keys().filter(|hub| !is_local(hub)).cloned().collect())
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
    /// A hub for others doesn't say it.
    pid: Option<u32>,
}

/// How long the hub may take to accept a connection. It does nothing else in that place.
const ACCEPTS: Duration = Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 5 });

/// Whether this home's hub has taken a connection. Anybody can listen on a port that the hub has left, say that they
/// are the hub, and wait for a token. But only the hub has its file locked, and nobody behind walls can write that.
/// `false` if we can't know, because an agent's program has us in its sandbox. Who has it instead isn't looked for: while somebody
/// looks through the sockets of a program, macOS can end a connection that this program shares with another one.
pub fn is_with_hub(stream: &TcpStream) -> io::Result<bool> {
    let home = home().map_err(|e| io::Error::other(e.to_string()))?;
    let hidden = File::open(home.join("hub/hub.pid")).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
    if hidden || std::env::var_os("CODEX_SANDBOX").is_some() {
        return Ok(false);
    }
    let (begun, mut seen, mut pause) = (Instant::now(), Instant::now(), Duration::from_millis(1));
    loop {
        let hub = running(&home).and_then(|pid| i32::try_from(pid).ok());
        if hub.is_some_and(|pid| has_taken(pid, stream)) {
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
            return Err(io::Error::new(ErrorKind::ConnectionRefused, format!("{hub}, and somebody else has the connection to its port")));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

/// Asks who is there. `None` if nobody answers, or not a hub, or on this computer another one than ours.
fn about(hub: &str) -> Option<About> {
    let (to, patience) = (Address::of(hub).ok()?, Duration::from_secs(2));
    let mut stream = Line::open(&to, patience).ok()?;
    if is_local(hub) {
        is_with_hub(stream.socket()).ok()?;
    }
    stream.socket().set_read_timeout(Some(patience)).ok()?;
    stream.write_all(format!("GET /api HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", to.host()).as_bytes()).ok()?;
    let mut answer = String::new();
    stream.take(64 * 1024).read_to_string(&mut answer).ok()?;
    serde_json::from_str(answer.split_once("\r\n\r\n")?.1).ok()
}

/// Whether a hub answers, asked once.
pub fn is_there(hub: &str) -> bool {
    about(hub).is_some()
}

/// Set in the shells of agents. The hub isn't part of anyone's conversation.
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
    if about(hub).is_some_and(|there| !is_older(&there.knujia, VERSION) || there.pid == Some(std::process::id())) {
        return Ok(());
    }
    let there = begin(Some(hub))?;
    if there != hub {
        return Err(err!("hub_moved", "The hub of this computer is at {there} now, because another program has the port that it had.").status(503).next("Do the same again."));
    }
    Ok(())
}

/// Something is in the way of this home's hub.
pub const STUCK: &str = "hub_stuck";

/// Starts this home's hub, unless somebody else has done so meanwhile. The first time there is no address yet: the
/// hub writes it down as soon as it has one.
fn begin(hub: Option<&str>) -> Result<String> {
    // It would be locked in with whoever started it.
    if std::env::var_os("CODEX_SANDBOX").is_some() {
        return Err(err!("hub_down", "The hub can't be started or reached from inside this sandbox.").status(503).next("Use Knujia's tools instead of the command line: they run outside of it."));
    }
    // Its keeper still looks after a directory while it ends. Whoever needs the next one starts it.
    if IS_HUB.load(Ordering::Relaxed) {
        fail!("hub_down", "The hub ends.");
    }
    let home = home()?;
    let data = home.join("hub");
    let lock = DirBuilder::new().recursive(true).mode(0o700).create(&data).and_then(|()| open_or_make(|| File::create(home.join("start.lock"))));
    let lock = match lock {
        // In a sandbox. Somebody outside starts it again, so it is only away for a moment.
        Err(e) if e.kind() == ErrorKind::PermissionDenied && hub.is_some() => return Ok(hub.unwrap_or_default().into()),
        lock => lock?,
    };
    lock.lock()?;
    let known = known_hub()?;
    let mut hub = hub.map(String::from).or(known.clone());
    // Somebody else may have done it while we waited, and it may have moved.
    for hub in [&hub, &known].into_iter().flatten() {
        match about(hub) {
            Some(there) if !is_older(&there.knujia, VERSION) => return Ok(hub.clone()),
            Some(_) => _ = stop()?,
            None => {}
        }
    }
    let is_known = hub == known;
    let mut log = OpenOptions::new().create(true).read(true).append(true).mode(0o600).open(data.join("hub.log"))?;
    let (mut begin, mut begins, mut tries) = (0, None, 0);
    let until = Instant::now() + SLOW;
    while Instant::now() < until {
        // It says something as soon as it has its address. Before that, somebody else may be at the one that it had.
        let is_coming = match begins.as_mut().map(|says: &mut PipeReader| says.read(&mut [0])) {
            Some(Err(e)) if e.kind() == ErrorKind::WouldBlock => true,
            // It has ended, and says why. If it doesn't, somebody has stopped it, which says nothing about the next one.
            Some(Ok(0)) if running(&home).is_none() && log.metadata()?.len() > begin => break,
            _ => false,
        };
        if !is_coming {
            begins = None;
            if is_known {
                hub = known_hub()?;
            }
            if let Some(hub) = hub.take_if(|hub| about(hub).is_some()) {
                return Ok(hub);
            }
            // On a busy computer one can be there, and take long to answer. Another one would only fail.
            if running(&home).is_none() {
                if tries == 3 {
                    break;
                }
                (begin, tries) = (log.metadata()?.len(), tries + 1);
                begins = Some(start(&home, hub.as_deref().filter(|_| !is_known), &log)?);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ended = running(&home).map_or(String::new(), |pid| format!(": process {pid} is the hub of this home, but doesn't answer"));
    let mut said = String::new();
    log.seek(SeekFrom::Start(begin))?;
    _ = log.take(4000).read_to_string(&mut said);
    Err(err!(STUCK, "The hub on this computer did not start{ended}. {}", said.split_whitespace().collect::<Vec<_>>().join(" ")).status(503).next(format!("See {}.", data.join("hub.log").display())))
}

/// Starts the hub as nobody's child. The programs of agents end what their conversations have started, with all
/// that comes from it, and the hub is there for everybody. What it says comes to its end without a word if it
/// ends before it is there.
fn start(home: &Path, hub: Option<&str>, log: &File) -> Result<PipeReader> {
    let (hears, says) = std::io::pipe()?;
    rustix::io::ioctl_fionbio(&hears, true)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("serve");
    if let Some(hub) = hub {
        command.arg("--port").arg(address(hub).rsplit_once(':').map_or("80", |(_, port)| port));
    }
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
        crate::it::home();
        let dir = tempfile::tempdir().unwrap();
        let config = Config { hub: "http://127.0.0.1:7420".into(), project: "p".into(), agent: None, token: None };
        config.write(dir.path()).unwrap();
        let deep = dir.path().join("a/b");
        fs::create_dir_all(&deep).unwrap();
        let found = Some((dir.path().to_path_buf(), config));
        assert_eq!(find(&deep).unwrap(), found);
        let closed = deep.join(".knujia");
        DirBuilder::new().mode(0o000).create(&closed).unwrap();
        assert_eq!(find(&deep).unwrap(), found);
        fs::remove_dir(closed).unwrap();
        // Only as this computer has written it.
        let file = dir.path().join(".knujia/config.json");
        let ours = fs::read_to_string(&file).unwrap();
        for (from, to) in [("\"p\"", "\"q\""), ("7420", "7421"), ("\"mark\": \"", "\"mark\": \"0"), ("mark", "other")] {
            assert!(ours.contains(from));
            fs::write(&file, ours.replace(from, to)).unwrap();
            assert_eq!(find(&deep).unwrap(), None, "{from}");
        }
        fs::write(file, "{").unwrap();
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
