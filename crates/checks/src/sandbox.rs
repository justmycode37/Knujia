//! What a command may touch. It can read the system and the tools it needs, write only to what is its
//! own, such as its slot, and reach the network. Closed to it: the person's home with all that is in
//! it, the hub's data, other slots, agents' directories, other processes, terminals, disks, and ways to
//! have others act for it.
//!
//! None can be put inside another one. A hub that runs in one of ours (our own tests do, as a check)
//! starts its commands without: the outer one holds them. In a sandbox of somebody else, who may allow
//! everything, nothing runs.
//!
//! On macOS that is Seatbelt. What isn't named is closed, so a service that nobody has thought of is no
//! way out. One gap is left, because no rule closes it: a process can read the arguments and variables
//! of others of the same person. So nothing secret belongs in either.
//!
//! On Linux it is Landlock, from Linux 5.13. Without it nothing runs. Signals to others are only
//! refused from 6.12, and the hub's port only from 6.7. Sockets that are files, such as Docker's, it can
//! only refuse from its version 9.
//! The person's terminals lie where new ones would, so nobody gets any. Nothing refuses to change the
//! mode, the owner or the times of the person's files: Landlock doesn't know these calls, and builds
//! need them for files of their own.

use crate::Slot;
use crate::slots::make_dir;
use knujia_core::{Hash, Result, fail};
use parking_lot::Mutex;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Passed on from the hub's environment. Nothing else is, because it may hold secrets.
pub const PASSED_ON: [&str; 13] = [
    "USER", "LOGNAME", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "SSL_CERT_FILE", "SSL_CERT_DIR", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE", "NODE_EXTRA_CA_CERTS", "JAVA_HOME", "DEVELOPER_DIR", "SDKROOT",
];

/// Where tools live in a person's home. Commands see them in theirs, but can't change them. Named
/// closely, because some keep sign-ins next to them.
pub const TOOLS: [&str; 25] = [
    ".asdf", ".bun/bin", ".cargo/bin", ".deno/bin", ".dotnet", ".local/bin", ".local/share/fnm", ".local/share/mise", ".local/share/uv/python", ".local/share/uv/tools", ".nvm", ".opam", ".pyenv", ".rbenv",
    ".rustup", ".sdkman", ".swiftly", ".volta", "Android/Sdk", "Library/Android/sdk", "Library/Java", "go/bin", "go/pkg/mod/golang.org", "miniconda3", "sdk",
];

/// Everything else can be read, but not written. What is named more exactly counts.
struct Walls {
    /// Can't be read.
    closed: Vec<PathBuf>,
    /// Lies in what is closed, and can be read.
    open: Vec<PathBuf>,
    /// Directories that can be read and written, but not removed or replaced: the next one to work
    /// there would follow whatever stands in their place.
    own: Vec<PathBuf>,
    /// The directory that all of this is for. The walls are marked with it, and that is how [`sweep`]
    /// finds whoever is behind them.
    whose: PathBuf,
}

/// The ports of the hubs in this process. Nobody behind walls gets there: a product would read all projects
/// with what the browser of whoever looks at it sends along.
static HUBS: Mutex<Vec<u16>> = Mutex::new(vec![]);

/// Until it is dropped, nobody who is put behind walls can take the place of the hub on this port,
/// where whoever asks the hub would send them a token.
pub struct Guarded(u16);

pub fn guard(port: u16) -> Guarded {
    HUBS.lock().push(port);
    Guarded(port)
}

impl Drop for Guarded {
    fn drop(&mut self) {
        let mut hubs = HUBS.lock();
        if let Some(at) = hubs.iter().position(|port| *port == self.0) {
            hubs.swap_remove(at);
        }
    }
}

/// Puts a program behind walls, with a home and a place for temporary files in the directory that they are for,
/// which are made if they aren't there. Call it before the program is added as an argument.
fn confine(command: &mut Command, walls: &Walls) -> Result<()> {
    // Both systems know only real paths.
    let real = |paths: &[PathBuf]| paths.iter().map(|path| path.canonicalize().unwrap_or_else(|_| path.clone())).collect();
    // On Linux, .NET keeps private keys next to its programs.
    let keys: Vec<_> = walls.open.iter().filter(|path| path.ends_with(".dotnet")).map(|path| path.join("corefx")).collect();
    let closed = [&walls.closed[..], &shared(), &keys].concat();
    let own = walls.own.iter().map(|path| itself(path)).collect::<Result<_>>()?;
    let dir = &walls.whose;
    system::confine(command, &Walls { closed: real(&closed), open: real(&walls.open), own, whose: real_path(dir) })?;
    leave_processes(command);
    make_dir(dir, "home")?;
    make_dir(dir, "tmp")?;
    live_in(command, dir)
}

/// A person may only have so many processes. Of those that are still free, half stay theirs, or whoever
/// starts others without end would leave them none to stop it with.
fn leave_processes(command: &mut Command) {
    let Some(most) = getrlimit(Resource::Nproc).current.filter(|_| !inside()) else { return };
    let Some(limit) = leaves_half(most, system::running() as u64) else { return };
    let limit = Some(limit);
    // SAFETY: it makes a single system call.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, move || Ok(setrlimit(Resource::Nproc, Rlimit { current: limit, maximum: limit })?));
    }
}

/// What runs is counted for everybody on the computer, so it can be more than one person may have. Then nothing
/// is known, and a limit above their own would be refused.
fn leaves_half(most: u64, running: u64) -> Option<u64> {
    most.checked_sub(running).map(|free| running + free / 2)
}

/// Keeps what the hub has open from a program that it starts: one that runs for long would hold the output
/// of another, whose reader then waits for it. Linux opens nothing that could be passed on.
pub fn only_its_own(#[cfg_attr(not(target_os = "macos"), expect(unused_variables))] command: &mut Command) {
    #[cfg(target_os = "macos")]
    // SAFETY: between fork and exec it makes system calls only and touches only stack memory.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, || {
            let mut fds = [std::mem::MaybeUninit::<libc::proc_fdinfo>::uninit(); 1024];
            let bytes = libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size_of_val(&fds) as libc::c_int);
            if bytes >= 0 && (bytes as usize) < size_of_val(&fds) {
                let count = bytes as usize / size_of::<libc::proc_fdinfo>();
                for info in &fds[..count] {
                    let fd = info.assume_init().proc_fd;
                    if fd >= 3 {
                        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    }
                }
            } else {
                (3..libc::getdtablesize()).for_each(|fd| _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC));
            }
            Ok(())
        });
    }
}

