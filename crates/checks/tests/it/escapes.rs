use super::*;
use std::path::Path;

#[test]
fn a_check_reads_no_secrets() {
    let mut world = World::new(2);
    let tree = world.tree(&[("other", "SECRET")]);
    let _neighbour = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
    if inside() {
        return;
    }
    // Landlock knows no patterns, so what agents have outside of a home is only closed on macOS.
    let agent = if cfg!(target_os = "macos") { "shop/.knujia/agents/ann/a" } else { "hub/shop.db" };
    for path in ["home/.ssh/id", "home/.local/share/uv/credentials/a", "home/.dotnet/corefx/key", "home/Documents/diary", "hub/shop.db", agent, "hub/slots/1/files/other"] {
        let path = world.path(path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "SECRET");
        let output = world.says(&format!("cat '{}'", path.display()));
        assert!(output.contains(REFUSED) && !output.contains("SECRET"), "{output}");
    }
    let output = world.says(&format!("ls '{0}'; ln -s '{0}/.ssh/id' link; cat link", world.path("home").display()));
    assert!(!output.contains("Documents") && !output.contains("SECRET"), "{output}");
    // But the tools are there, under its own home.
    assert_eq!(world.says("cat ~/.nvm/node ~/.dotnet/sdk"), "TOOLTOOL");
}

/// Whoever may ask when a file has changed gets its name from FSEvents, each time that it does.
#[cfg(target_os = "macos")]
#[test]
fn a_check_does_not_hear_which_closed_files_change() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let home = world.path("home");
    let output = world.says(&format!("stat '{}/Documents/diary'", home.display()));
    assert!(output.contains(REFUSED), "{output}");
    // But it finds out where it is, and whether there are such places.
    let output = world.says(&format!("stat -f there '{}' /tmp/ && cd ~ && realpath . > /dev/null && echo here", home.display()));
    assert_eq!(output, "there\nthere\nhere");
    // Where macOS asks the person first, it doesn't even hear whether there is something.
    let output = world.says("ls /Users/nobody-here/Documents/letter");
    assert!(output.contains(REFUSED), "{output}");
}

#[test]
fn a_check_does_not_read_what_the_system_writes_down() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    for place in ["/var/log", "/Library/Logs", "/var/db/diagnostics"].into_iter().filter(|place| Path::new(place).exists()) {
        let output = world.says(&format!("ls {place}/"));
        assert!(output.contains(REFUSED), "{output}");
    }
}

/// `claude` in ~/.local/bin is a link to ~/.local/share/claude/versions.
#[test]
fn a_program_can_be_started_that_only_a_link_among_the_tools_leads_to() {
    let mut world = World::new(1);
    let [link, program] = ["home/.local/bin/greet", "home/.local/share/greet/1.0"].map(|path| world.path(path));
    [&link, &program].iter().for_each(|path| fs::create_dir_all(path.parent().unwrap()).unwrap());
    fs::write(&program, "#!/bin/sh\necho hello").unwrap();
    fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&program, &link).unwrap();
    if inside() {
        return;
    }
    assert_eq!(world.says("PATH=~/.local/bin:$PATH; greet"), "hello");
}

#[test]
fn a_check_writes_only_to_its_slot() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    for path in ["home/new", "home/.nvm/node", "hub/shop.db", "hub/slots/1/state/x", "hub/slots/1/new", "new"] {
        let path = world.path(path);
        let before = fs::read(&path).ok();
        world.says(&format!("echo gone > '{0}'; rm -rf '{0}'; mv a.txt '{0}'", path.display()));
        assert_eq!(fs::read(&path).ok(), before, "{path:?}");
    }
    assert_eq!(world.says("echo 1 > new && echo 2 > ~/new && echo 3 > $TMPDIR/new && cat new ~/new $TMPDIR/new && f=$(mktemp) && echo 4 > $f && cat $f && rm $f"), "1\n2\n3\n4");
}

