use knujia_client::{Answer, Client, Shown, Who, local, ports};
use crate::programs;
use knujia_core::commands::{self, Command, Field, Kind, Mark, Missing};
use knujia_core::ids::parse_ref;
use knujia_core::reply::{Reply, render, some};
use knujia_core::{Error, Result, err, fail};
use serde_json::{Map, Value, json};
use std::io::Read;

/// What there is besides the commands of the hub. A person needs none of it: for them it is
/// `knujia` and nothing else. And `mcp` and `hook` are called by programs.
pub const SETUP: &[(&str, &str)] = &[
    ("init", "Make this directory a project, with the history it has in Git. With --yes also connect. knujia init github.com/<owner>/<project> brings one over from there: first it only says what would happen."),
    ("connect", "Tell the agent programs on this computer about Knujia, for this project, and land that."),
    ("disconnect", "Take that out again, and land that."),
    ("open", "Show the website to the person, also that of another hub: knujia open https://<name>. --print gives its address instead."),
    ("guide", "What agents need to know. knujia guide proof: how to show a person what became better."),
    ("invite", "Get a link that lets one other person into this project, on a hub that everybody reaches."),
    ("join", "Take an invitation: knujia join <link> <username>. The project gets a folder here."),
    ("login", "Use the same hub on another computer. It says how."),
    ("logout", "Sign out every other computer and browser of this person, when one is lost."),
    ("serve", "Be the hub. Needed only for one that others reach: --public https://<name> --front <file>."),
    ("restore", "Go back to the last good copy of a project, when its data is damaged."),
    ("stop", "Stop the hub on this computer. It starts again when somebody needs it."),
];

/// What stands behind a command's name.
#[derive(Debug, Default, PartialEq)]
pub struct Line {
    pub args: Map<String, Value>,
    /// `--as`, `--model`: who is asking.
    pub name: Option<String>,
    pub model: Option<String>,
    pub json: bool,
    pub help: bool,
}

/// How many words before the command are options that every command has.
pub fn in_front(words: &[String]) -> usize {
    let mut n = 0;
    while let Some(word) = words.get(n) {
        n += match word.split_once('=').map_or((word.as_str(), false), |(name, _)| (name, true)) {
            ("--as" | "--model", false) => 2,
            ("--as" | "--model", true) | ("--json", false) => 1,
            _ => break,
        };
    }
    n.min(words.len())
}

/// Reads a command line. A bare `-` stands for what `stdin` gives.
pub fn read(command: &Command, words: Vec<String>, stdin: &mut dyn FnMut() -> Result<String>) -> Result<Line> {
    let mut line = Line::default();
    let mut bare = vec![];
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let Some(option) = word.strip_prefix("--") else {
            if word == "-h" {
                line.help = true;
            } else {
                bare.push(word);
            }
            continue;
        };
        if option.is_empty() {
            bare.extend(words.by_ref());
            break;
        }
        let (name, inline) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (option, None),
        };
        let name = name.replace('-', "_");
        let field = command.fields.iter().find(|f| f.name() == name);
        if field.is_none() && matches!(name.as_str(), "json" | "help") {
            *(if name == "json" { &mut line.json } else { &mut line.help }) = true;
            continue;
        }
        if field.is_some_and(|f| matches!(f.kind, Kind::Flag)) {
            line.args.insert(name, inline.unwrap_or_else(|| "true".into()).into());
            continue;
        }
        if field.is_none() && !matches!(name.as_str(), "as" | "model") {
            return Err(unknown_option(command, option));
        }
        // Another option here means that the value was forgotten. One that really begins with
        // dashes can be given with "=".
        let value = inline.or_else(|| words.next_if_value()).ok_or_else(|| err!("bad_input", "--{name} needs a value."))?;
        match field {
            Some(field) => put(&mut line.args, field, value, stdin)?,
            None if name == "as" => line.name = Some(value),
            None => line.model = Some(value),
        }
    }
    if line.help {
        return Ok(line);
    }
    let fields = places(command, &bare);
    if bare.len() > fields.len() {
        let hint = "Put longer texts in quotes.";
        fail!("bad_input", "\"{}\" is one word too many for {}. {hint}", bare[fields.len()], command.name);
    }
    for (field, word) in fields.into_iter().zip(bare) {
        put(&mut line.args, field, word, stdin)?;
    }
    Ok(line)
}

