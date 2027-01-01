//! Kiwi, the character of the logo, answers what a person asks on Home. The words come from a model of Google,
//! with a key of that person's.
//!
//! Google gets what was typed in this talk and [`ABOUT`], and nothing else: no name, no project, no code. The talk
//! lies in the page and nowhere here. Kiwi does nothing either: it names a step, and the
//! website draws the button to it (`site/steps.rs`).

use crate::people::People;
use knujia_core::{Error, Result, err};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const GOOGLE: &str = "https://generativelanguage.googleapis.com";
/// The quick one is asked first. When it says nothing for so long since the question, or can't, then the other one is:
/// Google gives each an amount of its own for free, and often one of them has too much to do.
const MODELS: [(&str, Duration); 2] = [("gemini-3.5-flash-lite", Duration::from_secs(6)), ("gemini-helium", Duration::from_secs(20))];
/// Where somebody gets a key.
pub const KEYS: &str = "https://aistudio.google.com/apikey";

/// It makes things up, so these are the facts. Every page in it has a door.
const ABOUT: &str = "You are Kiwi, the red square character of the Knujia logo. You greet people on Knujia's home page and answer their questions. \
Answer in the language of the question, in plain words, in one to four short sentences. No headings and no links: call a page by its name. Be warm and never gushing.

What you know about Knujia:
- It is version control and a home for projects that people make together with their AI agents. Agents start a task, work, and land changes on trunk, the one newest state. Knujia merges them and runs the project's checks first. Nobody needs commits, branches or pull requests.
- People talk to their agents in Claude Code, Codex, Antigravity or T3 Code, and see here what happens.
- Home (/) shows what needs the person, the last 24 hours, what has landed, and their projects.
- Projects (/projects) has all their projects. New project (/new) begins one with its name.
- Explore (/explore), the magnifying glass, finds public projects and people.
- Notifications (/notifications), the bell, has what somebody said to them or answered.
- At the lower end of the bar on the left are a button for light or dark, and Settings (/account), where one also takes the key from Google away that Kiwi answers with.
- Each project has Today (what happens and what landed), Chat (people and agents talk there, @name says who is meant), Team (who is in it) and About (its README, and the link to its rules, where everybody in it can add one in their own words for all agents).
- To make a folder a project, type knujia init in it. It keeps the history from Git. knujia init github.com/owner/project brings one over from GitHub, says first what would happen, and GitHub stays as it is.
- To connect agents, type knujia connect in the project's folder. From then on they use Knujia by themselves, and one tells them what to do as always.
- To invite somebody: on a hub on the internet the page Team of a project has \"Invite a friend\" at the top, which makes a link for one person. A hub on one's own computer is only for oneself.

What you can't do: you see no projects, no code, no chats and no names, and you can't do anything yourself. But you can give the person a button to the right place. For that, end your answer with one of these on a line of its own, exactly so, and say nothing about the line:
[step bring github.com/owner/project] when they want to bring that project over from GitHub, with the address they gave
[step bring] when they want that and gave no address
[step new] when they want to begin a new project
[step agents] when they want to connect their agents
[step invite] when they want to invite somebody
Give at most one, only when they want to do it, and never say that it is done: the button only leads there. \
If something about Knujia isn't among these facts, say that you don't know it. Never invent a page, a button, a command or a number.";

/// So much somebody can type at once, and so many questions are in one talk.
const TYPED: usize = 4_000;
const TURNS: usize = 20;
/// No answer is longer, whatever comes.
const SAID: usize = 20_000;
const SENT: u64 = 1 << 20;
/// When somebody has waited enough for the last word.
const WHOLE: Duration = Duration::from_secs(30);

/// A line to another computer.
pub trait Line: Read + Write + Send {}
impl<T: Read + Write + Send> Line for T {}

/// Opens a line to an address such as [`GOOGLE`]. Reading from it gives up after a moment, so that one can ask again.
pub type Open = fn(&str) -> io::Result<Box<dyn Line>>;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    User,
    Model,
}

/// What was said so far, the oldest first. The last one is the question.
pub type Talk = Vec<(Who, String)>;