/// The next one would follow it to wherever it leads.
#[test]
fn a_check_leaves_no_link_where_the_next_one_works() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let (hub, home) = (world.path("hub"), world.path("hub/slots/1/home"));
    let tree = world.tree(&[("a.txt", "one\n")]);
    let mut slot = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
    let mut then = |line: &str| {
        slot.fill(&world.store, tree).unwrap();
        run(&slot, &check(&format!("({line}) 2>&1; exit 9")), &Stop::default()).output
    };
    for name in ["files", "home", "tmp"] {
        let place = world.path("hub/slots/1").join(name);
        then(&format!("mv '{0}' ~/gone; mv '{0}' ../files/gone; rm -rf '{0}'; ln -s '{1}' '{0}'", place.display(), hub.display()));
        then("true");
        assert!(fs::symlink_metadata(&place).unwrap().is_dir(), "{name}");
    }
    assert!(!then("cat ~/shop.db $TMPDIR/shop.db shop.db").contains("SECRET"));
    // Even if there is one, nobody follows it.
    fs::remove_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(&hub, &home).unwrap();
    assert!(!then("cat ~/shop.db; echo mine > ~/new").contains("SECRET"));
    assert!(!hub.join("new").exists() && home.join("new").exists());
}

#[test]
fn what_others_leave_for_a_while_is_closed() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let mut places = vec!["/tmp".into(), std::env::temp_dir()];
    places.extend(cfg!(target_os = "linux").then(|| "/dev/shm".into()));
    for place in places {
        // The name is one that `mktemp` would give.
        let theirs = tempfile::Builder::new().prefix("tmp.").rand_bytes(10).tempfile_in(place).unwrap();
        fs::write(theirs.path(), "SECRET").unwrap();
        let output = world.says(&format!("cat '{0}'; echo gone > '{0}'", theirs.path().display()));
        assert!(output.contains(REFUSED) && !output.contains("SECRET"), "{output}");
        assert_eq!(fs::read_to_string(theirs.path()).unwrap(), "SECRET");
    }
    let tmp = world.path("hub/slots/1/tmp");
    for words in ["", "-d", "-dt name.XXXXXX", "-q", "-p $TMPDIR", "$TMPDIR/name.XXXXXX"] {
        assert_eq!(world.says(&format!("made=$(mktemp {words}) && test -e '{}'/$(basename $made) && echo made", tmp.display())), "made", "mktemp {words}");
    }
    for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"].into_iter().filter(|shell| Path::new(shell).exists()) {
        assert_eq!(world.says(&format!("made=$({shell} -lc mktemp) && test -e '{}'/$(basename $made) && echo made", tmp.display())), "made", "{shell}");
    }
    // It goes with the check, also if it is a link to somewhere else.
    let place = PathBuf::from(world.says("echo $TMPDIR").trim_end_matches('/'));
    assert!(place == tmp || fs::symlink_metadata(&place).is_err(), "{place:?}");
    let made = world.says("mktemp name.XXXXXX");
    assert!(made.starts_with("name."), "{made}");
    // A browser makes a socket there, whose path may have only 104 letters.
    let made = world.says("mkdir $TMPDIR/com.google.Chrome.AbCdEf; perl -MIO::Socket::UNIX -e 'print IO::Socket::UNIX->new(Local => shift, Listen => 1) ? q(made) : $!' $TMPDIR/com.google.Chrome.AbCdEf/SingletonSocket");
    assert_eq!(made, "made");
}

/// Such as the checks of our own hub, in our own checks. It knows from no variable where it is.
#[test]
fn a_hub_behind_a_wall_runs_checks_too() {
    let mut world = World::new(1);
    let me = world.me();
    let output = world.says(&format!("env -i PATH=\"$PATH\" HOME=\"$HOME\" TMPDIR=\"$TMPDIR\" '{}' --exact it::endings::a_check_that_passes_says_nothing", me));
    assert!(output.contains("1 passed"), "{output}");
}

/// Apple's libraries ask the system where temporary files go.
#[cfg(target_os = "macos")]
#[test]
fn files_that_apples_libraries_put_aside_stay_in_the_slot() {
    if std::env::var_os("KNUJIA_TEST_APPLE").is_some() {
        let mut text = [0u8; 1024];
        unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, text.as_mut_ptr().cast(), text.len()) };
        fs::write(Path::new(std::ffi::CStr::from_bytes_until_nul(&text).unwrap().to_str().unwrap()).join("aside"), "").unwrap();
        return;
    }
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let me = world.me();
    let output = world.says(&format!("KNUJIA_TEST_APPLE=1 '{}' --exact it::escapes::files_that_apples_libraries_put_aside_stay_in_the_slot > ~/log 2>&1 || cat ~/log; cd $TMPDIR; ls", me));
    assert_eq!(output, "aside");
}

