//! What a command may touch. It can read the system and the tools it needs, write only to what is its
//! own, such as its slot, and reach the network. Closed to it: the person's home with all that is in
//! it, the hub's data, other slots, agents' directories, other processes, and ways to have others act
//! for it. An agent's program that has no walls of its own gets the same ones.
//!
//! On macOS that is Seatbelt. It can't be put inside another one, so a hub that runs in one (our own
//! tests do, as a check) starts its commands without: the outer one holds them. One gap is left,
//! because there is no rule for it: a process can read the environment of others of the same person.
//!
//! On Linux it is Landlock, from Linux 5.13. Signals to others are only refused from 6.12, and
//! sockets that are files, such as Docker's, are not.

use crate::Slot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Passed on from the hub's environment. Nothing else is, because it may hold secrets.
const PASSED_ON: [&str; 10] =
    ["USER", "LOGNAME", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "JAVA_HOME", "DEVELOPER_DIR", "SDKROOT"];

/// Where tools live in a person's home. Commands see them in theirs, but can't change them.
pub const TOOLS: [&str; 24] = [
    ".asdf", ".bun/bin", ".cargo/bin", ".deno/bin", ".dotnet", ".local/bin", ".local/share/fnm", ".local/share/mise", ".local/share/uv", ".nvm", ".opam", ".pyenv", ".rbenv",
    ".rustup", ".sdkman", ".swiftly", ".volta", "Android/Sdk", "Library/Android/sdk", "Library/Java", "go/bin", "go/pkg/mod/golang.org", "miniconda3", "sdk",
];

/// Everything else can be read, but not written. What is named more exactly counts.
#[derive(Clone, Debug, Default)]
pub struct Walls {
    /// Can't be read.
    pub closed: Vec<PathBuf>,
    /// Lies in what is closed, and can be read.
    pub open: Vec<PathBuf>,
    /// Can be read and written.
    pub own: Vec<PathBuf>,
    /// Can only be written: whoever may do that belongs to this.
    pub alive: Option<PathBuf>,
    pub offline: bool,
}

/// Puts a program behind walls. Call it before the program is added as an argument. Whoever is in a
/// sandbox already stays in that one.
pub fn confine(command: &mut Command, walls: &Walls) {
    // Both systems know only real paths.
    let real = |paths: &[PathBuf]| paths.iter().map(|path| path.canonicalize().unwrap_or_else(|_| path.clone())).collect();
    system::confine(command, &Walls { closed: real(&walls.closed), open: real(&walls.open), own: real(&walls.own), ..walls.clone() });
}

fn walls_of(slot: &Slot, offline: bool) -> Walls {
    Walls {
        closed: [&[slot.person().into(), slot.dir().into()], slot.closed()].concat(),
        open: tools(slot.person()),
        own: ["files", "home", "tmp"].map(|name| slot.dir().join(name)).into(),
        alive: Some(slot.dir().join("alive")),
        offline,
    }
}

