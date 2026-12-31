use super::*;

#[test]
fn a_check_reads_no_secrets() {
    let mut world = World::new(2);
    let tree = world.tree(&[("other", "SECRET")]);
    let _neighbour = world.slots.take(&world.store, tree, &Stop::default()).unwrap();
    if sandboxed() {
        return;
    }
    // Landlock knows no patterns, so what agents have outside of a home is only closed on macOS.
    let agent = if cfg!(target_os = "macos") { "shop/.knujia/agents/ann/a" } else { "hub/shop.db" };
    for path in ["home/.ssh/id", "home/Documents/diary", "hub/shop.db", agent, "hub/slots/1/files/other"] {
        let path = world.path(path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "SECRET");
        let output = world.says(&format!("cat '{}'", path.display()));
        assert!(output.contains(REFUSED) && !output.contains("SECRET"), "{output}");
    }
    let output = world.says(&format!("ls '{0}'; ln -s '{0}/.ssh/id' link; cat link", world.path("home").display()));
    assert!(!output.contains("Documents") && !output.contains("SECRET"), "{output}");
    // But the tools are there, under its own home.
    assert_eq!(world.says("cat ~/.nvm/node"), "TOOL");
}

#[test]
fn a_check_writes_only_to_its_slot() {
    let mut world = World::new(1);
    if sandboxed() {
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

#[test]
fn a_check_can_ask_whether_its_server_still_runs() {
    let mut world = World::new(1);
    if sandboxed() {
        return;
    }
    assert_eq!(world.says("/bin/ps -p $$ > /dev/null && echo it runs"), "it runs");
}

#[test]
fn a_check_cannot_make_others_act_for_it() {
    let mut world = World::new(1);
    let linux = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or("99".into());
    let version: Vec<u32> = linux.split(['.', '-']).filter_map(|part| part.trim().parse().ok()).collect();
    if sandboxed() || version < vec![6, 12] {
        return;
    }
    let mut other = Command::new("sleep").arg("60").spawn().unwrap();
    // It only gets itself.
    let outcome = world.check(&check(&format!("kill -9 {}; kill -9 -1", other.id())));
    assert!(other.try_wait().unwrap().is_none(), "{outcome:?}");
    other.kill().unwrap();
    other.wait().unwrap();
    if cfg!(target_os = "linux") {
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
        knujia_checks::confine(&mut command, &knujia_checks::Walls { own: vec!["/tmp".into()], no_sockets, ..Default::default() });
        command.args(["--exact", "escapes::an_agent_gets_no_sockets_that_are_files_on_linux"]).env("KNUJIA_TEST_BUS", &path);
        let out = command.output().unwrap();
        assert_eq!(out.status.success(), no_sockets, "{}", String::from_utf8_lossy(&out.stdout));
    }
}