trait NextIfValue {
    fn next_if_value(&mut self) -> Option<String>;
}

impl NextIfValue for std::vec::IntoIter<String> {
    fn next_if_value(&mut self) -> Option<String> {
        if self.as_slice().first()?.starts_with("--") { None } else { self.next() }
    }
}

fn put(args: &mut Map<String, Value>, field: &Field, value: String, stdin: &mut dyn FnMut() -> Result<String>) -> Result<()> {
    let value: Value = if value == "-" { stdin()?.into() } else { value.into() };
    match (args.get_mut(field.name()), &field.kind) {
        (Some(Value::Array(list)), Kind::List(_)) => list.push(value),
        (Some(first), Kind::List(_)) => *first = json!([first.take(), value]),
        _ => _ = args.insert(field.name().into(), value),
    }
    Ok(())
}

/// Which fields words without a name are for: those the command can't do without, then the first
/// ones, in the order of the table. So `say "text"` and `say ann "text"` both mean what they say.
fn places(command: &Command, words: &[String]) -> Vec<&'static Field> {
    // T4 is the task to change, anything else is the title of a new one.
    let title = command.fields.iter().position(|f| f.name() == "title");
    if let (Some(word), Some(title)) = (words.first(), title)
        && parse_ref(word).is_none()
    {
        return command.fields[title..].iter().take(words.len()).collect();
    }
    let needed = command.fields.iter().filter(|f| f.missing == Missing::Fails).count();
    let mut free = words.len().saturating_sub(needed);
    command.fields.iter().filter(|f| f.missing == Missing::Fails || { let take = free > 0; free = free.saturating_sub(1); take }).take(words.len()).collect()
}

fn unknown_option(command: &Command, option: &str) -> Error {
    let known: Vec<String> = command.fields.iter().map(|f| format!("--{}", f.name())).collect();
    let known = if known.is_empty() { "It has none.".into() } else { format!("Options: {}.", some(known, 99)) };
    err!("bad_input", "{} has no option --{}. {known}", command.name, option.split('=').next().unwrap_or(option))
}

/// A command, and where the agent works.
pub fn call(client: &Client, command: &str, args: Value) -> Result<(Answer, Vec<Shown>)> {
    let mut answer = client.call(command, args)?;
    let shown = if command == "show" { client.lay_out(&mut answer.reply)? } else { vec![] };
    if ["start", "recall"].contains(&command) && client.agent().is_some() {
        answer.reply.put("work_in", client.dir());
        // Whatever goes wrong with that, the task has begun.
        let ports = ports::of(client.dir()).ok().flatten();
        answer.reply.put("ports", ports.map(|port| format!("{port} to {} are yours alone on this computer. Start servers there, such as with PORT={port}.", port + ports::EACH - 1)));
    }
    Ok((answer, shown))
}

/// Runs one of the commands from the table.
pub fn run(command: &'static Command, words: Vec<String>) -> Result<()> {
    let json = words.iter().any(|w| w == "--json");
    let mut stdin = || {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        Ok(text)
    };
    let done = read(command, words, &mut stdin).and_then(|line| {
        if line.help {
            say(&help_for(command));
            return Ok(());
        }
        // What is wrong with the input shows without a hub.
        let args = Kind::Fields(command.fields).clean(line.args.into(), "")?;
        let who = Who { name: line.name, model: line.model, ..programs::from_environment() };
        let who = if command.is(Mark::Person) { Who::default() } else { who };
        let client = Client::here(&std::env::current_dir()?, who)?;
        let (answer, _) = call(&client, command.name, args)?;
        let has_news = answer.reply.get("news").is_some();
        let reply = to_type(answer.reply.into());
        if arrives(&if json { serde_json::to_string_pretty(&reply)? } else { render(&reply) }) && has_news {
            client.handed_over(&answer.id);
        }
        Ok(())
    });
    match done {
        Err(error) if json => {
            say(&serde_json::to_string_pretty(&json!({ "error": error.to_json() }))?);
            std::process::exit(1)
        }
        done => done,
    }
}

