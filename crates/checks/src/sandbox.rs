//! What a command may touch. It can read the system and the tools it needs, write only to what is its
//! own, such as its slot, and reach the network. Closed to it: the person's home with all that is in
//! it, the hub's data, other slots, agents' directories, other processes, and ways to have others act
//! for it. The programs of the agents that the hub starts get the same walls.
//!
//! None can be put inside another one. A hub that runs in one of ours (our own tests do, as a check)
//! starts its commands without: the outer one holds them. In a sandbox of somebody else, who may allow
//! everything, nothing runs.
//!
//! On macOS that is Seatbelt. One gap is left, because no rule closes it: a process can read the
//! arguments and variables of others of the same person. So nothing secret belongs in either.
//!
//! On Linux it is Landlock, from Linux 5.13. Without it nothing runs. Signals to others are only
//! refused from 6.12. Sockets that are files, such as Docker's, it can't refuse: a check may use
//! them, an agent gets none at all.

use crate::Slot;
use crate::slots::make_dir;
use knujia_core::{Hash, Result, fail};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Passed on from the hub's environment. Nothing else is, because it may hold secrets.
const PASSED_ON: [&str; 10] =
    ["USER", "LOGNAME", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "JAVA_HOME", "DEVELOPER_DIR", "SDKROOT"];

/// Where tools live in a person's home. Commands see them in theirs, but can't change them. Named
/// closely, because some keep sign-ins next to them.
pub const TOOLS: [&str; 25] = [
    ".asdf", ".bun/bin", ".cargo/bin", ".deno/bin", ".dotnet", ".local/bin", ".local/share/fnm", ".local/share/mise", ".local/share/uv/python", ".local/share/uv/tools", ".nvm", ".opam", ".pyenv", ".rbenv",
    ".rustup", ".sdkman", ".swiftly", ".volta", "Android/Sdk", "Library/Android/sdk", "Library/Java", "go/bin", "go/pkg/mod/golang.org", "miniconda3", "sdk",
];

/// Everything else can be read, but not written. What is named more exactly counts.
#[derive(Clone, Debug, Default)]
pub struct Walls {
    /// Can't be read.
    pub closed: Vec<PathBuf>,
    /// Lies in what is closed, and can be read.
    pub open: Vec<PathBuf>,
    /// Directories that can be read and written, but not removed or replaced: the next one to work
    /// there would follow whatever stands in their place.
    pub own: Vec<PathBuf>,
    /// The directory that all of this is for. The walls are marked with it, and that is how [`sweep`]
    /// finds whoever is behind them.
    pub whose: Option<PathBuf>,
    /// No sockets that are files on Linux, not even its own, because they can't be told from those
    /// of others. Behind some of them somebody starts whatever they are asked to, without walls.
    pub no_sockets: bool,
}

/// Puts a program behind walls, with a home and a place for temporary files below `dir`, which are
/// made if they aren't there. Call it before the program is added as an argument.
pub fn confine(command: &mut Command, walls: &Walls, dir: &Path, home: &str, tmp: &str) -> Result<()> {
    // Both systems know only real paths.
    let real = |paths: &[PathBuf]| paths.iter().map(|path| path.canonicalize().unwrap_or_else(|_| path.clone())).collect();
    // On Linux, .NET keeps private keys next to its programs.
    let keys: Vec<_> = walls.open.iter().filter(|path| path.ends_with(".dotnet")).map(|path| path.join("corefx")).collect();
    let closed = [&walls.closed[..], &shared(), &keys].concat();
    let own = walls.own.iter().map(|path| itself(path)).collect::<Result<_>>()?;
    let whose = walls.whose.as_deref().map(real_path);
    system::confine(command, &Walls { closed: real(&closed), open: real(&walls.open), own, whose: whose.clone(), ..walls.clone() })?;
    make_dir(dir, home)?;
    make_dir(dir, tmp)?;
    live_in(command, &dir.join(home), &dir.join(tmp), whose.as_deref())
}

