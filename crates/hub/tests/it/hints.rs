//! Agents do what they read, so every call that the hub or the program tells them has to be one that
//! works. There is one way to write it, which the command line takes as it is, and in which whoever
//! has the commands as tools sees the names of the fields: `show S5 --path src/a.rs`. What has to be
//! filled in stands in `<…>`.
//!
//! What every answer in every test passes through asks here, also in crates/knujia.

use knujia_core::commands::{Call, Command, Field, Kind, Missing, for_agents};
use knujia_core::ids::parse_ref;
use serde_json::{Map, Value, json};

/// Everything that is said in an answer.
pub fn check(answer: &Value) {
    match answer {
        Value::String(text) => check_text(text),
        Value::Array(all) => all.iter().for_each(check),
        Value::Object(all) => all.values().for_each(check),
        _ => {}
    }
}

pub fn check_text(text: &str) {
    if let Err(wrong) = calls(text) {
        panic!("An agent is told a call that doesn't work: {wrong}\nin: {text}");
    }
}

/// The calls in a text, or what is wrong with one of them. What the reader has to know stays as it
/// is: `<path>`.
pub fn calls(text: &str) -> Result<Vec<(&'static str, Map<String, Value>)>, String> {
    let mut calls = vec![];
    let text = without_code(text);
    let words = words(&text);
    let is_field = |name: &str| for_agents().flat_map(|c| c.fields).any(|f| f.name() == name);
    for (i, (word, _)) in words.iter().enumerate() {
        if let Some((name, _)) = word.split_once('=')
            && is_field(name.trim_start_matches('('))
        {
            return Err(format!("{word} is --{}", word.replacen('=', " ", 1)));
        }
        let Some(command) = for_agents().find(|c| c.name == word.trim_start_matches(['(', '"'])) else { continue };
        let next = words.get(i + 1).map_or("", |(word, _)| word);
        if next == "with" && words.get(i + 2).is_some_and(|(name, _)| is_field(name)) {
            return Err(format!("{} with {} is an option", command.name, words[i + 2].0));
        }
        let before = i.checked_sub(1).map(|before| &words[before]);
        let args = if words[i].1.is_some() { Map::new() } else { call(command, &words[i + 1..], before.is_some_and(|(_, end)| *end == Some(':')))? };
        // A command's name without anything that looks like a value is only a word.
        if !args.is_empty() || before.is_some_and(|(word, _)| word.eq_ignore_ascii_case("call")) {
            calls.push((command.name, args));
        }
    }
    Ok(calls)
}

/// Reads a call as far as it goes. If it surely is one, any word can be a path.
fn call(command: &Command, mut words: &[(String, Option<char>)], is_sure: bool) -> Result<Map<String, Value>, String> {
    let (mut args, mut said) = (Map::new(), Map::new());
    let bare = match command.name {
        "start" | "show" | "undo" => Some("what"),
        "task" => Some("task"),
        _ => None,
    };
    if let (Some(name), Some((word, ends))) = (bare, words.first())
        && (parse_ref(word.split("..").next().unwrap_or_default()).is_some() || word.starts_with('<') || name == "what" && (is_sure && !word.starts_with("--") || word.contains(['/', ':'])))
    {
        args.insert(name.into(), value(field(command, name)?, word));
        said.insert(name.into(), word.trim_matches('"').into());
        words = if ends.is_some() { &[] } else { &words[1..] };
    }
    while let Some((option, ends)) = words.first()
        && let Some(name) = option.strip_prefix("--")
    {
        let field = field(command, name)?;
        words = if ends.is_some() { &[] } else { &words[1..] };
        if matches!(field.kind, Kind::Flag) {
            args.insert(name.into(), true.into());
            said.insert(name.into(), true.into());
            continue;
        }
        // "--options, and go on" only names it.
        let Some((word, ends)) = words.first() else { continue };
        args.insert(name.into(), value(field, word));
        said.insert(name.into(), word.trim_matches('"').into());
        words = if ends.is_some() { &[] } else { &words[1..] };
    }
    if args.is_empty() {
        return Ok(said);
    }
    // What a call can't do without, and nobody has said here.
    for field in command.fields.iter().filter(|f| f.missing == Missing::Fails) {
        args.entry(field.name()).or_insert_with(|| value(field, "<>"));
    }
    Call::read(command.name, args.into()).map(|_| said).map_err(|e| format!("{}: {}", command.name, e.message))
}