/// The command for a slot, to which the program and its arguments are added.
pub fn command(slot: &Slot, offline: bool) -> Command {
    let mut command = Command::new("nice");
    command.args(["-n", "10"]);
    confine(&mut command, &walls_of(slot, offline));
    let home = slot.dir().join("home");
    command.current_dir(slot.files()).env_clear();
    // Xcode's tools keep their paths here, and otherwise complain that they can't write elsewhere.
    command.env("xcrun_db", home.join(".xcrun_db"));
    command.envs(PASSED_ON.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
    // Apple's libraries don't look at HOME.
    command.env("CFFIXED_USER_HOME", &home);
    command.env("PATH", std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()));
    command.env("HOME", home).env("TMPDIR", slot.dir().join("tmp")).env("SHELL", "/bin/sh").env(MARK, slot.dir());
    command.envs([("CI", "1"), ("TERM", "dumb"), ("NO_COLOR", "1"), ("TZ", "UTC"), ("LANG", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" })]);
    command
}

/// Says which slot a process belongs to.
const MARK: &str = "KNUJIA_SLOT";

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        /// Zero if the process may do this to that path. Without an operation: whether it is in a sandbox.
        fn sandbox_check(pid: c_int, operation: *const c_char, kind: c_int, ...) -> c_int;
    }

    pub fn confine(command: &mut Command, walls: &Walls) {
        // SAFETY: asks about this process, with no operation and so without further arguments.
        let already = unsafe { sandbox_check(std::process::id() as c_int, std::ptr::null(), 0) } != 0;
        if !already {
            command.args(["/usr/bin/sandbox-exec", "-p", &profile(walls)]);
        }
    }

    /// The last rule that fits counts.
    fn profile(walls: &Walls) -> String {
        let below = |paths: &[PathBuf]| paths.iter().map(|p| format!("(subpath {})", quoted(p))).collect::<String>();
        let (closed, open, own) = (below(&walls.closed), below(&walls.open), below(&walls.own));
        let alive = walls.alive.iter().map(|path| format!("(allow file-write-data (literal {}))", quoted(path))).collect::<String>();
        let network = match walls.offline {
            true => format!(
                r#"(deny network*) (allow network-inbound network-bind (local ip "localhost:*")) (allow network-bind {own})
                (allow network-outbound (remote ip "localhost:*") {own})"#
            ),
            // Sockets that are files belong to others: Docker, the SSH agent.
            false => format!(r#"(deny network-outbound (subpath "/")) (allow network-outbound (literal "/private/var/run/mDNSResponder") {own})"#),
        };
        let random = "[A-Za-z0-9]".repeat(10);
        // `ps` belongs to root, and nothing like that starts in a sandbox. Tests ask it whether their
        // server has ended. It tells them nothing that they couldn't find out themselves.
        // `mktemp` and Apple's libraries ignore TMPDIR, so their names are allowed where they put them.
        format!(
            r#"(version 1) (allow default)
            (deny file-read* {closed} (regex #"/\.knujia(/|$)"))
            (allow file-read-metadata {closed})
            (allow file-read* {open} (literal "/dev/null"))
            (deny file-write*)
            (allow file-write* (regex #"^/private/var/folders/[^/]+/[^/]+/T/([^/]*\.{random}|TemporaryItems/NSIRD_[^/]*)(/|$)"))
            (allow file-write* (literal "/dev/null") (literal "/dev/zero") (literal "/dev/dtracehelper") (literal "/dev/ptmx")
                (require-all (regex #"^/dev/ttys[0-9]+") (extension "com.apple.sandbox.pty")))
            (allow pseudo-tty)
            (deny file-read* file-write* (literal "/dev/tty"))
            (allow file-read* file-write* {own})
            {alive}
            (deny signal) (allow signal (target same-sandbox))
            (allow process-exec (with no-sandbox) (literal "/bin/ps"))
            (deny appleevent-send) (deny lsopen) (deny job-creation)
            (deny mach-lookup (global-name "com.apple.SecurityServer") (global-name "com.apple.pasteboard.1"))
            {network}"#
        )
    }

    /// A text for a profile. Paths that aren't UTF-8 don't get in, and so stay closed.
    fn quoted(path: &Path) -> String {
        format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// Whatever was started in a slot can't leave its sandbox, so that is how it is found, even when
    /// it has left its process group and its parent is gone.
    pub fn belongs(pid: i32, slot: &Path) -> bool {
        let may_write = |name: &str| {
            let path = CString::new(slot.join(name).as_os_str().as_bytes()).unwrap_or_default();
            let operation: &CStr = c"file-write-data";
            const PATH: c_int = 1;
            // SAFETY: a path is what this kind of question takes, and both texts live until it is answered.
            unsafe { sandbox_check(pid, operation.as_ptr(), PATH, path.as_ptr()) == 0 }
        };
        // SAFETY: as above, a question without further arguments. Without it, a slot that vanishes
        // between the two others would make every process look as if it belonged to it.
        let confined = unsafe { sandbox_check(pid, std::ptr::null(), 0) } == 1;
        confined && may_write("alive") && !may_write("")
    }

    pub fn processes() -> Vec<i32> {
        let mut pids = vec![0i32; 16 << 10];
        // SAFETY: the kernel writes no more than the size it is given.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&*pids) as c_int) };
        pids.truncate(count.max(0) as usize);
        pids
    }
}

/// Linux has Landlock, which can only allow. So what is closed is left out, and whatever lies next
/// to it is allowed by name.
#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use rustix::fd::{AsRawFd, FromRawFd, OwnedFd};
    use rustix::fs::{Mode, OFlags};
    use std::io::{Error, Result};
    use std::os::unix::process::CommandExt;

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

    pub fn confine(command: &mut Command, walls: &Walls) {
        let (rules, offline) = (rules(walls), walls.offline);
        // SAFETY: between fork and exec it makes system calls only, and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                if offline {
                    leave_network()?;
                }
                if let Some(rules) = &rules {
                    check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                    check(libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0))?;
                }
                Ok(())
            });
        }
    }

    fn check(result: i64) -> Result<i64> {
        if result < 0 { Err(Error::last_os_error()) } else { Ok(result) }
    }

    /// `None` if this Linux has no Landlock.
    fn rules(walls: &Walls) -> Option<OwnedFd> {
        // SAFETY: with this flag it only asks for the version and takes no memory.
        let version = check(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0, 1) }).ok()?;
        let known = match version {
            ..=1 => (1 << 13) - 1,
            2 => (1 << 14) - 1,
            3 | 4 => (1 << 15) - 1,
            _ => (1 << 16) - 1,
        };
        let rules = Rules { files: known, network: 0, scoped: if version >= 6 { 3 } else { 0 } };
        let size = if version >= 6 { size_of::<Rules>() } else { size_of::<u64>() };
        // SAFETY: `rules` is what the call expects, at least `size` long. The result is a new descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(check(libc::syscall(libc::SYS_landlock_create_ruleset, &raw const rules, size, 0)).ok()? as i32) };
        let allow = |path: &Path, rights: u64| {
            let Ok(at) = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()) else { return };
            let rights = if path.is_dir() { rights } else { rights & FILE };
            let rule = Rule { allowed: rights & known, beneath: at.as_raw_fd() };
            // SAFETY: a rule of kind 1 is what `Rule` is, and `at` is open until the call returns.
            unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd.as_raw_fd(), 1, &raw const rule, 0) };
        };
        let closed = [&walls.closed[..], &["/run/user".into(), "/dev".into()]].concat();
        around(Path::new("/"), &closed, &|path| allow(path, READ));
        walls.open.iter().for_each(|path| allow(path, READ));
        walls.own.iter().chain(&walls.alive).for_each(|path| allow(path, READ | WRITE));
        ["null", "zero", "full", "random", "urandom", "ptmx", "pts", "shm", "fd"].iter().for_each(|name| allow(&Path::new("/dev").join(name), READ | WRITE));
        Some(fd)
    }

    /// Calls `each` for everything below a directory that neither is closed nor has something closed in it.
    fn around(dir: &Path, closed: &[PathBuf], each: &dyn Fn(&Path)) {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if closed.iter().any(|c| *c == path) {
            } else if closed.iter().any(|c| c.starts_with(&path)) {
                around(&path, closed, each);
            } else {
                each(&path);
            }
        }
    }

    /// Into a network of its own, where only this computer's own address exists.
    fn leave_network() -> Result<()> {
        // SAFETY: plain system calls. `request` is zeroed, big enough, and starts with the name.
        unsafe {
            check(libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET).into())?;
            let socket = check(libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0).into())? as i32;
            let mut request: libc::ifreq = std::mem::zeroed();
            request.ifr_name[0] = b'l' as _;
            request.ifr_name[1] = b'o' as _;
            request.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as _;
            check(libc::ioctl(socket, libc::SIOCSIFFLAGS as _, &raw mut request).into())?;
        }
        Ok(())
    }

    /// Whatever was started in a slot has inherited its mark.
    pub fn belongs(pid: i32, slot: &Path) -> bool {
        let mark = format!("{MARK}={}", slot.display());
        std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| env.split(|c| *c == 0).any(|entry| entry == mark.as_bytes()))
    }

    pub fn processes() -> Vec<i32> {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
    }
}

use system::{belongs, processes};

/// Ends everything that still runs in a slot, also what has left its process group.
pub fn sweep(slot: &Path) {
    // Until nobody is found: a signal takes a moment, and one of them may just have started another.
    for _ in 0..1000 {
        let left: Vec<_> = processes().into_iter().filter(|pid| *pid > 1 && belongs(*pid, slot)).filter_map(rustix::process::Pid::from_raw).collect();
        if left.is_empty() {
            break;
        }
        left.iter().for_each(|pid| _ = rustix::process::kill_process(*pid, rustix::process::Signal::KILL));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// What a command may read in the person's home: tools, and what is on the PATH.
pub fn tools(home: &Path) -> Vec<PathBuf> {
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
    out
}