/// Prints, and doesn't mind if the reader has left, as `head` does.
pub fn say(text: &str) {
    _ = arrives(text);
}

/// Prints, and says whether all of it got out. News in what didn't has to come again.
pub fn arrives(text: &str) -> bool {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{text}").and_then(|()| out.flush()).is_ok()
}

/// Prints what one of the commands in [`SETUP`] says.
pub fn reply(reply: Reply) {
    say(&render(&to_type(reply.into())));
}

/// What is next can be typed as it stands there, also in a shell that doesn't know our name.
fn to_type(reply: Value) -> Value {
    each_next(reply, typed)
}

fn each_next(mut reply: Value, change: impl Fn(&str) -> String) -> Value {
    let next = reply.get_mut("next").and_then(Value::as_array_mut);
    next.into_iter().flatten().for_each(|line| *line = change(line.as_str().unwrap_or_default()).into());
    reply
}

/// The same for one line.
pub fn typed(text: &str) -> String {
    let me = local::typed();
    if me == "knujia" { text.into() } else { with_our_place(text, &me) }
}

fn with_our_place(text: &str, me: &str) -> String {
    let mut parts = text.split("knujia ").peekable();
    let mut whole = String::with_capacity(text.len() + 100);
    while let Some(part) = parts.next() {
        whole += part;
        let Some(rest) = parts.peek() else { break };
        let word = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
        let is_call = rest.starts_with("--") || SETUP.iter().any(|(name, _)| *name == word) || commands::visible().any(|command| command.name == word);
        // Behind a slash it has its place already.
        whole += if is_call && !part.ends_with(|c: char| !c.is_whitespace() && c != '(') { me } else { "knujia" };
        whole += " ";
    }
    whole
}

/// An error as text: what happened first. Its code is for programs, which take JSON.
pub fn render_error(error: &Error) -> String {
    let Value::Object(mut fields) = error.to_json() else { return error.to_string() };
    let message = fields.shift_remove("message").unwrap_or_default();
    fields.shift_remove("code");
    let mut all = Map::from_iter([("error".to_string(), message)]);
    all.extend(fields);
    render(&to_type(all.into()))
}

pub fn help() -> String {
    let (rare, words): (Vec<_>, Vec<_>) = commands::visible().partition(|c| c.is(Mark::Person));
    let rare: Vec<String> = rare.iter().map(|c| c.name).chain(SETUP.iter().map(|(name, _)| *name)).map(String::from).collect();
    let words: Vec<String> = words.iter().map(|c| format!("  {:<8} {}", c.name, first_sentence(c.about))).collect();
    format!(
        "Knujia: version control and a place to work together, for agents.\n\n\
         For people it is knujia, and nothing behind it: it makes this folder a project, or shows the project in the browser.\n\n\
         For agents:\n{}\n\n\
         For scripts, and for rare days: {}.\n\n\
         knujia help land: what it does, and its options. --json: replies as JSON. --as ann: which agent you are.",
        words.join("\n"),
        rare.join(", ")
    )
}

fn first_sentence(text: &str) -> &str {
    text.split_once(". ").map_or(text, |(first, _)| first).trim_end_matches('.')
}

pub fn help_for(command: &Command) -> String {
    let needed: Vec<String> = command.fields.iter().filter(|f| f.missing == Missing::Fails).map(|f| format!(" <{}>", f.name())).collect();
    let mut out = vec![format!("knujia {}{}", command.name, needed.concat()), String::new(), command.about.to_string()];
    if !command.fields.is_empty() {
        out.push(String::new());
    }
    for field in command.fields {
        let more = match &field.kind {
            Kind::Word(words) => format!(" One of: {}.", words.join(", ")),
            Kind::List(Kind::Fields(fields)) => format!(" As JSON: {}", example(fields)),
            Kind::Object | Kind::Fields(_) => " As JSON.".into(),
            Kind::List(_) => " Can be repeated.".into(),
            _ => String::new(),
        };
        out.push(format!("  --{:<10} {}", field.name(), format!("{}{more}", field.about).trim_start()).trim_end().to_string());
    }
    out.join("\n")
}