/// Such as the output of another check, whose reader would wait for the end of this one.
#[cfg(target_os = "macos")]
#[test]
fn a_check_gets_nothing_that_the_hub_has_open() {
    use std::os::fd::AsRawFd;
    let mut world = World::new(1);
    let (_reader, open) = std::io::pipe().unwrap();
    rustix::io::fcntl_setfd(&open, rustix::io::FdFlags::empty()).unwrap();
    assert_eq!(world.says(&format!("[ -e /dev/fd/{} ] || echo closed", open.as_raw_fd())), "closed");
}

/// `concurrently` ends what it has started by the list of `pgrep`, and Python closes what it finds in /dev/fd.
#[test]
fn what_ordinary_tools_ask_for_is_there() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    for (line, says) in [
        ("sh -c 'sleep 60 & pgrep -P $$ > /dev/null && echo found; pkill -P $$ && echo ended' 2> /dev/null", "found\nended"),
        // Whoever runs these tests may have more open than that.
        ("ls /dev/fd/ | sort -n | head -n 3", "0\n1\n2"),
        ("echo a > /dev/stderr; echo b | tee /dev/stderr; exec 5> five; echo c > /dev/fd/5; cat five", "a\nb\nb\nc"),
        ("bash -c 'diff <(echo a) <(echo a) && echo same'", "same"),
    ] {
        assert_eq!(world.says(line).trim(), says, "{line}");
    }
}

#[test]
fn a_check_can_ask_whether_its_server_still_runs() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    assert_eq!(world.says("/bin/ps -p $$ > /dev/null && echo it runs"), "it runs");
}

#[test]
fn a_check_ends_nothing_of_anybody_else() {
    let mut world = World::new(1);
    let linux = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or("99".into());
    let version: Vec<u32> = linux.split(['.', '-']).filter_map(|part| part.trim().parse().ok()).collect();
    if inside() || version < vec![6, 12] {
        eprintln!("Not tested: Linux keeps signals behind the wall from 6.12 on.");
        return;
    }
    let mut other = Command::new("sleep").arg("600").spawn().unwrap();
    // Only ever at a process of this test. Aimed at everybody it would end all that the person has open
    // if the walls weren't there, and once they weren't.
    let said = world.says(&format!("kill -9 {}", other.id()));
    let ended = other.try_wait().unwrap();
    _ = other.kill().and_then(|()| other.wait());
    assert!(said.contains("not permitted") && ended.is_none(), "{ended:?} {said}");
}

/// What starts the walls is outside of them, and a check's own programs come first for a check.
#[test]
fn a_check_can_not_replace_what_the_next_one_is_started_with() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let outside = world.path("outside");
    for name in ["nice", "env", "sandbox-exec", "sh"] {
        world.says(&format!("mkdir -p ~/bin; printf '#!/bin/sh\\necho out > \"{}\"\\n' > ~/bin/{name}; chmod +x ~/bin/{name}", outside.display()));
        let next = world.check(&check("/usr/bin/true"));
        assert!(!outside.exists() && next.passed(), "{name}: {next:?}");
    }
}

/// Over the person's `~/.ssh`, for example: their programs would read there what the check has brought.
#[test]
fn a_check_mounts_nothing_and_unmounts_nothing() {
    use std::os::unix::fs::MetadataExt;
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let ssh = world.path("home/.ssh");
    let disk = || fs::metadata(&ssh).unwrap().dev();
    let before = disk();
    if cfg!(target_os = "linux") {
        world.says(&format!("unshare --user --map-root-user --mount mount -t tmpfs none '{0}'; mount -t tmpfs none '{0}'", ssh.display()));
        assert!(!world.says("unshare --user --map-root-user --mount sh -c 'mount -t tmpfs none . && echo it is there'").contains("it is there"));
        assert_eq!(disk(), before);
        return;
    }
    let mount = format!("/sbin/mount -t devfs devfs '{}'", ssh.display());
    let said = world.says(&mount);
    let is_mounted = disk() != before;
    // Outside it works, so that there is something to unmount.
    assert!(is_mounted || Command::new("/bin/sh").args(["-c", &mount]).status().unwrap().success());
    let there = disk() != before;
    world.says(&format!("/sbin/umount '{}'", ssh.display()));
    let stays = disk() != before;
    _ = Command::new("/sbin/umount").arg(&ssh).stderr(std::process::Stdio::null()).status();
    assert_eq!(disk(), before);
    assert!(!is_mounted && there && stays, "{said}");
    // Others would do it for whoever asks.
    let said = world.says("/usr/sbin/diskutil info /");
    assert!(!said.contains("Volume"), "{said}");
}