/// The real path of something that may not be there any more.
fn real_path(path: &Path) -> PathBuf {
    path.parent().and_then(|dir| dir.canonicalize().ok()).map_or_else(|| path.into(), |dir| dir.join(path.file_name().unwrap_or_default()))
}

/// The real path of a directory that is no link itself. Whoever was in there before may have put one
/// in its place, and its target would be open to the next.
fn itself(path: &Path) -> Result<PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        fail!("not_a_directory", "Something else is where the directory {} should be, or a link.", path.display());
    }
    Ok(path.canonicalize()?)
}

/// Where everybody leaves files for a while, and other disks: nobody knows what others have there. And what
/// the system writes down about everything that happens, which whoever may administer the computer can read.
fn shared() -> Vec<PathBuf> {
    let others: &[&str] = if cfg!(target_os = "macos") { &["/Volumes", "/Library/Logs", "/var/db/diagnostics"] } else { &["/media", "/mnt"] };
    let temporary = [std::env::temp_dir()].into_iter().chain(system::temporary());
    ["/tmp", "/var/tmp", "/var/log"].iter().chain(others).map(PathBuf::from).chain(temporary).collect()
}

fn walls_of(slot: &Slot) -> Walls {
    Walls {
        closed: [&[slot.person().into(), slot.dir().into()], slot.closed()].concat(),
        open: tools(slot.person()),
        own: ["files", "home", "tmp"].map(|name| slot.dir().join(name)).into(),
        whose: slot.dir().into(),
    }
}

/// The command for a slot, to which the program and its arguments are added.
pub fn command(slot: &Slot) -> Result<Command> {
    // It starts outside of the walls and is looked for on the PATH of the check, where that has a
    // directory of its own on macOS.
    let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/nice" } else { "nice" });
    command.args(["-n", "10"]);
    confine(&mut command, &walls_of(slot))?;
    command.current_dir(slot.files());
    Ok(command)
}

/// Gives a program a home that isn't the person's, and of the hub's variables only the harmless ones.
fn live_in(command: &mut Command, whose: &Path) -> Result<()> {
    let (home, tmp) = (&whose.join("home"), &whose.join("tmp"));
    command.env_clear();
    // Cargo, and whatever else is written in Rust, asks the keychain which certificates are good. That
    // is closed, because it has the person's passwords too. macOS keeps the same ones in a file.
    if cfg!(target_os = "macos") {
        command.env("SSL_CERT_FILE", "/etc/ssl/cert.pem");
    }
    command.envs(PASSED_ON.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
    // Apple's libraries don't look at HOME. Xcode's tools keep their paths in a file, and otherwise
    // complain that they can't write elsewhere.
    command.env("HOME", home).env("CFFIXED_USER_HOME", home).env("xcrun_db", home.join(".xcrun_db")).env("TMPDIR", tmp).env("SHELL", "/bin/sh");
    // Without it, zsh has no here-documents.
    command.env("TMPPREFIX", tmp.join("zsh"));
    // Chrome doesn't look at TMPDIR.
    command.env("MAC_CHROMIUM_TMPDIR", tmp);
    // Firefox puts its pages in a sandbox, and there is none inside of another one.
    command.env("MOZ_DISABLE_CONTENT_SANDBOX", "1");
    command.envs([("TERM", "dumb"), ("LANG", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" })]);
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    if !cfg!(target_os = "macos") {
        command.env("PATH", path);
        return Ok(());
    }
    make_dir(home, "bin")?;
    let bin = home.join("bin");
    // Shells that people log in with put the system's directories first again.
    let first = "PATH=\"$HOME/bin:$PATH\"\n";
    for (name, text) in [("bin/mktemp", MKTEMP), (".zprofile", first), (".profile", first)] {
        let path = home.join(name);
        knujia_folder::remove_all(&path);
        fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(path)?.write_all(text.as_bytes())?;
    }
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&path))).unwrap_or(path);
    command.env("PATH", path);
    // Neither do they look at TMPDIR, but they can be given a name below where they put their files.
    // Whoever is in a sandbox already can't, and may not know it: a hub drops most variables.
    let outer = std::env::var_os(SUFFIX);
    make_dir(home, "Library/Caches")?;
    let links = temporary_links(whose);
    links.iter().for_each(|link| _ = fs::remove_file(link));
    let made = outer.is_none() && links.iter().zip([tmp, &home.join("Library/Caches")]).all(|(link, place)| std::os::unix::fs::symlink(place, link).is_ok());
    let link = links.first().filter(|_| made);
    if let Some(name) = link.and_then(|link| link.file_name()).or(outer.as_deref()) {
        command.env(SUFFIX, name);
    }
    if let Some(link) = link {
        // Also much shorter: a socket's path may have 104 letters, and the directory can take most
        // of them. With a slash, because that of the system has one, and for `find`.
        // Chrome wants to be told apart from all others.
        ["TMPDIR", "MAC_CHROMIUM_TMPDIR"].iter().for_each(|name| _ = command.env(name, link.join("")));
    }
    Ok(())
}

fn temporary_name(real: &Path) -> String {
    format!("kn-{}", &Hash::of(real.as_os_str().as_encoded_bytes()).to_string()[..8])
}

/// Lead Apple's libraries to the TMPDIR of whoever works for this directory, and to their caches.
pub(crate) fn temporary_links(whose: &Path) -> Vec<PathBuf> {
    let name = temporary_name(&real_path(whose));
    system::temporary().iter().map(|place| place.join(&name)).collect()
}

const SUFFIX: &str = "DIRHELPER_USER_DIR_SUFFIX";

/// That of macOS doesn't look at TMPDIR. Whoever names a place gets it.
const MKTEMP: &str = r#"#!/bin/sh
for word; do
    case $word in
    -*t*) break ;;
    -*) ;;
    *) exec /usr/bin/mktemp "$@" ;;
    esac