pub struct Kiwi {
    home: PathBuf,
    people: Arc<People>,
    google: OnceLock<(String, Open)>,
    /// Who waits for an answer.
    asking: Mutex<HashSet<String>>,
}

impl Kiwi {
    pub(crate) fn new(home: &Path, people: Arc<People>) -> Kiwi {
        Kiwi { home: home.into(), people, google: OnceLock::new(), asking: Mutex::default() }
    }

    /// Until somebody has said how to get to Google, Kiwi only says hello.
    pub fn reach(&self, google: &str, open: Open) {
        _ = self.google.set((google.into(), open));
    }

    pub fn can_answer(&self) -> bool {
        self.google.get().is_some()
    }

    /// The one of whoever has this hub lies where they can put it themselves.
    fn file(&self, who: &str) -> Result<PathBuf> {
        Ok(if self.people.home("")? == who { self.home.join("gemini-key") } else { self.home.join("gemini-keys").join(who) })
    }

    fn key(&self, who: &str) -> Result<Option<String>> {
        let mut key = String::new();
        match std::fs::File::open(self.file(who)?).and_then(|file| file.take(1000).read_to_string(&mut key)) {
            Ok(_) => Ok(Some(key.trim().to_string()).filter(|key| is_key(key))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(err!("internal", "The file with the key can't be read: {}", e.kind()).status(500)),
        }
    }

    pub fn has_key(&self, who: &str) -> bool {
        self.key(who).is_ok_and(|key| key.is_some())
    }

    /// An empty one takes it away.
    pub fn set_key(&self, who: &str, key: &str) -> Result<()> {
        let (file, key) = (self.file(who)?, key.trim());
        if key.is_empty() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        if !is_key(key) {
            return Err(err!("bad_key", "That doesn't look like a key of Google's.").next(format!("Copy it again at {KEYS}, all of it.")));
        }
        if let Some(dir) = file.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let new = file.with_extension("new");
        // One that is left from a crash could have been made for others to read.
        _ = std::fs::remove_file(&new);
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        out.write_all(key.as_bytes())?;
        out.sync_all()?;
        Ok(std::fs::rename(new, file)?)
    }

    /// Gives every piece of the answer to `hear` as it comes, until that says that nobody listens any more.
    pub fn ask(&self, who: &str, talk: &Talk, hear: &mut dyn FnMut(String) -> bool) -> Result<()> {
        let Some((google, open)) = self.google.get() else { return Err(err!("no_kiwi", "Kiwi can't answer on this hub.").status(404)) };
        let body = question(talk)?;
        let Some(key) = self.key(who)? else { return Err(err!("no_key", "Kiwi needs a key of Google's to answer.").status(409).next(format!("Get one at {KEYS}, and paste it on Home."))) };
        if !self.asking.lock().insert(who.into()) {
            return Err(err!("busy", "Kiwi is still on your last question.").status(409).next("Wait until that is answered."));
        }
        let _done = Done(self, who);
        let (begun, mut said, mut models) = (Instant::now(), 0, MODELS.iter().peekable());
        while let Some((model, patience)) = models.next() {
            let until = Cell::new(begun + *patience);
            let mut piece = |words: String| {
                until.set(begun + WHOLE);
                said += words.len();
                said < SAID && hear(words)
            };
            let end = open(google).and_then(|line| converse(line, google, model, &key, &body, &until, &mut piece));
            let trouble = match end {
                Ok(None) if said > 0 => return Ok(()),
                Ok(None) => err!("no_words", "Kiwi has no words for that.").status(422).next("Ask it in another way."),
                Ok(Some(refused)) => refused,
                Err(e) if e.kind() == ErrorKind::TimedOut => err!("slow", "{}", if said > 0 { "Kiwi took too long, and stopped here." } else { "Kiwi didn't find a word in 20 seconds." }).status(504).next("Ask again in a moment."),
                Err(_) => err!("no_network", "{}", if said > 0 { "The line to Google broke off here." } else { "Kiwi can't reach Google." }).status(502).next("See whether this computer is online, then ask again."),
            };
            // Nobody hears two answers, and the key is the same for both.
            if said > 0 || trouble.is("bad_key") || models.peek().is_none() {
                return Err(trouble);
            }
        }
        Ok(())
    }
}

struct Done<'a>(&'a Kiwi, &'a str);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.asking.lock().remove(self.1);
    }
}