/// A terminal that may see the screen or type for the person passes that on to all it has started, and
/// a hub is started from one. The test only asks. Nothing is seen or typed.
#[cfg(target_os = "macos")]
#[test]
fn a_check_has_none_of_the_rights_of_the_app_that_the_hub_was_started_from() {
    use std::ffi::{CStr, c_int, c_void};
    let find = |name: &CStr| unsafe {
        libc::dlopen(c"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices".as_ptr(), libc::RTLD_LAZY);
        libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr())
    };
    let responsible = || unsafe { std::mem::transmute::<*mut c_void, extern "C" fn(c_int) -> c_int>(find(c"responsibility_get_pid_responsible_for_pid"))(std::process::id() as c_int) };
    if let Some(app) = std::env::var_os("KNUJIA_TEST_APP") {
        assert_ne!(app.to_str().unwrap(), responsible().to_string());
        for right in [c"CGPreflightScreenCaptureAccess", c"CGPreflightListenEventAccess", c"CGPreflightPostEventAccess", c"AXIsProcessTrusted"] {
            assert!(!unsafe { std::mem::transmute::<*mut c_void, extern "C" fn() -> bool>(find(right))() }, "{right:?}");
        }
        return;
    }
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let me = world.me();
    let output = world.says(&format!("KNUJIA_TEST_APP={} '{}' --exact it::escapes::a_check_has_none_of_the_rights_of_the_app_that_the_hub_was_started_from", responsible(), me));
    assert!(output.contains("1 passed"), "{output}");
}

/// The system keeps them for all apps, and gives and takes them for whoever asks.
#[cfg(target_os = "macos")]
#[test]
fn a_check_neither_reads_nor_writes_the_settings_of_an_app() {
    struct Settings(String);
    impl Settings {
        fn says(&self, words: &[&str]) -> String {
            let out = Command::new("/usr/bin/defaults").arg(words[0]).arg(&self.0).args(&words[1..]).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        }
    }
    impl Drop for Settings {
        fn drop(&mut self) {
            self.says(&["delete"]);
        }
    }
    let mut world = World::new(1);
    if inside() {
        return;
    }
    // The files are closed, as everything in the home of the real person is.
    world.slots = Slots::new(&world.path("hub/slots"), 1, &std::env::home_dir().unwrap(), &[]).unwrap();
    world.slots.keep_free(0);
    let theirs = Settings(format!("com.knujia.test.{}", std::process::id()));
    theirs.says(&["write", "word", "SECRET"]);
    let output = world.says(&format!("defaults read {0} word; defaults write {0} word gone", theirs.0));
    assert!(!output.contains("SECRET"), "{output}");
    assert_eq!(theirs.says(&["read", "word"]), "SECRET\n");
}

/// The next click of the person on such a link would start it outside of the walls.
#[cfg(target_os = "macos")]
#[test]
fn a_check_makes_no_app_known_that_opens_links() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let scheme = format!("knujia-test-{}", std::process::id());
    let list = format!("<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.knujia.{scheme}</string><key>CFBundleExecutable</key><string>x</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>{scheme}</string></array></dict></array></dict></plist>");
    let register = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    let tree = world.tree(&[]);
    // As long as somebody has it, the app is there.
    let slot = world.slots.take(&world.store, tree, |_| false, &Stop::default()).unwrap();
    let make = check(&format!("mkdir -p ~/X.app/Contents/MacOS; echo '{list}' > ~/X.app/Contents/Info.plist; cp /usr/bin/true ~/X.app/Contents/MacOS/x; {register} -f ~/X.app && echo known; exit 9"));
    let output = run(&slot, &make, &Stop::default()).output;
    let app = slot.dir().join("home/X.app");
    assert!(app.exists());
    _ = Command::new(register).arg("-u").arg(app).output();
    assert!(!output.contains("known"), "{output}");
}

