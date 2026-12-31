use super::*;

/// A small web server: answers with what is in the file "page". Whoever only looks whether it is
/// there may be gone before it answers, and must not end it.
const SERVER: &str = "perl -MIO::Socket::INET -e '$SIG{PIPE} = q(IGNORE); $s = IO::Socket::INET->new(LocalAddr => q(127.0.0.1), LocalPort => $ENV{PORT}, Listen => 5, ReuseAddr => 1) or die $!; \
    while ($c = $s->accept) { $c->recv($_, 999); open F, q(page); print $c qq(HTTP/1.0 200 OK\\r\\nContent-Type: text/html\\r\\n\\r\\n), <F>; close $c }'";

fn product(world: &mut World, page: &str, preview: &Preview) -> Result<Running> {
    let tree = world.tree(&[("page", page)]);
    start(world.slots.take(&world.store, tree, |_| false, &Stop::default())?, preview, &Stop::default())
}

fn get(entrance: &Entrance) -> Option<String> {
    let mut stream = entrance.connect().ok()?;
    // Somebody else may never answer.
    stream.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").ok()?;
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    Some(text.split_once("\r\n\r\n")?.1.into())
}

#[test]
fn two_states_of_the_product_run_side_by_side() {
    let mut world = World::new(2);
    let preview = Preview { run: SERVER.into(), prepare: None };
    let mut old = product(&mut world, "old", &preview).unwrap();
    let new = product(&mut world, "new", &preview).unwrap();
    assert_eq!((get(&old.entrance), get(&new.entrance)), (Some("old".into()), Some("new".into())));
    assert!(old.alive());
    let entrance = old.entrance.clone();
    drop(old);
    assert_eq!((get(&entrance), get(&new.entrance)), (None, Some("new".into())));
}

#[test]
fn a_product_with_a_port_of_its_own_is_found_by_the_address_it_prints() {
    let mut world = World::new(1);
    let own = SERVER.replace("$ENV{PORT}", "0").replace("or die $!;", "or die $!; $| = 1; print q(Local: http://localhost:), $s->sockport, qq(/\\n);");
    let running = product(&mut world, "mine", &Preview { run: own, prepare: None }).unwrap();
    assert_eq!(get(&running.entrance), Some("mine".into()));
}

/// A check comes out the same everywhere. But a shop closes when the clock on its person's wall says so.
#[test]
fn a_product_has_the_time_of_its_person() {
    let mut world = World::new(2);
    let own = format!("echo $(date +%z) ${{CI:-no check}} > page; {SERVER}");
    let running = product(&mut world, "", &Preview { run: own, prepare: None }).unwrap();
    let here = Command::new("date").env_remove("TZ").arg("+%z").output().unwrap();
    assert_eq!(get(&running.entrance).unwrap().trim(), format!("{} no check", String::from_utf8_lossy(&here.stdout).trim()));
    assert_eq!(world.says("echo $(date +%z) $CI"), "+0000 1");
}

/// Such as one that isn't ready yet, or a starter that gives its port to the real server.
#[test]
fn a_product_that_closes_its_first_connections_is_found_all_the_same() {
    let mut world = World::new(1);
    let slow = SERVER.replace("while ($c", "for (1..3) { close $s->accept } while ($c");
    let running = product(&mut world, "ready", &Preview { run: slow, prepare: None }).unwrap();
    // One that was seen in the moment before it was closed counts too, so some may be left.
    assert!((0..4).any(|_| get(&running.entrance).as_deref() == Some("ready")));
}

/// Something else of the person's on this computer, such as the hub or a database.
struct Service {
    port: u16,
    heard: std::thread::JoinHandle<Vec<u8>>,
}

impl Service {
    fn new() -> Service {
        let service = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = service.local_addr().unwrap().port();
        let heard = std::thread::spawn(move || {
            let mut heard = vec![];
            while !heard.ends_with(b"THE END") {
                service.accept().unwrap().0.read_to_end(&mut heard).unwrap();
            }
            heard
        });
        Service { port, heard }
    }

    /// Whether anybody has told it anything.
    fn heard_nothing(self) -> bool {
        std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap().write_all(b"THE END").unwrap();
        self.heard.join().unwrap() == b"THE END"
    }
}