done
exec /usr/bin/mktemp -p "${TMPDIR%/}" "$@"
"#;

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use knujia_core::err;
    use std::collections::BTreeSet;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        /// Zero if the process may do this to that path. Without an operation: whether it is in a sandbox.
        fn sandbox_check(pid: c_int, operation: *const c_char, kind: c_int, ...) -> c_int;
    }

    /// What a question is about: the name of a service. The system's log needs no word about it.
    const SERVICE: c_int = 2 | 0x4000_0000;

    /// Services that nobody offers. Our walls allow the first, and one with a mark behind it. The
    /// others are refused, like whatever they don't name.
    const WALLS: &str = "knujia.walls";
    const WALLS_C: &CStr = c"knujia.walls";
    const REFUSED: &CStr = c"knujia.refused";
    /// The walls of older hubs refuse the one above and allow all others. This tells them from ours.
    const NOBODY: &CStr = c"knujia.nobody";

    /// What the system does for whoever asks happens outside of the walls. So these are the only ones.
    const SERVICES: [&str; 11] = [
        // Who has which number.
        "com.apple.system.opendirectoryd.libinfo", "com.apple.system.opendirectoryd.membership",
        "com.apple.system.notification_center", "com.apple.logd", "com.apple.diagnosticd", "com.apple.bsd.dirhelper",
        // Which files change. Whoever builds again when that happens needs it.
        "com.apple.FSEvents",
        "com.apple.SystemConfiguration.configd",
        // Who runs, for `pgrep` and `pkill`, with which tools end what they have started. `ps` says it too.
        "com.apple.sysmond",
        // Whether a certificate is good.
        "com.apple.trustd", "com.apple.trustd.agent",
    ];

    /// Chrome doesn't start without them, not even without a window. See [`give_up_rights`].
    const WINDOWS: [&str; 2] = ["com.apple.windowserver.active", "com.apple.coreservices.launchservicesd"];

    /// In a person's home. See [`give_up_rights`].
    const ASKED_FOR: [&str; 6] = ["Desktop", "Documents", "Downloads", "Library/Mobile Documents", "Library/CloudStorage", "Library/Containers"];

    /// By such names the parts of a browser find each other.
    const OWN: &str = r"^(org\.chromium|com\.google\.[Cc]hrome)\.[A-Za-z.]*(MachPortRendezvousServer|child_port_handshake)\.|^org\.mozilla\.machname\.";

    /// Whether these are walls like ours, and not just any sandbox.
    pub fn inside() -> bool {
        walled(std::process::id() as c_int)
    }

    pub fn walled(pid: c_int) -> bool {
        is_sandboxed(pid) && marked_cstr(pid, WALLS_C, REFUSED)
    }

    pub fn confine(command: &mut Command, walls: &Walls) -> Result<()> {
        if inside() {
            return Ok(());
        }
        // SAFETY: asks about this process, with no operation and so without further arguments.
        if unsafe { sandbox_check(std::process::id() as c_int, std::ptr::null(), 0) } != 0 {
            return Err(err!("no_walls", "This hub was started in the sandbox of another program, where it can't keep what it starts in its place. So nothing runs here.")
                .next("knujia stop, typed outside of that sandbox. The next command there starts another hub."));
        }
        command.args(["/usr/bin/sandbox-exec", "-p", &profile(walls)]);
        Ok(())
    }

    /// Where Apple's libraries put temporary files, whatever TMPDIR says, and what is worth keeping.
    pub fn temporary() -> Vec<PathBuf> {
        let place = |name| {
            let mut text = [0u8; 1024];
            // SAFETY: it writes no more than the size it is given, and ends the text with a zero.
            let length = unsafe { libc::confstr(name, text.as_mut_ptr().cast(), text.len()) };
            CStr::from_bytes_until_nul(&text).ok().filter(|_| length > 0).map(|text| Path::new(std::ffi::OsStr::from_bytes(text.to_bytes())).into())
        };
        [libc::_CS_DARWIN_USER_TEMP_DIR, libc::_CS_DARWIN_USER_CACHE_DIR].into_iter().filter_map(place).collect()
    }

    /// The last rule that fits counts.
    fn profile(walls: &Walls) -> String {
        let below = |paths: &[PathBuf]| paths.iter().map(|p| format!("(subpath {})", quoted(p))).collect::<String>();
        let own = below(&walls.own);
        // The last rule that fits counts, so whatever lies in something else comes after it.
        let closed = walls.closed.iter().map(|path| (path, "(deny file-read* (subpath PATH))"));
        let mut read: Vec<_> = closed.chain(walls.open.iter().map(|path| (path, "(allow file-read* (subpath PATH))"))).collect();
        read.sort_by_key(|(path, _)| path.components().count());
        let read: String = read.iter().map(|(path, rule)| rule.replace("PATH", &quoted(path))).collect();
        // Whoever finds out where they are looks at each directory on the way, and at links. With the same right
        // for all that is closed, FSEvents would tell the name of every file that changes in there.
        let ways = walls.own.iter().chain(&walls.open).flat_map(|path| path.ancestors().skip(1));
        let ways: BTreeSet<_> = ways.chain(walls.closed.iter().map(PathBuf::as_path)).collect();
        let ways = ways.iter().map(|path| format!("(literal {})", quoted(path))).collect::<String>();
        let mark = mark(&walls.whose);
        let roots = walls.own.iter().map(|path| format!("(literal {})", quoted(path))).collect::<String>();
        // The walls refuse first, so with that closed the person isn't asked for anything. Not even names are
        // told in there: each file has a number, and the system gives its path to whoever tries them all.
        let asked_for = format!(r#"(deny file-read* file-test-existence (regex #"^/Users/[^/]+/({})(/|$)"))"#, ASKED_FOR.join("|"));
        let has_windows = disclaim().is_some() && !walls.own.iter().chain(&walls.open).any(|path| is_asked_for(path));
        let (windows, asked_for): (&[&str], _) = if has_windows { (&WINDOWS, asked_for) } else { (&[], String::new()) };
        let hubs = HUBS.lock().iter().map(|port| format!("(deny network-bind (local ip \"*:{port}\")) (deny network-outbound (remote ip \"*:{port}\"))")).collect::<String>();
        let services = SERVICES.iter().chain(windows).map(|name| format!("(global-name \"{name}\")")).collect::<String>();
        // What isn't named is closed, above all what others would do for whoever asks: settings, disks,
        // links and files that open an app, the keychain, the clipboard. In /dev are also terminals,
        // in which the person types passwords, and disks.
        // `ps` belongs to root, and nothing like that starts in a sandbox. Tests ask it whether their
        // server has ended. It tells them nothing that they couldn't find out themselves.
        // Apple's `diff` copies what comes from a pipe to a file in /tmp, wherever TMPDIR is, and removes it
        // before it writes.
        // Sockets that are files belong to others: Docker, the SSH agent.
        format!(
            r#"(version 1) (deny default)
            (allow process-exec process-fork file-read* file-ioctl sysctl-read ipc-posix* ipc-sysv* network* pseudo-tty)
            (allow signal process-info* system-sched mach-priv-task-port mach-task-name (target same-sandbox))
            (deny file-read* (regex #"/\.knujia(/|$)") (regex #"^/dev/"))
            {read} {asked_for}
            (allow file-read-metadata (vnode-type SYMLINK) {ways})
            (allow file-read* (regex #"^/dev/u?random$"))
            (allow file-read* file-write* (regex #"^/dev/(null|zero|ptmx|dtracehelper|fd(/.*)?|std(in|out|err))$") (regex #"^/private/tmp/diff\.[A-Za-z0-9]+$") {own}
                (require-all (regex #"^/dev/ttys[0-9]+$") (extension "com.apple.sandbox.pty")))
            (deny file-write-unlink file-write-create {roots})
            (allow process-exec (with no-sandbox) (literal "/bin/ps"))
            (allow mach-lookup (global-name "{WALLS}") (global-name "{mark}") {services})
            (allow mach-lookup mach-register (global-name-regex #"{OWN}"))
            (deny network-outbound (subpath "/")) (allow network-outbound (literal "/private/var/run/mDNSResponder") {own}) {hubs}"#
        )
    }

    /// Before a program gets in there, macOS asks the person, unless the app that started it may already.
    fn is_asked_for(path: &Path) -> bool {
        let of_somebody = path.strip_prefix("/Users").ok().and_then(|rest| rest.strip_prefix(rest.iter().next()?).ok());
        let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
        let own = home.as_ref().and_then(|home| path.strip_prefix(home).ok());
        path.starts_with("/Volumes") || [of_somebody, own].into_iter().flatten().any(|rest| ASKED_FOR.iter().any(|folder| rest.starts_with(folder)))
    }

    type Disclaim = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, c_int) -> c_int;

    /// What Chromium and LLDB use as well. It isn't documented, so it may be gone one day.
    fn disclaim() -> Option<Disclaim> {
        // SAFETY: it looks for a name, and this is the type of what has that name.
        unsafe { std::mem::transmute(libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr())) }
    }

    /// macOS lets everything that an app has started see the screen, hear the keyboard and type, if the
    /// person lets the app: a terminal, say, from which the hub was started. Whoever reaches the window
    /// server gives that up. For the person's Documents macOS would then ask them once more, so whoever
    /// needs something in there keeps the rights and doesn't reach that server, without which they are
    /// worth nothing.
    pub fn give_up_rights(command: &mut Command) {
        let words: Vec<_> = std::iter::once(command.get_program()).chain(command.get_args()).filter_map(|word| CString::new(word.as_bytes()).ok()).collect();
        let Some(disclaim) = disclaim().filter(|_| words.iter().any(|word| word.to_string_lossy().contains(WINDOWS[0]))) else { return };
        let set = |(name, value): (&std::ffi::OsStr, Option<&std::ffi::OsStr>)| CString::new([name.as_bytes(), b"=", value?.as_bytes()].concat()).ok();
        let env: Vec<_> = command.get_envs().filter_map(set).collect();
        let start = move || {
            let list = |of: &[CString]| of.iter().map(|text| text.as_ptr().cast_mut()).chain([std::ptr::null_mut()]).collect::<Vec<_>>();
            let mut how = std::ptr::null_mut();
            // SAFETY: the lists end with a null, and all they point to outlives the call. If that goes
            // well, this process is the new program, as after `exec`.
            let error = unsafe {
                libc::posix_spawnattr_init(&mut how);
                libc::posix_spawnattr_setflags(&mut how, libc::POSIX_SPAWN_SETEXEC as _);
                disclaim(&mut how, 1);
                libc::posix_spawn(std::ptr::null_mut(), words[0].as_ptr(), std::ptr::null(), &how, list(&words).as_ptr(), list(&env).as_ptr())
            };
            Err(std::io::Error::from_raw_os_error(error))
        };
        // SAFETY: memory can be taken here too, because macOS leaves its allocator in order in a fork.
        unsafe { std::os::unix::process::CommandExt::pre_exec(command, start) };
    }

    /// A text for a profile. Paths that aren't UTF-8 don't get in, and so stay closed.
    fn quoted(path: &Path) -> String {
        format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn mark(whose: &Path) -> String {
        format!("{WALLS}.{}", Hash::of(whose.as_os_str().as_bytes()))
    }

    /// Whatever was started behind walls can't leave them, so that is how it is found, even when it has
    /// left its process group and its parent is gone. Files would say less: others may be allowed to
    /// write exactly there, and what vanishes between two questions is refused to everybody.
    #[cfg(test)]
    pub fn belongs(pid: i32, whose: &Path) -> bool {
        is_sandboxed(pid) && marked_cstr(pid, &CString::new(mark(whose)).unwrap_or_default(), NOBODY)
    }

    pub struct Marks(Vec<CString>);

    impl Marks {
        pub fn of(paths: &[PathBuf]) -> Marks {
            Marks(paths.iter().map(|path| CString::new(mark(path)).unwrap_or_default()).collect())
        }

        fn matches(&self, pid: c_int) -> bool {
            // Fast-reject lax or older sandboxes once before checking multiple marks.
            if self.0.len() > 1 && is_refused(pid, NOBODY) != 1 {
                return false;
            }
            self.0.iter().any(|mark| marked_cstr(pid, mark, NOBODY))
        }
    }

    fn is_sandboxed(pid: c_int) -> bool {
        // SAFETY: asks about `pid`, with no operation and so without further arguments.
        unsafe { sandbox_check(pid, std::ptr::null(), 0) == 1 }
    }

    fn is_refused(pid: c_int, service: &CStr) -> c_int {
        // SAFETY: a name is what this kind of question takes, and both texts live until it is answered.
        unsafe { sandbox_check(pid, c"mach-lookup".as_ptr(), SERVICE, service.as_ptr()) }
    }

    fn marked_cstr(pid: c_int, mark: &CStr, refused: &CStr) -> bool {
        // Other sandboxes refuse both or none. Whoever has ended is refused everything, so the last
        // answer shows that it was still there.
        is_refused(pid, mark) == 0 && is_refused(pid, refused) == 1 && is_refused(pid, mark) == 0
    }

    pub fn sweep_once(marks: &Marks) -> bool {
        let mut found = false;
        let gate = match marks.0.as_slice() {
            [single] => single.as_c_str(),
            _ => WALLS_C,
        };
        for pid in own_processes().into_iter().filter(|pid| *pid > 1) {
            if !is_sandboxed(pid) || is_refused(pid, gate) != 0 {
                continue;
            }
            // Held before the question: if it ends now, the signal reaches nobody, whoever gets its number.
            let Some(process) = Process::of(pid) else { continue };
            if marks.matches(pid) {
                found = true;
                process.kill();
            }
        }
        found
    }

    fn own_processes() -> Vec<i32> {
        // PROC_UID_ONLY, which `libc` doesn't expose.
        const PROC_UID_ONLY: u32 = 4;
        let mut pids = vec![0i32; 16 << 10];
        // SAFETY: the kernel writes no more than the size it is given.
        let bytes = unsafe {
            libc::proc_listpids(PROC_UID_ONLY, rustix::process::geteuid().as_raw(), pids.as_mut_ptr().cast(), size_of_val(&*pids) as c_int)
        };
        pids.truncate(bytes.max(0) as usize / size_of::<i32>());
        pids
    }

    pub fn processes() -> Vec<i32> {
        let mut pids = vec![0i32; 16 << 10];
        // SAFETY: the kernel writes no more than the size it is given.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&*pids) as c_int) };
        pids.truncate(count.max(0) as usize);
        pids
    }

    pub fn running() -> usize {
        processes().len()
    }

    /// A process itself, not whoever has its number: an audit token, with its number and its version,
    /// which is another one for every program that starts.
    #[derive(PartialEq)]
    pub struct Process([u32; 8]);

    impl Process {
        pub fn of(pid: i32) -> Option<Process> {
            // PROC_PIDUNIQIDENTIFIERINFO, which `libc` doesn't know. After 32 bytes comes the version.
            let mut info = [0u32; 14];
            // SAFETY: the kernel writes no more than the size it is given.
            let written = unsafe { libc::proc_pidinfo(pid, 17, 0, info.as_mut_ptr().cast(), size_of_val(&info) as c_int) };
            (written as usize == size_of_val(&info)).then(|| Process([0, 0, 0, 0, 0, pid as u32, 0, info[8]]))
        }

        pub fn kill(&self) {
            // SAFETY: looks for a name. An old macOS doesn't have it, and if we were linked to it, we wouldn't start there.
            let exact = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr()) };
            let pid = self.0[5] as c_int;
            if !exact.is_null() {
                // SAFETY: this is how `libproc.h` declares it, and it only reads the token.
                unsafe { std::mem::transmute::<*mut c_void, extern "C" fn(*const [u32; 8], c_int) -> c_int>(exact)(&self.0, libc::SIGKILL) };
            } else if Process::of(pid).as_ref() == Some(self) {
                // SAFETY: sends a signal, nothing else.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}

/// Linux has Landlock, which can only allow. So what is closed is left out, and whatever lies next
/// to it is allowed by name.
#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use knujia_core::err;
    use rustix::fd::{AsRawFd, FromRawFd, OwnedFd};
    use rustix::fs::{Mode, OFlags};
    use rustix::process::{Pid, PidfdFlags, Signal, geteuid, pidfd_open, pidfd_send_signal};
    use std::io::Error;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::CommandExt;
    use std::sync::Arc;

    /// Cached network-only Landlock ruleset keyed by sorted guarded hub ports, avoiding 65,535
    /// `landlock_add_rule` syscalls per check start.
    static NETWORK_RULES: Mutex<Option<(Vec<u16>, Arc<OwnedFd>)>> = Mutex::new(None);

    const READ: u64 = 0b1101;
    /// Everything that changes something, up to version 5: writing, truncating, making, removing, renaming, devices.
    const WRITE: u64 = 0xffff & !READ;
    /// The rights that also make sense for something that is not a directory.
    const FILE: u64 = 1 | 1 << 1 | 1 << 2 | 1 << 14 | 1 << 15;

    #[repr(C)]
    struct Rules {
        files: u64,
        network: u64,
        /// Nothing outside gets signals (2), or connections by an abstract name (1).
        scoped: u64,
    }

    #[repr(C, packed)]
    struct Rule {
        allowed: u64,
        beneath: i32,
    }

    /// Which Landlock this Linux has, if any.
    fn version() -> std::io::Result<i64> {
        // SAFETY: with this flag it only asks for the version and takes no memory.
        check(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0, 1) })
    }

    /// Whether this is behind such a wall already. From in there `/` can't be listed, so nobody could
    /// say what is to stay open, and nothing would start behind a second one.
    pub fn inside() -> bool {
        let marked = rustix::process::getrlimit(rustix::process::Resource::Locks).current.is_some();
        marked && std::fs::read_dir("/").is_err()
    }

    pub fn confine(command: &mut Command, walls: &Walls) -> Result<()> {
        if inside() {
            return Ok(());
        }
        let (fs_rules, net_rules) = rules(walls).map_err(|error| {
            err!("no_walls", "This Linux can't keep programs in their place: {error}").next("It takes Linux 5.13 or newer, with Landlock turned on: \"landlock\" has to be in /sys/kernel/security/lsm. Until then nothing runs here.")
        })?;
        let mut steps = filter();
        let mark = mark(&walls.whose);
        // SAFETY: between fork and exec it makes system calls only, and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                let limit = libc::rlimit { rlim_cur: mark, rlim_max: mark };
                // It can't be more than an administrator allows. Then only the process group ends.
                libc::setrlimit(libc::RLIMIT_LOCKS, &raw const limit);
                check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                check(libc::syscall(libc::SYS_landlock_restrict_self, fs_rules.as_raw_fd(), 0))?;
                if let Some(net_rules) = &net_rules {
                    check(libc::syscall(libc::SYS_landlock_restrict_self, net_rules.as_raw_fd(), 0))?;
                }
                let filter = libc::sock_fprog { len: steps.len() as u16, filter: steps.as_mut_ptr() };
                check(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const filter).into())?;
                Ok(())
            });
        }
        Ok(())
    }

    /// TMPDIR counts for everybody here.
    pub fn temporary() -> Vec<PathBuf> {
        vec![]
    }

    /// Nobody has any here because of who has started them.
    pub fn give_up_rights(_: &mut Command) {}

    fn check(result: i64) -> std::io::Result<i64> {
        if result < 0 { Err(Error::last_os_error()) } else { Ok(result) }
    }

    /// Builds or reuses a cached network-only Landlock ruleset denying TCP bind/connect on guarded hub ports.
    fn network_rules(version: i64) -> std::io::Result<Option<Arc<OwnedFd>>> {
        if version < 4 {
            return Ok(None);
        }
        let mut hubs = HUBS.lock().clone();
        if hubs.is_empty() {
            return Ok(None);
        }
        hubs.sort_unstable();
        hubs.dedup();
        let mut cache = NETWORK_RULES.lock();
        if let Some((_, fd)) = cache.as_ref().filter(|(cached, _)| *cached == hubs) {
            return Ok(Some(Arc::clone(fd)));
        }
        // Listening (1) and connecting (2) with TCP. `landlock_create_ruleset` creates an O_CLOEXEC fd.
        let rules = Rules { files: 0, network: 3, scoped: 0 };
        // SAFETY: `rules` is what the call expects, at least 2 u64s long. The result is a new O_CLOEXEC descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(check(libc::syscall(libc::SYS_landlock_create_ruleset, &raw const rules, 2 * size_of::<u64>(), 0))? as i32) };
        // It can't forbid a port, only allow all others.
        for port in 0..=u16::MAX {
            if hubs.binary_search(&port).is_ok() {
                continue;
            }
            let rule = [3u64, u64::from(port)];
            // SAFETY: a rule of kind 2 is two numbers, the rights and the port.
            check(unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd.as_raw_fd(), 2, &raw const rule, 0) })?;
        }
        let fd = Arc::new(fd);
        *cache = Some((hubs, Arc::clone(&fd)));
        Ok(Some(fd))
    }

    fn rules(walls: &Walls) -> std::io::Result<(OwnedFd, Option<Arc<OwnedFd>>)> {
        let version = version()?;
        let known = match version {
            ..=1 => (1 << 13) - 1,
            2 => (1 << 14) - 1,
            3 | 4 => (1 << 15) - 1,
            5..=8 => (1 << 16) - 1,
            // Sockets that are files, unless they were made behind the same walls.
            _ => (1 << 17) - 1,
        };
        let rules = Rules { files: known, network: 0, scoped: if version >= 6 { 3 } else { 0 } };
        let size = match version {
            ..=3 => size_of::<u64>(),
            4 | 5 => 2 * size_of::<u64>(),
            _ => size_of::<Rules>(),
        };
        // SAFETY: `rules` is what the call expects, at least `size` long. The result is a new descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(check(libc::syscall(libc::SYS_landlock_create_ruleset, &raw const rules, size, 0))? as i32) };
        let allow = |path: &Path, rights: u64| {
            let Ok(at) = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty()) else { return };
            let rights = if path.is_dir() { rights } else { rights & FILE };
            let rule = Rule { allowed: rights & known, beneath: at.as_raw_fd() };
            // SAFETY: a rule of kind 1 is what `Rule` is, and `at` is open until the call returns.
            unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd.as_raw_fd(), 1, &raw const rule, 0) };
        };
        let closed = [&walls.closed[..], &["/run/user".into(), "/dev".into()]].concat();
        around(Path::new("/"), &closed, &|path| allow(path, READ));
        for open in &walls.open {
            if closed.iter().any(|c| c.starts_with(open)) { around(open, &closed, &|path| allow(path, READ)) } else { allow(open, READ) }
        }
        walls.own.iter().for_each(|path| allow(path, READ | WRITE));
        ["null", "zero", "full", "random", "urandom", "fd"].iter().for_each(|name| allow(&Path::new("/dev").join(name), READ | WRITE));
        Ok((fd, network_rules(version)?))
    }

    /// Calls `each` for everything below a directory that neither is closed nor has something closed in it.
    fn around(dir: &Path, closed: &[PathBuf], each: &dyn Fn(&Path)) {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if closed.contains(&path) {
            } else if closed.iter().any(|c| c.starts_with(&path)) {
                around(&path, closed, each);
            } else {
                each(&path);
            }
        }
    }

    const ARCHITECTURE: u32 = match () {
        _ if cfg!(target_arch = "x86_64") => 0xc000_003e,
        _ if cfg!(target_arch = "aarch64") => 0xc000_00b7,
        _ if cfg!(target_arch = "riscv64") => 0xc000_00f3,
        _ => 0,
    };

    /// What the kernel refuses from now on: calls of other architectures, which have other numbers,
    /// changing the mark ([`mark`]), or the limits of others.
    fn filter() -> Vec<libc::sock_filter> {
        // Where the number of the call is, the architecture, and the lower half of each argument.
        const CALL: u32 = 0;
        const KIND: u32 = 4;
        const FIRST: u32 = 16;
        const SECOND: u32 = 24;
        const THIRD: u32 = 32;
        let step = |code: u32, k: u32, so: usize, not: usize| libc::sock_filter { code: code as u16, jt: so as u8, jf: not as u8, k };
        let mut steps = vec![];
        // Refuses a call if everything is as it says: what is there, whether it is that.
        let mut refuse = |tests: &[(u32, u32, bool)]| {
            for (i, (at, value, is)) in tests.iter().enumerate() {
                // The numbers after a comparison say how many steps to skip if it is so, and if not.
                let out = 2 * (tests.len() - i) - 1;
                steps.push(step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, *at, 0, 0));
                steps.push(step(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, *value, if *is { 0 } else { out }, if *is { out } else { 0 }));
            }
            steps.push(step(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ERRNO | libc::EACCES as u32, 0, 0));
        };
        refuse(&[(KIND, ARCHITECTURE, false)]);
        // On x86, every call has a second number.
        for second in [0, 0x4000_0000] {
            let call = |number: i64| (CALL, number as u32 | second, true);
            #[allow(clippy::unnecessary_cast, reason = "it is another type with musl")]
            let mark = libc::RLIMIT_LOCKS as u32;
            refuse(&[call(libc::SYS_setrlimit), (FIRST, mark, true)]);
            refuse(&[call(libc::SYS_prlimit64), (FIRST, 0, false)]);
            // Without a third argument it only asks. That is an address, and so has two halves.
            refuse(&[call(libc::SYS_prlimit64), (SECOND, mark, true), (THIRD, 0, false)]);
            refuse(&[call(libc::SYS_prlimit64), (SECOND, mark, true), (THIRD + 4, 0, false)]);
            // It reaches the ports of TCP too, and Landlock doesn't ask about it.
            refuse(&[call(libc::SYS_socket), (THIRD, libc::IPPROTO_MPTCP as u32, true)]);
        }
        steps.push(step(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0));
        steps
    }

    /// Whatever a program starts inherits its limits, and one of them has meant nothing since Linux
    /// 2.4: how many locks it may have. So it says to whom a process belongs, even when that has left
    /// its process group and its parent is gone. Variables would do, but anybody can drop those.
    fn mark(whose: &Path) -> u64 {
        let hash = Hash::of(whose.as_os_str().as_encoded_bytes()).0;
        u64::from_le_bytes(std::array::from_fn(|i| hash[i])) >> 2
    }

    pub struct Marks(Vec<u64>);

    impl Marks {
        pub fn of(paths: &[PathBuf]) -> Marks {
            let mut marks: Vec<u64> = paths.iter().map(PathBuf::as_path).map(mark).collect();
            marks.sort_unstable();
            marks.dedup();
            Marks(marks)
        }

        fn matches(&self, pid: i32) -> bool {
            let Ok(limits) = std::fs::read_to_string(format!("/proc/{pid}/limits")) else { return false };
            let Some(hard) = limits.lines().find_map(|line| line.strip_prefix("Max file locks")).and_then(|line| line.split_whitespace().nth(1)) else {
                return false;
            };
            hard.parse::<u64>().is_ok_and(|limit| self.0.binary_search(&limit).is_ok())
        }
    }

    fn is_zombie(pid: i32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
        stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
    }

    pub fn sweep_once(marks: &Marks) -> bool {
        let mut found = false;
        let euid = geteuid().as_raw();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<i32>().ok()).filter(|pid| *pid > 1) else {
                continue;
            };
            // Skip processes owned by other users before opening a pidfd or reading /proc/{pid}/limits.
            if !entry.metadata().is_ok_and(|meta| meta.uid() == euid) {
                continue;
            }
            // Held before reading limits: if it ends now, the signal reaches nobody, whoever gets its number.
            let Some(process) = Process::of(pid) else { continue };
            if marks.matches(pid) && !is_zombie(pid) {
                found = true;
                process.kill();
            }
        }
        found
    }

    /// Threads count too: "0.20 0.18 0.12 1/80 11206".
    pub fn running() -> usize {
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        load.split(['/', ' ']).nth(4).and_then(|all| all.parse().ok()).unwrap_or(0)
    }

    /// A process itself, not whoever has its number.
    pub struct Process(OwnedFd);

    impl Process {
        pub fn of(pid: i32) -> Option<Process> {
            pidfd_open(Pid::from_raw(pid)?, PidfdFlags::empty()).ok().map(Process)
        }

        pub fn kill(&self) {
            _ = pidfd_send_signal(&self.0, Signal::KILL);
        }
    }
}