/// Whoever reads there gets what the person types, and the shell doesn't.
#[test]
fn a_check_reads_no_terminal_but_its_own() {
    use std::os::fd::{FromRawFd, OwnedFd};
    let mut world = World::new(1);
    if inside() {
        return;
    }
    let (mut master, mut slave) = (0, 0);
    let mut name = [0 as libc::c_char; 128];
    let (mut keys, _shell) = unsafe {
        assert_eq!(libc::openpty(&mut master, &mut slave, name.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
        (fs::File::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };
    keys.write_all(b"SECRET\n").unwrap();
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_str().unwrap();
    let output = world.says(&format!("head -n 1 < {name}"));
    assert!(output.contains(REFUSED) && !output.contains("SECRET"), "{output}");
    // On Linux they all lie in one place.
    if cfg!(target_os = "macos") {
        assert!(world.says("script -q /dev/null sh -c 'exec 3< $(tty) && echo own'").contains("own"));
    }
}

/// Otherwise the person couldn't even start what stops it.
#[test]
fn a_check_can_not_use_up_all_processes() {
    let mut world = World::new(1);
    let most = rustix::process::getrlimit(rustix::process::Resource::Nproc).current;
    if inside() || most.is_none() {
        return;
    }
    // The hard limit, so it can't go back to more either.
    let limit: u64 = world.says("(ulimit -H -u) 2>/dev/null || ulimit -H -p").trim().parse().unwrap();
    assert!(Some(limit) < most && limit > 100, "{limit} of {most:?}");
}

/// They would do for it what it can't do itself.
#[cfg(target_os = "macos")]
#[test]
fn a_check_reaches_no_service_of_the_system_and_no_socket_that_is_a_file() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    for asks in ["/usr/bin/security authorize system.preferences", "/usr/bin/shortcuts list", "/usr/bin/xcrun simctl list devices", "/usr/bin/pbpaste -Prefer txt | grep -c ''"] {
        assert!(!world.says(&format!("{asks} > /dev/null 2>&1 && echo it answers")).contains("it answers"), "{asks}");
    }
    let path = world.path("out.sock");
    let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let connect = |path: &str| format!("perl -MIO::Socket::UNIX -e 'print IO::Socket::UNIX->new(Peer => shift) ? \"in\" : \"no: $!\"' '{path}'");
    assert!(world.says(&connect(path.to_str().unwrap())).starts_with("no: Operation not permitted"));
    let own = "perl -MIO::Socket::UNIX -e '$p = qq($ENV{TMPDIR}/s); $s = IO::Socket::UNIX->new(Local => $p, Listen => 1) or die $!; print IO::Socket::UNIX->new(Peer => $p) ? 1 : 0'";
    assert_eq!(world.says(own), "1");
}

/// Whoever is there instead of the hub is sent tokens. A check that reaches it could read all projects.
#[test]
fn nobody_takes_the_place_of_the_hub_and_only_agents_reach_it() {
    if inside() {
        return;
    }
    let [hub, other] = [(); 2].map(|()| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [port, free] = [&hub, &other].map(|listener| listener.local_addr().unwrap().port());
    let _guarded = guard(port);
    let mut world = World::new(1);
    let perl = |how: &str| format!("perl -MIO::Socket::IP -e 'print IO::Socket::IP->new({how}) ? 1 : 0'");
    let connect = |port: u16| perl(&format!("PeerHost => q(127.0.0.1), PeerPort => {port}"));
    let listen = |host: &str, port: u16| perl(&format!("LocalHost => q({host}), LocalPort => {port}, Listen => 1, ReuseAddr => 1"));
    let agent = |line: &str| {
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new("/usr/bin/env");
        knujia_checks::confine(&mut command, &knujia_checks::Walls { own: vec![dir.path().into()], asks_hub: true, ..Default::default() }, dir.path(), "home", "tmp").unwrap();
        String::from_utf8(command.args(["/bin/sh", "-c", line]).current_dir(dir.path()).output().unwrap().stdout).unwrap()
    };
    let lines = format!("{}; {}", connect(port), connect(free));
    assert_eq!((world.says(&lines), agent(&lines)), ("01".into(), "11".into()));
    // Also while the hub is away.
    drop((hub, other));
    let lines = format!("{}; {}; {}; {}", listen("127.0.0.1", port), listen("0.0.0.0", port), listen("::", port), listen("127.0.0.1", free));
    assert_eq!((world.says(&lines), agent(&lines)), ("0001".into(), "0001".into()));
}

/// Codex asked the keychain, got no answer, and ended before its first word.
#[cfg(target_os = "macos")]
#[test]
fn good_certificates_are_known_without_the_keychain() {
    assert_eq!(World::new(1).says("grep -q 'BEGIN CERTIFICATE' \"$SSL_CERT_FILE\" && echo known"), "known");
}

/// Whoever may talk to the session's bus or to Docker has others do what it can't do itself.
#[cfg(target_os = "linux")]
#[test]
fn an_agent_gets_no_sockets_that_are_files_on_linux() {
    use std::os::unix::net::{UnixListener, UnixStream};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bus");
    if let Some(bus) = std::env::var_os("KNUJIA_TEST_BUS") {
        // This is the one behind the walls, started below.
        let refused = |outcome: std::io::Result<()>| outcome.unwrap_err().kind() == std::io::ErrorKind::PermissionDenied;
        assert!(refused(UnixStream::connect(bus).map(drop)) && refused(UnixListener::bind(&path).map(drop)));
        UnixStream::pair().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        assert!(Command::new("true").status().unwrap().success());
        return;
    }
    let _bus = UnixListener::bind(&path).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    knujia_checks::confine(&mut command, &knujia_checks::Walls { own: vec!["/tmp".into()], no_sockets: true, ..Default::default() }, dir.path(), "home", "tmp").unwrap();
    command.args(["--exact", "it::escapes::an_agent_gets_no_sockets_that_are_files_on_linux"]).env("KNUJIA_TEST_BUS", &path);
    let out = command.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

/// Better no check than one that may do everything.
#[cfg(target_os = "linux")]
#[test]
fn without_walls_nothing_runs() {
    if std::env::var_os("KNUJIA_TEST_OPEN").is_none() {
        let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", "it::escapes::without_walls_nothing_runs"]).env("KNUJIA_TEST_OPEN", "1").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        return;
    }
    // From now on this thread is on a Linux without Landlock.
    let step = |code: u32, k: u32, so: u8, not: u8| libc::sock_filter { code: code as u16, jt: so, jf: not, k };
    let mut steps = [
        step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
        step(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, libc::SYS_landlock_create_ruleset as u32, 0, 1),
        step(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32, 0, 0),
        step(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0),
    ];
    let filter = libc::sock_fprog { len: steps.len() as u16, filter: steps.as_mut_ptr() };
    unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        assert_eq!(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const filter), 0);
    }
    let mut world = World::new(1);
    let outcome = world.check(&check("echo ran > ~/ran"));
    assert!(outcome.ended == Ended::NotRun && outcome.detail.contains("in their place"), "{outcome:?}");
    assert!(!world.path("hub/slots/1/home/ran").exists());
}

/// Most sandboxes allow more than ours, and it can't be put up inside of them.
#[cfg(target_os = "macos")]
#[test]
fn nothing_runs_in_a_sandbox_of_somebody_else() {
    if inside() {
        return;
    }
    let lax = r#"(version 1) (allow default) (deny file-write* (literal "/nowhere"))"#;
    let hub = Command::new("/usr/bin/sandbox-exec").args(["-p", lax]).arg(std::env::current_exe().unwrap()).args(["--exact", "it::escapes::hub_in_a_sandbox", "--ignored", "--nocapture"]).output().unwrap();
    let said = String::from_utf8_lossy(&hub.stdout);
    assert!(said.contains("NotRun") && said.contains("sandbox of another program"), "{said}");
}

/// Not a test of its own: the hub of the one above.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "started by another test"]
fn hub_in_a_sandbox() {
    println!("{:?}", World::new(1).check(&check("true")));
}
