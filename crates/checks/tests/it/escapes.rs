use super::*;
use std::path::Path;

#[test]
fn a_check_reads_no_secrets() {
    let mut world = World::new(2);
    let tree = world.tree(&[("other", "SECRET")]);
    let _neighbour = world.slots.take(&world.store, tree, &Stop::default()).unwrap();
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
    for name in ["files", "home", "tmp"] {
        let place = world.path("hub/slots/1").join(name);
        world.says(&format!("mv '{0}' ~/gone; mv '{0}' ../files/gone; rm -rf '{0}'; ln -s '{1}' '{0}'", place.display(), hub.display()));
        assert!(fs::symlink_metadata(&place).unwrap().is_dir(), "{name}");
    }
    assert!(!world.says("cat ~/shop.db $TMPDIR/shop.db shop.db").contains("SECRET"));
    // Even if there is one, nobody follows it.
    fs::remove_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(&hub, &home).unwrap();
    assert!(!world.says("cat ~/shop.db; echo mine > ~/new").contains("SECRET"));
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
        let made = world.says(&format!("mktemp {words}"));
        assert!(tmp.join(Path::new(&made).file_name().unwrap()).exists(), "mktemp {words}: {made}");
    }
    for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"].into_iter().filter(|shell| Path::new(shell).exists()) {
        let made = world.says(&format!("{shell} -lc mktemp"));
        assert!(tmp.join(Path::new(&made).file_name().unwrap()).exists(), "{shell}: {made}");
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
    let me = std::env::current_exe().unwrap();
    let output = World::new(1).says(&format!("env -i PATH=\"$PATH\" HOME=\"$HOME\" TMPDIR=\"$TMPDIR\" '{}' --exact endings::a_check_that_passes_says_nothing", me.display()));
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
    let me = std::env::current_exe().unwrap();
    let output = world.says(&format!("KNUJIA_TEST_APPLE=1 '{}' --exact escapes::files_that_apples_libraries_put_aside_stay_in_the_slot > ~/log 2>&1 || cat ~/log; cd $TMPDIR; ls", me.display()));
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

/// They would do for it what it can't do itself.
#[cfg(target_os = "macos")]
#[test]
fn a_check_reaches_no_service_of_the_system_and_no_socket_that_is_a_file() {
    let mut world = World::new(1);
    if inside() {
        return;
    }
    assert_eq!(world.says("/usr/bin/security authorize system.preferences 2>&1 | cut -c1-2"), "NO");
    let path = world.path("out.sock");
    let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let connect = |path: &str| format!("perl -MIO::Socket::UNIX -e 'print IO::Socket::UNIX->new(Peer => shift) ? \"in\" : \"no: $!\"' '{path}'");
    assert!(world.says(&connect(path.to_str().unwrap())).starts_with("no: Operation not permitted"));
    let own = format!("perl -MIO::Socket::UNIX -e '$s = IO::Socket::UNIX->new(Local => shift, Listen => 1) or die $!; sleep 60' $TMPDIR/s & until [ -e $TMPDIR/s ]; do sleep 0.02; done; {}", connect("$TMPDIR/s").replace('\'', "\"").replace("\"in\"", "q(in)").replace("\"no: $!\"", "q(no)"));
    assert_eq!(world.says(&own), "in");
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
    for no_sockets in [false, true] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        knujia_checks::confine(&mut command, &knujia_checks::Walls { own: vec!["/tmp".into()], no_sockets, ..Default::default() }, dir.path(), "home", "tmp").unwrap();
        command.args(["--exact", "escapes::an_agent_gets_no_sockets_that_are_files_on_linux"]).env("KNUJIA_TEST_BUS", &path);
        let out = command.output().unwrap();
        assert_eq!(out.status.success(), no_sockets, "{}", String::from_utf8_lossy(&out.stdout));
    }
}

/// Better no check than one that may do everything.
#[cfg(target_os = "linux")]
#[test]
fn without_walls_nothing_runs() {
    if std::env::var_os("KNUJIA_TEST_OPEN").is_none() {
        let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", "escapes::without_walls_nothing_runs"]).env("KNUJIA_TEST_OPEN", "1").output().unwrap();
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
    let hub = Command::new("/usr/bin/sandbox-exec").args(["-p", lax]).arg(std::env::current_exe().unwrap()).args(["--exact", "escapes::hub_in_a_sandbox", "--ignored", "--nocapture"]).output().unwrap();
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