/// What a list of such objects looks like.
fn example(fields: &[Field]) -> String {
    let (needed, free): (Vec<_>, Vec<_>) = fields.iter().partition(|f| f.missing == Missing::Fails);
    let names: Vec<String> = needed.iter().chain(&free).map(|f| match f.kind {
        Kind::Flag => format!("\"{}\": true", f.name()),
        Kind::List(_) => format!("\"{}\": [\"…\"]", f.name()),
        _ => format!("\"{}\": \"…\"", f.name()),
    }).collect();
    let needed: Vec<_> = needed.iter().map(|f| f.name()).collect();
    format!("[{{{}}}, …]. Each needs only {}.", names.join(", "), some(&needed, 9))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_to_type_has_its_place_and_nothing_else_has() {
        for (text, expected) in [
            ("knujia init --hub x brings it. Then type knujia again.", "~/k init --hub x brings it. Then type knujia again."),
            ("In it, (knujia --as a start S1), or ~/.knujia/bin/knujia show.", "In it, (~/k --as a start S1), or ~/.knujia/bin/knujia show."),
            ("What knujia is: knujia ", "What knujia is: knujia "),
        ] {
            assert_eq!(with_our_place(text, "~/k"), expected);
        }
        // A reply that says nothing about it stays as it is.
        for (reply, expected) in [(json!({ "saved": 1 }), json!({ "saved": 1 })), (json!({ "next": ["a"] }), json!({ "next": ["a!"] }))] {
            assert_eq!(each_next(reply, |line| format!("{line}!")), expected);
        }
    }

    fn parse(line: &[&str]) -> Result<Value> {
        let command = commands::find(line[0]).unwrap();
        let read = read(command, line[1..].iter().map(|w| w.to_string()).collect(), &mut || Ok("from stdin".into()))?;
        Ok(read.args.into())
    }

    #[test]
    fn words_without_a_name_go_where_they_belong() {
        for (line, args) in [
            (&["land", "a line", "--why", "b"][..], json!({ "summary": "a line", "why": "b" })),
            (&["land", "a", "b"], json!({ "summary": "a", "why": "b" })),
            (&["say", "hello"], json!({ "text": "hello" })),
            (&["say", "ann", "hello"], json!({ "to": "ann", "text": "hello" })),
            (&["start", "T4"], json!({ "what": "T4" })),
            (&["task", "Fix it"], json!({ "title": "Fix it" })),
            (&["task", "t4", "--state", "done"], json!({ "task": "t4", "state": "done" })),
            (&["review", "approve", "fine"], json!({ "verdict": "approve", "text": "fine" })),
            (&["review", "changes", "S5", "it fails"], json!({ "verdict": "changes", "what": "S5", "text": "it fails" })),
            (&["undo", "K3"], json!({ "what": "K3" })),
            (&["undo", "S5", "not yet"], json!({ "what": "S5", "why": "not yet" })),
            (&["show"], json!({})),
        ] {
            let got = parse(line).unwrap();
            assert_eq!(got.as_object().unwrap().len(), args.as_object().unwrap().len(), "{line:?}: {got}");
            for (key, value) in args.as_object().unwrap() {
                assert_eq!(&got[key], value, "{line:?}");
            }
        }
    }

    #[test]
    fn options_say_what_they_mean() {
        // A flag doesn't swallow the next word, a list can be repeated.
        assert_eq!(parse(&["land", "--more", "a", "--why=--b", "--proof", "1", "--proof", "2"]).unwrap(), json!({ "more": "true", "why": "--b", "proof": ["1", "2"], "summary": "a" }));
        assert_eq!(parse(&["land", "-", "--ruled-out", "x"]).unwrap(), json!({ "ruled_out": "x", "summary": "from stdin" }));
        assert_eq!(parse(&["say", "--", "--not an option"]).unwrap(), json!({ "text": "--not an option" }));
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |line: &[&str]| parse(line).unwrap_err().message.clone();
        assert_eq!(error(&["land", "a", "--why", "--more"]), "--why needs a value.");
        assert_eq!(error(&["undo", "K1", "--form=x"]), "undo has no option --form. Options: --what, --why, --at.");
        assert_eq!(error(&["undo", "a", "b", "c", "d"]), "\"d\" is one word too many for undo. Put longer texts in quotes.");
    }
}
