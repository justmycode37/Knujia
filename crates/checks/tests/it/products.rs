use super::*;

/// A small web server: answers with what is in the file "page".
const SERVER: &str = "perl -MIO::Socket::INET -e '$s = IO::Socket::INET->new(LocalAddr => q(127.0.0.1), LocalPort => $ENV{PORT}, Listen => 5, ReuseAddr => 1) or die $!; \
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
    assert_eq!((get(port), get(new.port)), (None, Some("new".into())));
}

#[test]
fn a_product_goes_on_when_a_picture_is_taken() {
    let mut world = World::new(1);
    // Stands for Chrome, which takes seconds.
    let prepare = Some("echo 'echo $* > $TMPDIR/picture.png' > ~/browser && chmod +x ~/browser".into());
    let mut product = product(&mut world, "page", &Preview { run: SERVER.into(), prepare }).unwrap();
    let picture = String::from_utf8(product.picture_with(world.path("hub/slots/1/home/browser").to_str().unwrap()).unwrap()).unwrap();
    assert!(picture.ends_with(&format!("http://localhost:{}/\n", product.port)), "{picture}");
    assert!(product.alive());
    assert_eq!(get(product.port), Some("page".into()));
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
    let open = |i: usize| products.open(&world.store, trees[i], &preview, &Stop::default(), |running| running.port).unwrap();
    let (a, b) = (open(0), open(1));
    assert_eq!(open(0), a, "it still runs");
    let c = open(2);
    assert_eq!((get(a), get(b), get(c)), (Some("a".into()), None, Some("c".into())));
    products.close_idle(Duration::from_secs(60));
    assert_eq!(get(a), Some("a".into()));
    products.close_idle(Duration::ZERO);
    assert_eq!((get(a), get(c)), (None, None));
}
