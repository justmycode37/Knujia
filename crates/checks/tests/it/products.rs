use super::*;

/// A small web server: answers with what is in the file "page". Whoever only looks whether it is
/// there may be gone before it answers, and must not end it.
const SERVER: &str = "perl -MIO::Socket::INET -e '$SIG{PIPE} = q(IGNORE); $s = IO::Socket::INET->new(LocalAddr => q(127.0.0.1), LocalPort => $ENV{PORT}, Listen => 5, ReuseAddr => 1) or die $!; \
    while ($c = $s->accept) { $c->recv($_, 999); open F, q(page); print $c qq(HTTP/1.0 200 OK\\r\\nContent-Type: text/html\\r\\n\\r\\n), <F>; close $c }'";

fn product(world: &mut World, page: &str, preview: &Preview) -> Result<Running> {
    let tree = world.tree(&[("page", page)]);
    start(world.slots.take(&world.store, tree, &Stop::default())?, preview, &Stop::default())
}

fn get(port: u16) -> Option<String> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").ok()?;
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    Some(text.split_once("\r\n\r\n")?.1.into())
}

/// Its port is free again, so by now another product may answer there.
fn closed(port: u16, page: &str) -> bool {
    get(port).is_none_or(|text| text != page)
}

#[test]
fn two_states_of_the_product_run_side_by_side() {
    let mut world = World::new(2);
    let preview = Preview { run: SERVER.into(), prepare: None };
    let mut old = product(&mut world, "old", &preview).unwrap();
    let new = product(&mut world, "new", &preview).unwrap();
    assert_eq!((get(old.port), get(new.port)), (Some("old".into()), Some("new".into())));
    assert!(old.alive());
    let port = old.port;
    drop(old);
    assert_eq!((closed(port, "old"), get(new.port)), (true, Some("new".into())));
}

#[test]
fn a_product_with_a_port_of_its_own_is_found_by_the_address_it_prints() {
    let mut world = World::new(1);
    let own = SERVER.replace("$ENV{PORT}", "0").replace("or die $!;", "or die $!; $| = 1; print q(Local: http://localhost:), $s->sockport, qq(/\\n);");
    let running = product(&mut world, "mine", &Preview { run: own, prepare: None }).unwrap();
    assert_eq!(get(running.port), Some("mine".into()));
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
    let open = |i: usize| products.open(trees[i], &preview, None, &Stop::default(), |slots| slots.take(&world.store, trees[i], &Stop::default()), |running| running.port).unwrap();
    let (a, b) = (open(0), open(1));
    assert_eq!(open(0), a, "it still runs");
    let c = open(2);
    assert_eq!((get(a), closed(b, "b"), get(c)), (Some("a".into()), true, Some("c".into())));
    products.close_idle(Duration::from_secs(60));
    assert_eq!(get(a), Some("a".into()));
    products.close_idle(Duration::ZERO);
    assert!(closed(a, "a") && closed(c, "c"));
}

#[test]
fn what_a_product_remembers_is_there_for_its_next_version() {
    let mut world = World::new(2);
    let trees = ["a", "b"].map(|page| world.tree(&[("page", page)]));
    let products = Products::new(world.slots.clone());
    let data = world.path("data");
    // Every start is one more line, and the page says how many there are.
    let preview = Preview { run: format!("echo x >> $DATA/log; wc -l < $DATA/log | tr -d ' \\n' > page; {SERVER}"), prepare: None };
    let open = |i: usize, data: &std::path::Path| products.open(trees[i], &preview, Some(data), &Stop::default(), |slots| slots.take(&world.store, trees[i], &Stop::default()), |running| running.port).unwrap();
    let old = open(0, &data);
    assert_eq!(get(old), Some("1".into()));
    assert_eq!(open(0, &data), old, "it still runs");
    let new = open(1, &data);
    assert_eq!((closed(old, "1"), get(new)), (true, Some("2".into())), "never two on the same data");
    assert_eq!((get(open(0, &world.path("copy"))), get(new)), (Some("1".into()), Some("2".into())));
}