/// Keeps what the hub has open from a program that it starts: one that runs for long would hold the output
/// of another, whose reader then waits for it. Linux opens nothing that could be passed on.
pub fn only_its_own(#[cfg_attr(not(target_os = "macos"), expect(unused_variables))] command: &mut Command) {
    #[cfg(target_os = "macos")]
    // SAFETY: between fork and exec it makes system calls only. What isn't open is an error that harms nobody.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, || Ok((3..libc::getdtablesize()).for_each(|fd| _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))));
    }
}

/// The real path of something that may not be there any more.
pub(crate) fn real_path(path: &Path) -> PathBuf {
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

/// Where everybody leaves files for a while, and other disks. Nobody knows what others have there.
fn shared() -> Vec<PathBuf> {
    let others: &[&str] = if cfg!(target_os = "macos") { &["/Volumes"] } else { &["/media", "/mnt"] };
    let temporary = [Some(std::env::temp_dir()), system::temporary()].into_iter().flatten();
    ["/tmp", "/var/tmp"].iter().chain(others).map(PathBuf::from).chain(temporary).collect()
}

fn walls_of(slot: &Slot) -> Walls {
    Walls {
        closed: [&[slot.person().into(), slot.dir().into()], slot.closed()].concat(),
        open: tools(slot.person()),
        own: ["files", "home", "tmp"].map(|name| slot.dir().join(name)).into_iter().chain(slot.data.clone()).collect(),
        whose: Some(slot.dir().into()),
        no_sockets: false,
    }
}

/// The command for a slot, to which the program and its arguments are added.
pub fn command(slot: &Slot) -> Result<Command> {
    let mut command = Command::new("nice");
    command.args(["-n", "10"]);
    confine(&mut command, &walls_of(slot), slot.dir(), "home", "tmp")?;
    command.current_dir(slot.files()).envs([("CI", "1"), ("TZ", "UTC")]);
    command.envs(slot.data.iter().map(|data| ("DATA", data)));
    Ok(command)
}

/// Gives a program a home that isn't the person's, and of the hub's variables only the harmless ones.
fn live_in(command: &mut Command, home: &Path, tmp: &Path, whose: Option<&Path>) -> Result<()> {
    command.env_clear();
    command.envs(PASSED_ON.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
    // Apple's libraries don't look at HOME. Xcode's tools keep their paths in a file, and otherwise
    // complain that they can't write elsewhere.
    command.env("HOME", home).env("CFFIXED_USER_HOME", home).env("xcrun_db", home.join(".xcrun_db")).env("TMPDIR", tmp).env("SHELL", "/bin/sh");
    // Without it, zsh has no here-documents.
    command.env("TMPPREFIX", tmp.join("zsh"));
    // Chrome doesn't look at TMPDIR, and agents try pages in it.
    command.env("MAC_CHROMIUM_TMPDIR", tmp);
    command.envs([("TERM", "dumb"), ("LANG", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" })]);
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    if !cfg!(target_os = "macos") {
        command.env("PATH", path);
        return Ok(());
    }
    make_dir(home, "bin")?;
    let bin = home.join("bin");
    // Shells that people log in with, and Codex uses, put the system's directories first again.
    let first = "PATH=\"$HOME/bin:$PATH\"\n";
    for (name, text) in [("bin/mktemp", MKTEMP), (".zprofile", first), (".profile", first)] {
        let path = home.join(name);
        crate::slots::remove(&path);
        fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(path)?.write_all(text.as_bytes())?;
    }
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&path))).unwrap_or(path);
    command.env("PATH", path);
    // Neither do they look at TMPDIR, but they can be given a name below where they put their files.
    // Whoever is in a sandbox already can't, and may not know it: a hub drops most variables.
    let outer = std::env::var_os(SUFFIX);
    let link = whose.and_then(temporary_link).filter(|link| {
        _ = fs::remove_file(link);
        outer.is_none() && std::os::unix::fs::symlink(tmp, link).is_ok()
    });
    if let Some(name) = link.as_deref().and_then(Path::file_name).or(outer.as_deref()) {
        command.env(SUFFIX, name);
    }
    if let Some(link) = &link {
        // Also much shorter: a socket's path may have 104 letters, and the directory of an agent can
        // take most of them. With a slash, because that of the system has one, and for `find`.
        // Chrome wants to be told apart from all others.
        ["TMPDIR", "MAC_CHROMIUM_TMPDIR"].iter().for_each(|name| _ = command.env(name, link.join("")));
    }
    Ok(())
}

/// Leads Apple's libraries to the TMPDIR of whoever works for this directory.
pub fn temporary_link(whose: &Path) -> Option<PathBuf> {
    Some(system::temporary()?.join(format!("kn-{}", &Hash::of(real_path(whose).as_os_str().as_encoded_bytes()).to_string()[..8])))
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
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        /// Zero if the process may do this to that path. Without an operation: whether it is in a sandbox.
        fn sandbox_check(pid: c_int, operation: *const c_char, kind: c_int, ...) -> c_int;
    }

    /// What a question is about: the name of a service.
    const SERVICE: c_int = 2;

    /// Services that nobody offers. Our walls refuse the first, with a mark behind it, and never the other.
    pub const REFUSED: &str = "knujia.refused";
    const OPEN: &str = "knujia.open";

    /// Whether these are walls like ours, and not just any sandbox.
    pub fn inside() -> bool {
        marked(std::process::id() as c_int, REFUSED)
    }

    pub fn confine(command: &mut Command, walls: &Walls) -> Result<()> {
        if inside() {
            return Ok(());
        }
        // SAFETY: asks about this process, with no operation and so without further arguments.
        if unsafe { sandbox_check(std::process::id() as c_int, std::ptr::null(), 0) } != 0 {
            return Err(err!("no_walls", "This hub was started in the sandbox of another program, where it can't keep what it starts in its place. So nothing runs here.")
                .next(format!("End this hub, process {}. The next command that is typed outside of that sandbox starts another one.", std::process::id())));
        }
        command.args(["/usr/bin/sandbox-exec", "-p", &profile(walls)]);
        Ok(())
    }

    /// Where Apple's libraries put temporary files, whatever TMPDIR says.
    pub fn temporary() -> Option<PathBuf> {
        let mut text = [0u8; 1024];
        // SAFETY: it writes no more than the size it is given, and ends the text with a zero.
        let length = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, text.as_mut_ptr().cast(), text.len()) };
        CStr::from_bytes_until_nul(&text).ok().filter(|_| length > 0).map(|text| Path::new(std::ffi::OsStr::from_bytes(text.to_bytes())).into())
    }

    /// The last rule that fits counts.
    fn profile(walls: &Walls) -> String {
        let below = |paths: &[PathBuf]| paths.iter().map(|p| format!("(subpath {})", quoted(p))).collect::<String>();
        let own = below(&walls.own);
        // The last rule that fits counts, so whatever lies in something else comes after it.
        let closed = walls.closed.iter().map(|path| (path, "(deny file-read* (subpath PATH)) (allow file-read-metadata (subpath PATH))"));
        let mut read: Vec<_> = closed.chain(walls.open.iter().map(|path| (path, "(allow file-read* (subpath PATH))"))).collect();
        read.sort_by_key(|(path, _)| path.components().count());
        let read: String = read.iter().map(|(path, rule)| rule.replace("PATH", &quoted(path))).collect();
        let mark = walls.whose.iter().map(|whose| format!("(deny mach-lookup (global-name \"{}\"))", mark(whose))).collect::<String>();
        let roots = walls.own.iter().map(|path| format!("(literal {})", quoted(path))).collect::<String>();
        let roots = if roots.is_empty() { roots } else { format!("(deny file-write-unlink file-write-create {roots})") };
        // `ps` belongs to root, and nothing like that starts in a sandbox. Tests ask it whether their
        // server has ended. It tells them nothing that they couldn't find out themselves.
        // Some programs need the keychain's service to check certificates. It only gives away what is
        // in files that one can read, and those of the person are closed.
        // Sockets that are files belong to others: Docker, the SSH agent.
        format!(
            r#"(version 1) (allow default)
            (deny file-read* (regex #"/\.knujia(/|$)"))
            {read}
            (allow file-read* (literal "/dev/null"))
            (deny file-write*)
            (allow file-write* (literal "/dev/null") (literal "/dev/zero") (literal "/dev/dtracehelper") (literal "/dev/ptmx")
                (require-all (regex #"^/dev/ttys[0-9]+") (extension "com.apple.sandbox.pty")))
            (allow pseudo-tty)
            (deny file-read* file-write* (literal "/dev/tty"))
            (allow file-read* file-write* {own}) {roots}
            (deny signal) (allow signal (target same-sandbox))
            (allow process-exec (with no-sandbox) (literal "/bin/ps"))
            (deny appleevent-send) (deny lsopen) (deny job-creation) (deny authorization-right-obtain)
            (deny mach-lookup (global-name "com.apple.pasteboard.1") (global-name "{REFUSED}")) {mark}
            (deny network-outbound (subpath "/")) (allow network-outbound (literal "/private/var/run/mDNSResponder") {own})"#
        )
    }

    /// A text for a profile. Paths that aren't UTF-8 don't get in, and so stay closed.
    fn quoted(path: &Path) -> String {
        format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn mark(whose: &Path) -> String {
        format!("{REFUSED}.{}", Hash::of(whose.as_os_str().as_bytes()))
    }

    /// Whatever was started behind walls can't leave them, so that is how it is found, even when it has
    /// left its process group and its parent is gone. Files would say less: others may be allowed to
    /// write exactly there, and what vanishes between two questions is refused to everybody.
    pub fn belongs(pid: i32, whose: &Path) -> bool {
        marked(pid, &mark(whose))
    }

    pub fn marked(pid: c_int, mark: &str) -> bool {
        let refused = |service: &str| {
            let service = CString::new(service).unwrap_or_default();
            // SAFETY: a name is what this kind of question takes, and both texts live until it is answered.
            unsafe { sandbox_check(pid, c"mach-lookup".as_ptr(), SERVICE, service.as_ptr()) }
        };
        // Other sandboxes refuse both or none. Whoever has ended is refused everything, so the last
        // answer shows that it was still there.
        [OPEN, mark, OPEN].map(refused) == [0, 1, 0]
    }

    pub fn processes() -> Vec<i32> {
        let mut pids = vec![0i32; 16 << 10];
        // SAFETY: the kernel writes no more than the size it is given.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&*pids) as c_int) };
        pids.truncate(count.max(0) as usize);
        pids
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
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::io::Error;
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
        let rules = rules(walls).map_err(|error| {
            err!("no_walls", "This Linux can't keep programs in their place: {error}").next("It takes Linux 5.13 or newer, with Landlock turned on: \"landlock\" has to be in /sys/kernel/security/lsm. Until then nothing runs here.")
        })?;
        let mut steps = filter(walls.no_sockets);
        let mark = walls.whose.as_deref().map(mark);
        // SAFETY: between fork and exec it makes system calls only, and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                if let Some(mark) = mark {
                    let limit = libc::rlimit { rlim_cur: mark, rlim_max: mark };
                    // It can't be more than an administrator allows. Then only the process group ends.
                    libc::setrlimit(libc::RLIMIT_LOCKS, &raw const limit);
                }
                check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                check(libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0))?;
                let filter = libc::sock_fprog { len: steps.len() as u16, filter: steps.as_mut_ptr() };
                check(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const filter).into())?;
                Ok(())
            });
        }
        Ok(())
    }

    /// TMPDIR counts for everybody here.
    pub fn temporary() -> Option<PathBuf> {
        None
    }

    fn check(result: i64) -> std::io::Result<i64> {
        if result < 0 { Err(Error::last_os_error()) } else { Ok(result) }
    }

    fn rules(walls: &Walls) -> std::io::Result<OwnedFd> {
        let version = version()?;
        let known = match version {
            ..=1 => (1 << 13) - 1,
            2 => (1 << 14) - 1,
            3 | 4 => (1 << 15) - 1,
            _ => (1 << 16) - 1,
        };
        let rules = Rules { files: known, network: 0, scoped: if version >= 6 { 3 } else { 0 } };
        let size = if version >= 6 { size_of::<Rules>() } else { size_of::<u64>() };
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
        ["null", "zero", "full", "random", "urandom", "ptmx", "pts", "fd"].iter().for_each(|name| allow(&Path::new("/dev").join(name), READ | WRITE));
        Ok(fd)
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
    /// changing the mark ([`mark`]), or the limits of others, and if so, sockets that are files. Pairs
    /// of them, with which a program talks to those it has started, are something else.
    fn filter(no_sockets: bool) -> Vec<libc::sock_filter> {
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
            if no_sockets {
                refuse(&[call(libc::SYS_socket), (FIRST, libc::AF_UNIX as u32, true)]);
                // It makes sockets too, in its own way.
                refuse(&[call(libc::SYS_io_uring_setup)]);
            }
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

    pub fn belongs(pid: i32, whose: &Path) -> bool {
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap_or_default();
        let mark = mark(whose).to_string();
        limits.lines().find_map(|line| line.strip_prefix("Max file locks")).is_some_and(|line| line.split_whitespace().nth(1) == Some(&mark))
    }

    pub fn processes() -> Vec<i32> {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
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
pub(crate) use system::{belongs, processes};

/// Ends everything that runs for a directory ([`Walls::whose`]), also what has left its process group.
pub fn sweep(whose: &Path) {
    let whose = &real_path(whose);
    // Until nobody is found: a signal takes a moment, and one of them may just have started another.
    for _ in 0..1000 {
        let mut found = false;
        for pid in processes().into_iter().filter(|pid| *pid > 1) {
            // Held before the question: if it ends now, the signal reaches nobody, whoever gets its number.
            if let Some(process) = system::Process::of(pid).filter(|_| belongs(pid, whose)) {
                found = true;
                process.kill();
            }
        }
        if !found {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    _ = temporary_link(whose).map(fs::remove_file);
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::system::{REFUSED, marked};
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Child, Stdio};

    /// Runs until it is dropped.
    struct Sleeper(Child);

    impl Sleeper {
        fn new(mut command: Command) -> Sleeper {
            let mut child = command.args(["/bin/sh", "-c", "echo; exec sleep 600"]).stdout(Stdio::piped()).spawn().unwrap();
            // Now it is where it was put.
            child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
            Sleeper(child)
        }

        fn belongs(&self, whose: &Path) -> bool {
            belongs(self.0.id() as i32, &real_path(whose))
        }

        /// What [`inside`] says in there.
        fn is_inside(&self) -> bool {
            marked(self.0.id() as i32, REFUSED)
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            _ = self.0.kill();
            _ = self.0.wait();
        }
    }

    /// A program that starts in the place of another one has its number, as a stranger would later on.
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

    /// Whoever is taken for ours gets killed, so this only asks.
    #[test]
    fn nobody_in_a_sandbox_of_somebody_else_is_ever_ours() {
        if inside() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (ann, ben) = (dir.path().join("ann"), dir.path().join("ben"));
        [&ann, &ben].into_iter().for_each(|dir| fs::create_dir(dir).unwrap());
        let ours = |whose: &Path| {
            let mut command = Command::new("/usr/bin/env");
            confine(&mut command, &Walls { own: vec![whose.into()], whose: Some(whose.into()), ..Walls::default() }, whose, "home", "tmp").unwrap();
            Sleeper::new(command)
        };
        let anns = ours(&ann);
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
        let free = Sleeper::new(Command::new("/usr/bin/env"));
        assert!(!free.is_inside() && !free.belongs(&ann));
        // Everybody on this computer, with the real App Sandbox among them, and whoever has ended.
        let found: Vec<i32> = processes().into_iter().filter(|pid| belongs(*pid, &real_path(&ann))).collect();
        assert_eq!(found, [anns.0.id() as i32]);
        let number = anns.0.id() as i32;
        drop(anns);
        assert!(!belongs(number, &real_path(&ann)));
    }
}