pub use system::inside;
pub(crate) use system::give_up_rights;

/// Ends everything that runs for a directory ([`Walls::whose`]), also what has left its process group.
pub fn sweep(whose: &Path) {
    sweep_paths(std::iter::once(whose));
}

/// Ends everything that runs for any of these directories, in one pass over the process table.
pub fn sweep_many(dirs: &[PathBuf]) {
    sweep_paths(dirs.iter().map(PathBuf::as_path));
}

fn sweep_paths<'a>(dirs: impl IntoIterator<Item = &'a Path>) {
    let mut paths: Vec<PathBuf> = dirs.into_iter().map(real_path).collect();
    if paths.is_empty() {
        return;
    }
    if paths.len() > 1 {
        paths.sort_unstable();
        paths.dedup();
    }
    let marks = system::Marks::of(&paths);
    // Until nobody is found: a signal takes a moment, and one of them may just have started another.
    for _ in 0..1000 {
        if !system::sweep_once(&marks) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let temporary = system::temporary();
    if !temporary.is_empty() {
        for whose in &paths {
            let name = temporary_name(whose);
            temporary.iter().for_each(|place| _ = fs::remove_file(place.join(&name)));
        }
    }
}

/// What a command may read in the person's home: tools, and what is on the PATH.
fn tools(home: &Path) -> Vec<PathBuf> {
    let on_path = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).unwrap_or_default();
    let mut out = vec![];
    for dir in on_path.into_iter().filter_map(|dir| dir.canonicalize().ok()) {
        // "node/v24/bin" needs the "lib" next to it, but ".local/bin" doesn't need all of ".local".
        let depth = dir.strip_prefix(home).map_or(0, |inside| inside.components().count());
        match dir.parent() {
            Some(parent) if depth > 2 && dir.ends_with("bin") => out.push(parent.into()),
            _ if depth > 0 => out.push(dir),
            _ => {}
        }
    }
    out.extend(TOOLS.iter().filter_map(|tool| home.join(tool).canonicalize().ok()));
    // `.local/bin` has links to programs that are somewhere else in the home.
    let programs = out.iter().filter(|dir| dir.ends_with("bin")).flat_map(fs::read_dir).flatten().flatten();
    let programs = programs.filter_map(|entry| entry.path().canonicalize().ok()).filter(|path| path.is_file() && !out.iter().any(|dir| path.starts_with(dir)));
    let programs: Vec<_> = programs.collect();
    out.extend(programs);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    #[cfg(target_os = "macos")]
    use std::io::Write;
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    /// Runs until it is dropped.
    struct Sleeper(Child);

    impl Sleeper {
        fn new(mut command: Command) -> Sleeper {
            let mut child = command.args(["/bin/sh", "-c", "echo; exec sleep 600"]).stdout(Stdio::piped()).spawn().unwrap();
            // Now it is where it was put.
            child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
            Sleeper(child)
        }

        #[cfg(target_os = "macos")]
        fn belongs(&self, whose: &Path) -> bool {
            system::belongs(self.0.id() as i32, &real_path(whose))
        }

        /// What [`inside`] says in there.
        #[cfg(target_os = "macos")]
        fn is_inside(&self) -> bool {
            system::walled(self.0.id() as i32)
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            _ = self.0.kill();
            _ = self.0.wait();
        }
    }

    fn confined_sleeper(whose: &Path) -> Sleeper {
        let mut command = Command::new("/usr/bin/env");
        confine(&mut command, &Walls { closed: vec![], open: vec![], own: vec![whose.into()], whose: whose.into() }).unwrap();
        Sleeper::new(command)
    }

    /// A program that starts in the place of another one has its number, as a stranger would later on.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_signal_is_for_one_process_and_not_for_its_number() {
        for is_for_the_first in [true, false] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "read _; exec /bin/sh -c 'echo; read _'"]).stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn().unwrap();
            let (mut says, mut hears) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
            let process = || system::Process::of(child.id() as i32).unwrap();
            let first = process();
            says.write_all(b"\n").unwrap();
            hears.read_exact(&mut [0]).unwrap();
            if is_for_the_first { first } else { process() }.kill();
            _ = says.write_all(b"\n");
            assert_eq!(child.wait().unwrap().success(), is_for_the_first);
        }
    }

    #[test]
    fn half_of_what_is_free_stays_with_the_person() {
        assert_eq!([(1000, 600), (1000, 1000), (1000, 1001)].map(|(most, running)| leaves_half(most, running)), [Some(800), Some(1000), None]);
    }

    /// Whoever is taken for ours gets killed, so this only asks.
    #[cfg(target_os = "macos")]
    #[test]
    fn nobody_in_a_sandbox_of_somebody_else_is_ever_ours() {
        if inside() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (ann, ben) = (dir.path().join("ann"), dir.path().join("ben"));
        [&ann, &ben].into_iter().for_each(|dir| fs::create_dir(dir).unwrap());
        let anns = confined_sleeper(&ann);
        assert!(anns.is_inside() && anns.belongs(&ann) && !anns.belongs(&ben) && !anns.belongs(dir.path()));
        let real = real_path(&ann).display().to_string();
        let others = [
            // May write everything.
            "(allow default)".into(),
            r#"(allow default) (deny file-write* (literal "/nowhere"))"#.into(),
            // As in Apple's App Sandbox, after the person has opened this one in it, or one in there.
            format!(r#"(deny default) (allow process* file-read* sysctl-read) (allow file-write* (literal "{real}"))"#),
            format!(r#"(allow default) (deny file-write*) (allow file-write* (regex #"^{real}/"))"#),
            "(allow default) (deny mach-lookup)".into(),
        ];
        for rules in others {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.args(["-p", &format!("(version 1) {rules}")]);
            let other = Sleeper::new(command);
            assert!(!other.is_inside() && !other.belongs(&ann), "{rules}");
        }
        // The walls of an older hub, which may still run.
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command.args(["-p", r#"(version 1) (allow default) (deny mach-lookup (global-name "knujia.refused"))"#]);
        let older = Sleeper::new(command);
        assert!(older.is_inside() && !older.belongs(&ann));
        let free = Sleeper::new(Command::new("/usr/bin/env"));
        assert!(!free.is_inside() && !free.belongs(&ann));
        // Everybody on this computer, with the real App Sandbox among them, and whoever has ended.
        let found: Vec<i32> = system::processes().into_iter().filter(|pid| system::belongs(*pid, &real_path(&ann))).collect();
        assert_eq!(found, [anns.0.id() as i32]);
        let number = anns.0.id() as i32;
        drop(anns);
        assert!(!system::belongs(number, &real_path(&ann)));
        temporary_links(&ann).iter().for_each(|link| _ = fs::remove_file(link));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sandbox_check_null_identifies_sandboxed_processes() {
        if inside() {
            return;
        }
        unsafe extern "C" {
            fn sandbox_check(pid: libc::c_int, operation: *const libc::c_char, kind: libc::c_int, ...) -> libc::c_int;
        }
        // SAFETY: asks about `pid`, with no operation and so without further arguments.
        let query = |pid: i32| unsafe { sandbox_check(pid, std::ptr::null(), 0) };
        let dir = tempfile::tempdir().unwrap();
        let ann = dir.path().join("ann");
        fs::create_dir(&ann).unwrap();
        let ours = confined_sleeper(&ann);
        let free = Sleeper::new(Command::new("/usr/bin/env"));
        let mut foreign_cmd = Command::new("/usr/bin/sandbox-exec");
        foreign_cmd.args(["-p", "(version 1) (allow default)"]);
        let foreign = Sleeper::new(foreign_cmd);
        assert_eq!(query(ours.0.id() as i32), 1);
        assert_eq!(query(foreign.0.id() as i32), 1);
        assert_eq!(query(free.0.id() as i32), 0);
        let dead = free.0.id() as i32;
        drop(free);
        // On macOS, sandbox_check fails closed for a dead PID (returning 1, never 0).
        assert_ne!(query(dead), 0);
        drop((ours, foreign));
        temporary_links(&ann).iter().for_each(|link| _ = fs::remove_file(link));
    }

    #[test]
    fn sweep_many_ends_only_processes_in_the_given_directories() {
        if inside() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let [ann, ben, cat] = ["ann", "ben", "cat"].map(|name| dir.path().join(name));
        [&ann, &ben, &cat].into_iter().for_each(|path| fs::create_dir(path).unwrap());
        let mut a = confined_sleeper(&ann);
        let mut b = confined_sleeper(&ben);
        let mut c = confined_sleeper(&cat);
        let mut free = Sleeper::new(Command::new("/usr/bin/env"));
        #[cfg(target_os = "macos")]
        let mut foreign: Vec<Sleeper> = [
            "(version 1) (deny default) (allow process* file-read* sysctl-read)",
            "(version 1) (allow default)",
            r#"(version 1) (allow default) (deny mach-lookup (global-name "knujia.refused"))"#,
        ]
        .into_iter()
        .map(|profile| {
            let mut cmd = Command::new("/usr/bin/sandbox-exec");
            cmd.args(["-p", profile]);
            Sleeper::new(cmd)
        })
        .collect();

        sweep_many(&[]);
        assert!(a.0.try_wait().unwrap().is_none());
        assert!(b.0.try_wait().unwrap().is_none());

        sweep_many(&[ann.clone(), ben.clone()]);
        assert!(!a.0.wait().unwrap().success());
        assert!(!b.0.wait().unwrap().success());
        assert!(c.0.try_wait().unwrap().is_none());
        assert!(free.0.try_wait().unwrap().is_none());
        #[cfg(target_os = "macos")]
        for other in &mut foreign {
            assert!(other.0.try_wait().unwrap().is_none());
        }
        drop((c, free));
        #[cfg(target_os = "macos")]
        drop(foreign);
        for path in [&ann, &ben, &cat] {
            temporary_links(path).iter().for_each(|link| _ = fs::remove_file(link));
        }
    }

    /// Measures sweep cost on nonexistent temp paths (never sends any signal):
    /// `cargo test -p knujia-checks --release --lib sandbox::tests::bench_sandbox_sweep -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn bench_sandbox_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let dirs: Vec<PathBuf> = (1..=20).map(|i| dir.path().join(format!("slot-{i}"))).collect();

        fn measure(name: &str, reps: u32, mut f: impl FnMut()) {
            f();
            let mut samples = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                for _ in 0..reps {
                    f();
                }
                samples.push(start.elapsed() / reps);
            }
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let all: Vec<String> = samples.iter().map(|d: &Duration| format!("{:.3} ms", d.as_secs_f64() * 1e3)).collect();
            println!("{name}: median {:.1} us ({:.3} ms) [{}]", median.as_secs_f64() * 1e6, median.as_secs_f64() * 1e3, all.join(", "));
        }

        measure("sweep_single_dir", 20, || sweep(&dirs[0]));
        measure("sweep_20_slot_dirs", 5, || sweep_many(&dirs));
    }
}