fn field(command: &Command, name: &str) -> Result<&'static Field, String> {
    command.fields.iter().find(|f| f.name() == name).ok_or_else(|| format!("{} has no --{name}", command.name))
}

/// A value, or something that fits where it has to be filled in.
fn value(field: &Field, word: &str) -> Value {
    match (&field.kind, field.name()) {
        _ if !word.starts_with('<') => word.trim_matches('"').into(),
        (Kind::Word(words), _) => words[0].into(),
        (Kind::List(Kind::Fields(_)), _) => json!([{ "title": "x" }]),
        (_, "task") => "T1".into(),
        (_, "asked_in") => "M1".into(),
        _ => "x".into(),
    }
}

/// Words, and what ends a sentence or a part of one behind each. What stands in quotes or in `<…>` is one.
fn words(text: &str) -> Vec<(String, Option<char>)> {
    let mut words: Vec<(String, Option<char>)> = vec![];
    let mut closes = None;
    for (part, last) in text.lines().flat_map(|line| line.split(' ').map(|part| (part, false)).chain([("", true)])) {
        if last {
            closes = None;
            words.last_mut().into_iter().for_each(|word| word.1 = word.1.or(Some('\n')));
            continue;
        }
        match (&closes, words.last_mut()) {
            (Some(_), Some(word)) => word.0 += &format!(" {part}"),
            _ => {
                closes = part.chars().next().and_then(|c| match c { '<' => Some('>'), '"' => Some('"'), _ => None });
                words.push((part.into(), None));
            }
        }
        let word = words.last_mut().unwrap();
        if closes.is_none_or(|c| word.0.len() > 1 && word.0[1..].contains(c)) {
            closes = None;
            let bare = word.0.trim_end_matches([',', ';', ')', ':']);
            let bare = if bare.ends_with("..") { bare } else { bare.trim_end_matches('.') };
            *word = (bare.into(), word.0[bare.len()..].chars().next());
        }
    }
    words
}

/// What stands in a fence or between backticks is somebody else's.
fn without_code(text: &str) -> String {
    let mut out = String::new();
    let mut fence = None;
    for line in text.lines() {
        let ticks = line.len() - line.trim_start_matches('`').len();
        match fence {
            Some(n) if ticks >= n => fence = None,
            Some(_) => {}
            None if ticks >= 3 => fence = Some(ticks),
            None => out += &(line.split('`').step_by(2).collect::<Vec<_>>().join("…") + "\n"),
        }
    }
    out
}

#[test]
fn a_call_that_does_not_work_is_found() {
    for good in [
        "show S5 --path src/a.rs:100-", "40 more: show C1..", "Tell them: say --to T5.", "Close it: task T4 --state done --note <why not>. Or go on.", "Call start for the next thing.", "The review of S5 is done.",
        "undo <change>. show <name> says which.", "land --more", "say --to M7, in plain words.", "Work you don't do is a task.", "```\nsay to=x\n```", "ask them: say --to person --options, and go on.", "task --tasks <the parts>, each alone",
    ] {
        assert!(calls(good).is_ok(), "{good}: {:?}", calls(good));
    }
    for bad in ["say with to=T5", "show S5 path=src/a.rs", "See it with show S5 --file a.rs.", "Close it with task T4 --state finished.", "task with tasks", "task --asked_in T7.", "land --reason <why>", "undo with what=C12"] {
        assert!(calls(bad).is_err(), "{bad}");
    }
}

/// What the commands say about themselves.
#[test]
fn the_commands_are_described_with_calls_that_work() {
    for command in for_agents() {
        check_text(command.about);
        command.fields.iter().for_each(|field| check_text(field.about));
    }
}
