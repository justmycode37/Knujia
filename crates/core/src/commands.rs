//! What every command is for and what it takes. The hub, the command line, the MCP server and the
//! tests all read this one table, so they can't disagree.

use crate::ids::*;
use crate::reply::some;
use crate::{Error, Result, err, words};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug)]
pub struct Command {
    pub name: &'static str,
    /// What an agent is told about it.
    pub about: &'static str,
    pub fields: &'static [Field],
    pub marks: &'static [Mark],
}

#[derive(Debug)]
pub struct Field {
    /// As in Rust, so it may start with "r#".
    raw_name: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub missing: Missing,
}

/// What it means if a field isn't given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The command can't do without it.
    Fails,
    /// An empty list, or no.
    Empty,
    /// The command decides.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Changes nothing, so an agent may run several at once.
    Reads,
    /// Works on the agent's directory: the client sends its edits along and puts in place what comes back.
    Desk,
    /// Only for people. Agents must not loosen the rules they are checked against.
    Person,
    /// Only for the client itself. Nobody else sees it.
    Internal,
}

#[derive(Debug)]
pub enum Kind {
    Text,
    Number,
    Flag,
    /// One of these words.
    Word(&'static [&'static str]),
    List(&'static Kind),
    /// An object with these fields.
    Fields(&'static [Field]),
    /// Any object. The command itself checks it.
    Object,
}

/// A type that a field can have.
pub trait Input {
    const KIND: Kind;
    const MISSING: Missing = Missing::Fails;
}

macro_rules! inputs {
    ($($type:ty => $kind:expr,)*) => { $(impl Input for $type { const KIND: Kind = $kind; })* };
}
inputs! {
    String => Kind::Text,
    TaskId => Kind::Text,
    SubmissionId => Kind::Text,
    ChangeId => Kind::Text,
    MessageId => Kind::Text,
    NoteId => Kind::Text,
    PromiseId => Kind::Text,
    CheckpointId => Kind::Text,
    u32 => Kind::Number,
    TaskWord => Kind::Word(TaskWord::WORDS),
    Verdict => Kind::Word(Verdict::WORDS),
    Moment => Kind::Word(Moment::WORDS),
    Map<String, Value> => Kind::Object,
}

impl Input for bool {
    const KIND: Kind = Kind::Flag;
    const MISSING: Missing = Missing::Empty;
}

impl<T: Input> Input for Option<T> {
    const KIND: Kind = T::KIND;
    const MISSING: Missing = Missing::Unknown;
}

impl<T: Input> Input for Vec<T> {
    const KIND: Kind = Kind::List(&T::KIND);
    const MISSING: Missing = Missing::Empty;
}

words! {
    /// What an agent can turn a task into. Everything else happens by itself.
    pub enum TaskWord { Open = "open", Done = "done", Cancelled = "cancelled" }
}
words! {
    /// When a hook runs: before an agent edits something, after it did anything, and when it is
    /// about to stop.
    pub enum Moment { Before = "before", After = "after", End = "end" }
}
words! {
    pub enum Verdict { Approve = "approve", Changes = "changes" }
}

/// Defines structs together with their fields as data. The comments are what agents get to read.
macro_rules! object {
    ($(#[doc = $about:literal])* $name:ident { $($(#[doc = $field_about:literal])* $field:ident: $type:ty,)* }) => {
        $(#[doc = $about])*
        #[derive(Clone, Debug, Serialize, Deserialize)]
        pub struct $name { $($(#[doc = $field_about])* pub $field: $type,)* }

        impl Input for $name {
            const KIND: Kind = Kind::Fields(&[$(Field {
                raw_name: stringify!($field),
                about: concat!($($field_about),*).trim_ascii_start(),
                kind: <$type as Input>::KIND,
                missing: <$type as Input>::MISSING,
            }),*]);
        }
    };
}

macro_rules! commands {
    ($($(#[doc = $about:literal])+ $command:ident $([$($mark:ident)+])? $args:ident { $($fields:tt)* })*) => {
        $(
            object! { $(#[doc = $about])+ $args { $($fields)* } }

            impl Args for $args {
                const COMMAND: &'static Command = &Command {
                    name: stringify!($command),
                    about: concat!($($about),+).trim_ascii_start(),
                    fields: match <$args as Input>::KIND { Kind::Fields(fields) => fields, _ => &[] },
                    marks: &[$($(Mark::$mark),+)?],
                };
            }
        )*

        pub static COMMANDS: &[&Command] = &[$($args::COMMAND),*];

        /// A command with everything it was given.
        #[derive(Clone, Debug)]
        pub enum Call { $($args($args)),* }

        impl Call {
            pub fn read(name: &str, args: Value) -> Result<Call> {
                match name {
                    $(stringify!($command) => read(args).map(Call::$args),)*
                    _ => Err(unknown(name)),
                }
            }

            pub fn command(&self) -> &'static Command {
                match self { $(Call::$args(_) => $args::COMMAND),* }
            }
        }
    };
}

object! {
    /// One of several tasks that are added together.
    NewTask {
        /// Names the task for the needs of others in the same call.
        key: Option<String>,
        /// What to do, in a few words.
        title: String,
        /// Context, constraints, the files it is about, and how to tell that it is done.
        spec: Option<String>,
        /// Higher comes first. The default is 1.
        priority: Option<u32>,
        /// Tasks that must land first: ids, or keys from the same call.
        needs: Vec<String>,
    }
}

commands! {
    /// Get the best next thing to do, and a directory that is ready for it: your own unfinished
    /// work, a question for you, a review that others wait for, or an open task. With title you
    /// begin something new. Also call it when you have lost track: it tells you where you were.
    start [Desk] Start {
        /// Take a certain one: a task such as T4, or a submission to review, such as S5.
        take: Option<String>,
        /// Begin something that has no task yet.
        title: Option<String>,
        /// With title: what others should know about it.
        spec: Option<String>,
        /// Wait up to this many seconds if there is nothing to do. 50 is safe, the most is 240.
        wait_s: Option<u32>,
    }

    /// Say where you are and what you change next, naming files, functions and signatures. Whoever
    /// works near that hears it, and you hear whether you collide with them. You also get the newest
    /// trunk, and a point to go back to. Your files are safe without it.
    save [Desk] Save {
        /// If you stop, the next agent goes on from this.
        note: Option<String>,
        /// Bring in the newest trunk even where it collides with your edits. Both versions are
        /// written into the files, with the reasons in the reply.
        merge: bool,
    }

    /// Finish: put your work on trunk. The hub merges it with everything that landed, runs the
    /// checks, gets a review if the project wants one, and closes the task. Don't wait for it: call
    /// start for the next thing, you will hear how it went. If it collides you get both versions
    /// with their reasons: settle them and land again.
    land [Desk] Land {
        /// What changed, in one line, for the next agent.
        summary: String,
        /// The reason. Whoever merges with this later gets to read it.
        why: String,
        /// What you tried or ruled out, and why. Saves others from repeating it.
        ruled_out: Option<String>,
        /// What the person will notice, in their words and without any of ours: "Search finds
        /// everything at once". Leave out if they won't notice anything.
        people: Option<String>,
        /// What shows it: the path of a picture, a clip or a small page to touch (see "knujia guide
        /// proof"), or a number. With an arrow, before and after: "old.png -> new.png", "1.4 s -> 2 ms".
        proof: Vec<String>,
        /// This is a step, and the task stays yours.
        more: bool,
    }

    /// Take something back: your directory to an earlier save, a change out of trunk (what came
    /// after it stays), or a promise. An undo can be undone.
    undo [Desk] Undo {
        /// K12, C12 or P3. The default is your last save.
        what: Option<String>,
        /// What was wrong with it. Whoever comes after gets to read it.
        why: Option<String>,
    }

    /// Send a message. It arrives with whatever the reader does next, so go on working. Be concrete:
    /// name files, functions and signatures. They can look at your work with show.
    say Say {
        /// An agent, a task (everyone in it), a path (whoever works there), "person" or "all".
        to: Option<String>,
        /// To a person: short and in plain words, without code, files or ids.
        text: String,
        /// The message you answer, such as M7.
        reply_to: Option<MessageId>,
        /// For a question: the answers to choose from, first the one you will go with if nobody
        /// answers. What follows from it goes behind a colon: "Only here: nothing leaves your Mac".
        options: Vec<String>,
        /// Only if you can't go on without the answer: wait up to this many seconds. 50 is safe, the most is 240.
        wait_s: Option<u32>,
    }

    /// Commit to an interface before you have written it, so others can build on it now. The hub
    /// makes sure that you keep it, and tells whoever relies on it if you change your mind.
    promise Promise {
        /// The file it will be in.
        path: String,
        /// The exact code others can rely on, such as a function signature.
        code: String,
        /// What the code doesn't say: units, errors, edge cases.
        note: Option<String>,
        /// A promise of yours that this one changes, such as P3.
        replaces: Option<PromiseId>,
    }

    /// Add a task or change one. Split work so that agents can work side by side: in different
    /// files, or with a promise between them. A task closes by itself when its work lands.
    task [Desk] Task {
        /// The one to change, such as T4. Leave out to add one.
        task: Option<TaskId>,
        /// What to do, in a few words.
        title: Option<String>,
        /// Context, constraints, the files it is about, and how to tell that it is done.
        spec: Option<String>,
        /// Higher comes first. The default is 1.
        priority: Option<u32>,
        /// Tasks that must land first. Only if a promise isn't enough.
        needs: Option<Vec<String>>,
        /// "open" also gives back the one you are on, "done" closes it without code.
        state: Option<TaskWord>,
        /// The result, or the reason.
        note: Option<String>,
        /// The person's message this comes from, such as M7. It becomes a goal, in their words.
        asked_in: Option<MessageId>,
        /// Add several at once. With task they are its parts: it waits, and comes back when all of
        /// them are done.
        tasks: Vec<NewTask>,
    }

    /// Give your verdict on the submission you are on. Your directory holds its result: run it, try
    /// to break it. Don't describe a small fix, make it: your edits go along, and land with an
    /// approval.
    review [Desk] Review {
        verdict: Verdict,
        /// What you tried, and what breaks when.
        text: String,
        /// Another submission than the one you are on, such as S5.
        submission: Option<SubmissionId>,
    }

    /// Look anything up. Nothing: the project at a glance. "me": your edits. An agent: what it does
    /// and its edits. A function, or lines such as src/a.rs:40-60: the code, why it is that way, who
    /// uses it, who is changing it. A path: what is known about it. T4, C6, C3..C9, S5, M7, N8, P9.
    /// Any other words: search.
    show [Reads Desk] Show {
        what: Option<String>,
        /// See a path or function as it is somewhere else: an agent, S5, C6, "trunk".
        at: Option<String>,
        /// Only this file or directory.
        path: Option<String>,
    }

    /// Write down what the next agent should know and can't see in the code: a decision, a trap, a
    /// convention. Whoever starts work there gets it.
    note Note {
        /// The point in the first line, then the reason.
        text: String,
        /// Where it applies: files, directories. Leave out for the whole project.
        paths: Vec<String>,
        /// For a decision the person should know about: the same in their words, with what you ruled
        /// out. They can overrule it.
        people: Option<String>,
        /// A note this one corrects, such as N3.
        replaces: Option<NoteId>,
    }

    /// See or change the project's rules: checks, approvals, reviewers, blind_reviews, keep_both,
    /// parallel_checks, agent_timeout_min, max_file_mb, preview, mirror.
    policy [Person] Policy {
        /// Settings to change.
        set: Option<Map<String, Value>>,
    }

    /// Bring an agent into the team. The hub starts it on this computer, with the account of whoever
    /// is signed in to that program.
    bring_in [Person] BringIn {
        /// The program and, if you like, its model: "claude", "codex gpt-6.3-astra", "gemini".
        agent: String,
        /// What it should do. The default is the best next thing.
        task: Option<String>,
    }

    /// Stop an agent that the hub started. Its work is saved, and its task goes back to the team.
    send_home [Person] SendHome {
        agent: String,
    }

    /// Run the project's product and get its address.
    preview [Person] Preview {
        /// As an agent has it, or as it was: a name, S5, C6. The default is now.
        at: Option<String>,
    }

    /// Saves a directory on its own while its agent works, and says nothing, unless a hook asks. A
    /// person's directory without edits moves to the newest trunk.
    keep [Internal Desk] Keep {
        /// Set by a hook, which can tell the agent something at this moment.
        moment: Option<Moment>,
        /// Before: what the agent is about to edit, such as src/a.rs:40-60.
        about: Option<String>,
    }

    /// Where an agent is and what it has to know, for one that has just forgotten everything.
    recall [Internal Desk] Recall {}

    /// Brings in the history of a Git repository, as the beginning of a project.
    import [Internal Person] Import {
        /// Its address, or its path on the computer that the hub runs on.
        from: String,
    }
}

/// What a command takes, as a type.
pub trait Args: Serialize + DeserializeOwned + Input {
    const COMMAND: &'static Command;
}

impl Command {
    pub fn is(&self, mark: Mark) -> bool {
        self.marks.contains(&mark)
    }

    /// The JSON Schema of what it takes.
    pub fn schema(&self) -> Value {
        Kind::Fields(self.fields).schema()
    }
}

/// The ten that agents work with.
pub fn for_agents() -> impl Iterator<Item = &'static Command> {
    visible().filter(|c| !c.is(Mark::Person))
}

/// The commands that agents and people can use.
pub fn visible() -> impl Iterator<Item = &'static Command> {
    COMMANDS.iter().copied().filter(|c| !c.is(Mark::Internal))
}

pub fn find(name: &str) -> Result<&'static Command> {
    COMMANDS.iter().copied().find(|c| c.name == name).ok_or_else(|| unknown(name))
}

fn unknown(name: &str) -> Error {
    err!("unknown_command", "There is no command \"{name}\".").status(404).next(format!("Commands: {}.", some(visible().map(|c| c.name), 99)))
}

/// Reads what an agent gave a command.
pub fn read<T: Args>(args: Value) -> Result<T> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(T::KIND.clean(args, "")?).map_err(|e| err!("bad_input", "{e}"))
}

const MAX_TEXT: usize = 1_000_000;

impl Kind {
    fn schema(&self) -> Value {
        match self {
            Kind::Text => json!({ "type": "string" }),
            Kind::Number => json!({ "type": "integer" }),
            Kind::Flag => json!({ "type": "boolean" }),
            Kind::Word(words) => json!({ "type": "string", "enum": words }),
            Kind::List(item) => json!({ "type": "array", "items": item.schema() }),
            Kind::Object => json!({ "type": "object" }),
            Kind::Fields(fields) => {
                let mut properties = Map::new();
                for field in *fields {
                    let mut schema = field.kind.schema();
                    if !field.about.is_empty() {
                        schema["description"] = field.about.into();
                    }
                    properties.insert(field.name().into(), schema);
                }
                let needed: Vec<&str> = fields.iter().filter(|f| f.missing == Missing::Fails).map(Field::name).collect();
                let mut schema = json!({ "type": "object", "properties": properties });
                if !needed.is_empty() {
                    schema["required"] = json!(needed);
                }
                schema
            }
        }
    }

    /// Checks a value, and understands what was meant if there is only one way to read it: a
    /// number written as text, or a single item where a list belongs. Fields that say nothing go.
    pub fn clean(&self, value: Value, at: &str) -> Result<Value> {
        let bad = |what: &str| Err(err!("bad_input", "{} {what}.", if at.is_empty() { "The input" } else { at }));
        match (self, value) {
            (Kind::Text, Value::String(text)) => if text.len() > MAX_TEXT { bad("is too long") } else { Ok(text.into()) },
            (Kind::Text, Value::Number(n)) => Ok(n.to_string().into()),
            (Kind::Text, _) => bad("must be text"),
            (Kind::Word(words), Value::String(word)) if words.contains(&word.as_str()) => Ok(word.into()),
            (Kind::Word(words), _) => bad(&format!("must be one of: {}", words.join(", "))),
            (Kind::Number, value) => {
                let n = match &value {
                    Value::String(text) => text.trim().parse().ok(),
                    value => value.as_u64().and_then(|n| u32::try_from(n).ok()),
                };
                n.map_or_else(|| bad("must be a whole number"), |n: u32| Ok(n.into()))
            }
            (Kind::Flag, Value::Bool(flag)) => Ok(flag.into()),
            (Kind::Flag, Value::String(text)) if text == "true" || text == "false" => Ok((text == "true").into()),
            (Kind::Flag, _) => bad("must be true or false"),
            (Kind::List(item), value) => {
                let list = match value {
                    Value::Array(list) => list,
                    Value::String(text) if text.starts_with('[') => match serde_json::from_str(&text) {
                        Ok(Value::Array(list)) => list,
                        _ => vec![text.into()],
                    },
                    single => vec![single],
                };
                let list = list.into_iter().filter(|v| !says_nothing(v)).enumerate();
                list.map(|(i, v)| item.clean(v, &format!("{at}[{i}]"))).collect::<Result<Vec<Value>>>().map(Value::Array)
            }
            (Kind::Object | Kind::Fields(_), Value::String(text)) => match serde_json::from_str(&text) {
                Ok(value @ Value::Object(_)) => self.clean(value, at),
                _ => bad("must be an object"),
            },
            (Kind::Object, value @ Value::Object(_)) => Ok(value),
            (Kind::Fields(fields), Value::Object(map)) => clean_fields(fields, map, at).map(Value::Object),
            (Kind::Object | Kind::Fields(_), _) => bad("must be an object"),
        }
    }
}

impl Field {
    pub fn name(&self) -> &'static str {
        self.raw_name.strip_prefix("r#").unwrap_or(self.raw_name)
    }
}

fn says_nothing(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(str::is_empty)
}

fn clean_fields(fields: &[Field], map: Map<String, Value>, at: &str) -> Result<Map<String, Value>> {
    let path = |name: &str| if at.is_empty() { name.to_string() } else { format!("{at}.{name}") };
    let mut out = Map::new();
    for (name, value) in map {
        let Some(field) = fields.iter().find(|f| f.name() == name) else {
            let known = if fields.is_empty() { "It takes none.".into() } else { format!("Fields: {}.", some(fields.iter().map(Field::name), 99)) };
            return Err(err!("bad_input", "There is no field \"{}\". {known}", path(&name)));
        };
        if !says_nothing(&value) {
            out.insert(name, field.kind.clean(value, &path(field.name()))?);
        }
    }
    for field in fields {
        let empty = out.get(field.name()).is_none_or(|v| v.as_array().is_some_and(Vec::is_empty));
        match (field.missing, &field.kind) {
            (Missing::Fails, _) if empty => return Err(err!("bad_input", "\"{}\" is missing.", path(field.name())).next(field.about)),
            (Missing::Empty, Kind::List(_)) if empty => _ = out.insert(field.name().into(), json!([])),
            (Missing::Empty, Kind::Flag) if empty => _ = out.insert(field.name().into(), json!(false)),
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error<T: Args + std::fmt::Debug>(args: Value) -> String {
        read::<T>(args).unwrap_err().message.clone()
    }

    #[test]
    fn arguments_become_types() {
        let land: Land = read(json!({ "summary": "a", "why": "b", "ruled_out": null, "proof": "a.png" })).unwrap();
        assert_eq!((land.summary.as_str(), land.ruled_out, land.more, land.proof.len()), ("a", None, false, 1));
        let task: Task = read(json!({ "task": 4, "needs": [], "note": "", "priority": "2" })).unwrap();
        assert_eq!((task.task, task.needs, task.note, task.priority), (Some(TaskId(4)), Some(vec![]), None, Some(2)));
        assert!(read::<Keep>(Value::Null).is_ok());
    }

    #[test]
    fn it_understands_what_was_meant() {
        let save: Save = read(json!({ "note": 1, "merge": "true" })).unwrap();
        assert_eq!((save.note.as_deref(), save.merge), (Some("1"), true));
        let task: Task = read(json!({ "tasks": "[{\"title\": \"a\", \"needs\": \"T1\"}]" })).unwrap();
        assert_eq!((task.tasks[0].title.as_str(), &task.tasks[0].needs), ("a", &vec!["T1".to_string()]));
    }

    #[test]
    fn errors_name_the_field() {
        assert_eq!(error::<Land>(json!({ "summary": "a" })), "\"why\" is missing.");
        assert_eq!(error::<Recall>(json!({ "x": 1 })), "There is no field \"x\". It takes none.");
        assert_eq!(error::<Undo>(json!({ "from": "K1" })), "There is no field \"from\". Fields: what, why.");
        assert_eq!(error::<Start>(json!({ "wait_s": -1 })), "wait_s must be a whole number.");
        assert_eq!(error::<Task>(json!({ "task": "K1" })), "\"K1\" is not a task id. They look like T12.");
        assert_eq!(error::<Review>(json!({ "text": "x", "verdict": "ok" })), "verdict must be one of: approve, changes.");
        assert_eq!(error::<Task>(json!({ "tasks": [{ "title": "a" }, { "spec": 1 }] })), "\"tasks[1].title\" is missing.");
        assert!(Call::read("commit", json!({})).unwrap_err().is("unknown_command"));
    }

    #[test]
    fn agents_get_a_schema() {
        let schema = Task::COMMAND.schema();
        assert!(schema.get("required").is_none());
        assert_eq!(schema["properties"]["tasks"]["items"]["required"], json!(["title"]));
        assert_eq!(schema["properties"]["priority"]["type"], "integer");
        for command in COMMANDS {
            assert!(command.about.ends_with('.') && !command.about.contains("  "), "{}", command.name);
        }
    }

    /// Whoever wants an eleventh has to say which one goes.
    #[test]
    fn agents_need_ten_words() {
        let words: Vec<&str> = for_agents().map(|c| c.name).collect();
        assert_eq!(words, ["start", "save", "land", "undo", "say", "promise", "task", "review", "show", "note"]);
        let tokens = for_agents().map(|c| c.about.len() + c.schema().to_string().len()).sum::<usize>() / 4;
        assert!(tokens < 2600, "The tools cost every conversation {tokens} tokens.");
    }
}