#[test]
fn a_product_cannot_lead_anybody_to_something_else_on_this_computer() {
    let mut world = World::new(1);
    let service = Service::new();
    let own = SERVER.replace("$ENV{PORT}", "0").replace("or die $!;", "or die $!; $| = 1; print q(Local: http://localhost:), $s->sockport, qq(/\n);");
    let running = product(&mut world, "mine", &Preview { run: format!("echo http://127.0.0.1:{}/; {own}", service.port), prepare: None }).unwrap();
    assert_eq!(get(&running.entrance), Some("mine".into()));
    assert!(service.heard_nothing());
    drop(running);

    let service = Service::new();
    let error = product(&mut world, "", &Preview { run: format!("echo http://127.0.0.1:{}/; sleep 0.3", service.port), prepare: None }).err().unwrap();
    assert!(error.is("product_failed"), "{error}");
    assert!(service.heard_nothing());
}

#[test]
fn the_same_port_of_another_address_does_not_lead_to_something_else_either() {
    let mut world = World::new(1);
    // The second takes all addresses, which macOS allows although the other one has that already.
    for address in ["::1", if cfg!(target_os = "macos") { "::" } else { "::1" }] {
        let service = Service::new();
        let own = SERVER.replace("IO::Socket::INET", "IO::Socket::IP").replace("LocalAddr => q(127.0.0.1)", &format!("LocalHost => q({address})")).replace("$ENV{PORT}", &service.port.to_string());
        let running = product(&mut world, "mine", &Preview { run: format!("echo http://localhost:{}/; {own}", service.port), prepare: None }).unwrap();
        assert_eq!(get(&running.entrance), Some("mine".into()), "{address}");
        assert!(service.heard_nothing());
    }
}

#[test]
fn a_product_that_does_not_start_says_why() {
    let mut world = World::new(1);
    let error = product(&mut world, "", &Preview { run: "echo no database; exit 1".into(), prepare: None }).err().unwrap();
    assert!(error.is("product_failed"));
    assert_eq!(error.data["output"], "no database");
    let error = product(&mut world, "", &Preview { run: SERVER.into(), prepare: Some("echo no net; exit 1".into()) }).err().unwrap();
    assert!(error.message.contains("prepared"), "{error}");
}

#[test]
fn the_product_nobody_looks_at_makes_room() {
    let mut world = World::new(2);
    let trees = ["a", "b", "c"].map(|page| world.tree(&[("page", page)]));
    let products = Products::new(world.slots.clone());
    let preview = Preview { run: SERVER.into(), prepare: None };
    let open = |i: usize| products.open(trees[i], &preview, None, &Stop::default(), |slots| slots.take(&world.store, trees[i], |_| false, &Stop::default()), |running| running.entrance.clone()).unwrap();
    let (a, b) = (open(0), open(1));
    assert_eq!(open(0).at, a.at, "it still runs");
    let c = open(2);
    assert_eq!((get(&a), get(&b), get(&c)), (Some("a".into()), None, Some("c".into())));
    products.close_idle(Duration::from_secs(3600));
    assert_eq!(get(&a), Some("a".into()));
    products.close_idle(Duration::ZERO);
    assert_eq!((get(&a), get(&c)), (None, None));
}

#[test]
fn what_a_product_remembers_is_there_for_its_next_version() {
    let mut world = World::new(2);
    let trees = ["a", "b"].map(|page| world.tree(&[("page", page)]));
    let products = Products::new(world.slots.clone());
    let data = world.path("data");
    // Every start is one more line, and the page says how many there are.
    let preview = Preview { run: format!("echo x >> $DATA/log; wc -l < $DATA/log | tr -d ' \\n' > page; {SERVER}"), prepare: None };
    let open = |i: usize, data: &std::path::Path| products.open(trees[i], &preview, Some(data), &Stop::default(), |slots| slots.take(&world.store, trees[i], |_| false, &Stop::default()), |running| running.entrance.clone()).unwrap();
    let old = open(0, &data);
    assert_eq!(get(&old), Some("1".into()));
    assert_eq!(open(0, &data).at, old.at, "it still runs");
    let new = open(1, &data);
    assert_eq!((get(&old), get(&new)), (None, Some("2".into())), "never two on the same data");
    assert_eq!((get(&open(0, &world.path("copy"))), get(&new)), (Some("1".into()), Some("2".into())));
}
