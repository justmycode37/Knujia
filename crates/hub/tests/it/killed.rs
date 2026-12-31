//! The hub is killed in the middle of its work, again and again. Whatever it said it has, it has,
//! and a call that is made again after that counts once.

use super::server::{Answer, Running, receive, request, soon};
use knujia_core::Hash;
use knujia_core::objects::Source;
use knujia_core::wire::pack;
use knujia_hub::server::{Server, With};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOME: &str = "KNUJIA_TEST_HUB";

/// Not a test, but the hub that gets killed.
#[test]
#[ignore = "the other test runs it"]
fn hub() {
    let Some(home) = std::env::var_os(HOME) else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = Arc::new(Server::open(home.as_ref()).unwrap());
    println!("\nat {}", listener.local_addr().unwrap());
    server.run(vec![listener], With::default()).unwrap();
}

/// Killed when dropped.
struct Victim(Child, SocketAddr);

impl Victim {
    fn new(home: &std::path::Path) -> Victim {
        let log = home.join("log");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "it::killed::hub", "--ignored", "--nocapture"]).env(HOME, home).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(std::fs::File::create(&log).unwrap());
        let mut child = command.spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let at = out.lines().map_while(Result::ok).find_map(|line| line.strip_prefix("at ")?.parse().ok()).unwrap_or_else(|| panic!("the hub doesn't start: {}", std::fs::read_to_string(&log).unwrap()));
        Victim(child, at)
    }
}

impl Drop for Victim {
    fn drop(&mut self) {
        // That is SIGKILL: it doesn't notice.
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

#[test]
fn a_hub_that_is_killed_loses_nothing_and_does_nothing_twice() {
    let hub = Running::new();
    let tokens = ["ann", "ben", "cat", "dan"].map(|name| hub.agent(name));
    let home = hub.stop();
    let victim = Victim::new(home.path());
    let at = Mutex::new(victim.1);
    let (done, answers) = (AtomicBool::new(false), AtomicUsize::new(0));
    // The same call until there is an answer, whichever hub gives it.
    let ask = |path: &str, token: &str, id: &str, body: &[u8]| -> Answer {
        let all = request("POST", &format!("/api/p/p/{path}"), &format!("host: x\r\nauthorization: Bearer {token}\r\nx-knujia-call: {id}\r\n"), body);
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(300) {
            let to = *at.lock().unwrap();
            let answer = TcpStream::connect(to).ok().and_then(|mut stream| {
                stream.set_read_timeout(Some(Duration::from_secs(300))).ok()?;
                stream.write_all(&all).ok()?;
                receive(&mut BufReader::new(stream))
            });
            if let Some(answer) = answer {
                answers.fetch_add(1, Ordering::Relaxed);
                assert_eq!(answer.status, 200, "{}", String::from_utf8_lossy(&answer.body));
                return answer;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no hub answers");
    };
    let made: usize = std::thread::scope(|threads| {
        let (done, ask) = (&done, &ask);
        let work = tokens.each_ref().map(|token| {
            threads.spawn(move || {
                let mut n = 0;
                while !done.load(Ordering::Relaxed) {
                    let title = format!("{} {n}", &token[token.len() - 8..]);
                    let content: Arc<[u8]> = title.repeat(50).into_bytes().into();
                    ask("blobs", token, "", &pack(&json!({}), &[(Hash::of(&content), content)]).unwrap());
                    ask("task", token, &title, json!({ "args": { "title": title } }).to_string().as_bytes());
                    n += 1;
                }
                n
            })
        });
        let mut victim = Some(victim);
        for round in 0..8u64 {
            // Another moment every time, and the same ones in every run.
            let before = answers.load(Ordering::Relaxed);
            soon("some answers", || answers.load(Ordering::Relaxed) > before + 4);
            std::thread::sleep(Duration::from_micros(round * 3700 % 9000));
            drop(victim.take());
            let next = Victim::new(home.path());
            *at.lock().unwrap() = next.1;
            victim = Some(next);
        }
        done.store(true, Ordering::Relaxed);
        work.into_iter().map(|w| w.join().unwrap()).sum()
    });
    let hub = Running::at(home, With::default());
    let project = hub.project();
    let titles = project.read(|view| view.column::<String>("SELECT title FROM tasks ORDER BY title", ())).unwrap();
    assert!(titles.windows(2).all(|two| two[0] != two[1]), "something was done twice");
    assert_eq!(titles.len(), made);
    for title in &titles {
        project.read(|view| view.blob(Hash::of(title.repeat(50).as_bytes()))).unwrap();
    }
    assert_eq!(project.problems(&|| false).unwrap(), Vec::<String>::new());
    project.sweep(Duration::ZERO, &|| false).unwrap();
}