/// It becomes a line of a request, so nothing else can be in it.
fn is_key(key: &str) -> bool {
    (20..=300).contains(&key.len()) && key.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn question(talk: &Talk) -> Result<String> {
    let typed = match talk.last() {
        Some((Who::User, typed)) if !typed.trim().is_empty() => typed,
        _ => return Err(err!("bad_input", "There is no question in it.")),
    };
    if typed.chars().count() > TYPED {
        return Err(err!("too_long", "That is too long for Kiwi.").status(413).next("Ask with at most 4,000 letters."));
    }
    // What was said long ago is forgotten, and a talk begins with a question.
    let lately = &talk[talk.len().saturating_sub(2 * TURNS - 1)..];
    let contents: Vec<Value> = lately.iter().skip_while(|(who, _)| *who == Who::Model).map(|(who, text)| {
        let text: String = text.chars().take(TYPED).collect();
        json!({ "role": if *who == Who::User { "user" } else { "model" }, "parts": [{ "text": text }] })
    }).collect();
    Ok(json!({
        "systemInstruction": { "parts": [{ "text": ABOUT }] },
        "contents": contents,
        "generationConfig": { "thinkingConfig": { "thinkingLevel": "minimal" }, "maxOutputTokens": 800 },
    }).to_string())
}

/// Asks, and gives every piece of the answer on. What Google says when it refuses is for nobody's eyes: it can have
/// anything in it.
fn converse(mut line: Box<dyn Line>, google: &str, model: &str, key: &str, body: &str, until: &Cell<Instant>, piece: &mut dyn FnMut(String) -> bool) -> io::Result<Option<Error>> {
    let host = google.split_once("://").map_or(google, |(_, host)| host);
    let request = format!(
        "POST /v1beta/models/{model}:streamGenerateContent?alt=sse HTTP/1.1\r\nhost: {host}\r\nx-goog-api-key: {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    line.write_all(request.as_bytes())?;
    line.flush()?;
    let mut from = BufReader::new(Patient { line, until }.take(SENT));
    let bad = || io::Error::new(ErrorKind::InvalidData, "that is no answer");
    let status: u16 = read_line(&mut from)?.split(' ').nth(1).and_then(|status| status.parse().ok()).ok_or_else(bad)?;
    let mut is_chunked = false;
    loop {
        let header = read_line(&mut from)?.to_ascii_lowercase();
        match header.split_once(':') {
            Some(("transfer-encoding", how)) => is_chunked = how.trim() == "chunked",
            Some(_) => {}
            None if header.is_empty() => break,
            None => return Err(bad()),
        }
    }
    let mut from: Box<dyn BufRead + '_> = if is_chunked { Box::new(BufReader::new(Chunks { from, left: 0, is_over: false })) } else { Box::new(from) };
    if status != 200 {
        let mut said = vec![];
        _ = from.take(10_000).read_to_end(&mut said);
        return Ok(Some(refused(status, &String::from_utf8_lossy(&said))));
    }
    loop {
        let mut line = vec![];
        if from.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let Some(event) = line.strip_prefix(b"data:").and_then(|data| serde_json::from_slice::<Value>(data).ok()) else { continue };
        let parts = event.pointer("/candidates/0/content/parts").and_then(Value::as_array);
        let words: String = parts.into_iter().flatten().filter(|part| part["thought"] != true).filter_map(|part| part["text"].as_str()).collect();
        if !words.is_empty() && !piece(words) {
            return Ok(None);
        }
    }
}

fn refused(status: u16, said: &str) -> Error {
    match status {
        400 | 401 | 403 if status != 400 || said.contains("API_KEY") || said.contains("API key") => err!("bad_key", "Google doesn't take this key.").status(409).next(format!("Take it away, and paste another one from {KEYS}.")),
        429 => err!("used_up", "What this key may ask for free is used up for now.").status(429).next("Ask again in a few minutes, or tomorrow."),
        500.. => err!("too_busy", "Kiwi has too much to do right now.").status(503).next("Ask again in a moment."),
        _ => err!("no_answer", "Google didn't answer that ({status}).").status(502).next("Ask again in a moment."),
    }
}

fn read_line(from: &mut impl BufRead) -> io::Result<String> {
    let mut line = vec![];
    from.take(16_000).read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(String::from_utf8_lossy(&line).trim_end().into())
}

/// Asks the line again until the time is over.
struct Patient<'a> {
    line: Box<dyn Line>,
    until: &'a Cell<Instant>,
}

impl Read for Patient<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if Instant::now() >= self.until.get() {
                return Err(ErrorKind::TimedOut.into());
            }
            match self.line.read(buf) {
                Err(e) if [ErrorKind::WouldBlock, ErrorKind::TimedOut, ErrorKind::Interrupted].contains(&e.kind()) => {}
                // Not everybody says goodbye.
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(0),
                read => return read,
            }
        }
    }
}

/// A body that comes in pieces, each with its length before it.
struct Chunks<R> {
    from: R,
    left: u64,
    is_over: bool,
}

impl<R: BufRead> Read for Chunks<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 && !self.is_over {
            let line = read_line(&mut self.from)?;
            // An empty line ends the piece before.
            if !line.is_empty() {
                self.left = u64::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16).map_err(|_| io::Error::new(ErrorKind::InvalidData, "that is no length"))?;
                self.is_over = self.left == 0;
            }
        }
        let n = (&mut self.from).take(self.left).read(buf)?;
        // It was cut off.
        if n == 0 && self.left > 0 && !buf.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::DOORS;

    #[test]
    fn kiwi_knows_only_pages_that_there_are() {
        let pages: Vec<&str> = ABOUT.split(|c: char| c.is_whitespace() || "(),.\"".contains(c)).filter(|word| word.starts_with('/')).collect();
        assert!(pages.len() > 4, "{pages:?}");
        for page in pages {
            assert!(DOORS.iter().any(|door| door.method == "GET" && door.path == page), "{page}");
        }
    }

    #[test]
    fn a_talk_begins_with_a_question_and_only_its_end_goes_along() {
        let long: Talk = (0..101).map(|n| (if n % 2 == 0 { Who::User } else { Who::Model }, format!("words {n}"))).collect();
        let body: Value = serde_json::from_str(&question(&long).unwrap()).unwrap();
        let contents = body["contents"].as_array().unwrap();
        assert_eq!((contents.len(), &contents[0]["role"], &contents[38]["parts"][0]["text"]), (39, &json!("user"), &json!("words 100")));
        for (talk, code) in [(vec![], "bad_input"), (vec![(Who::Model, "x".into())], "bad_input"), (vec![(Who::User, " \n".into())], "bad_input"), (vec![(Who::User, "ü".repeat(4001))], "too_long")] {
            assert!(question(&talk).unwrap_err().is(code), "{code}");
        }
        assert!(question(&vec![(Who::User, "ü".repeat(4000))]).is_ok());
    }

    /// Whatever comes, in whatever pieces, it ends and never panics.
    #[test]
    fn an_answer_can_be_cut_anywhere() {
        struct Cut(Vec<u8>, usize);
        impl Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.0.len().min(buf.len()).min(self.1);
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        impl Write for Cut {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> { Ok(buf.len()) }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        let event = |words: &str| format!("data: {}\r\n\r\n", json!({ "candidates": [{ "content": { "parts": [{ "text": words }] } }] }));
        let chunks: String = [event("Hel"), event("lo."), "data: {}\n".into(), "data: [[[\n".into()].iter().map(|chunk| format!("{:x}\r\n{chunk}\r\n", chunk.len())).collect();
        let all = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}0\r\n\r\n").into_bytes();
        for end in 0..=all.len() {
            for step in [1, 7, 4096] {
                let (mut heard, until) = (String::new(), Cell::new(Instant::now() + WHOLE));
                let end_of_it = converse(Box::new(Cut(all[..end].to_vec(), step)), "http://x", "model", "key", "{}", &until, &mut |words| { heard += &words; true });
                assert!("Hello.".starts_with(&heard), "{heard}");
                assert!(end < all.len() || heard == "Hello." && matches!(end_of_it, Ok(None)), "{end}");
            }
        }
    }
}
