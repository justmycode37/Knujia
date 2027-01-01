//! What every command is for and what it takes. The hub, the command line, the MCP server and the
//! tests all read this one table, so they can't disagree.

use crate::ids::*;
use crate::reply::some;
use crate::{Error, Result, err, fail, words};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::time::Duration;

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
    /// Only tells the hub something. If the hub is away, an agent's client keeps it and brings it later.
    Tells,
    /// Only for people. Agents must not loosen the rules they are checked against.
    Person,
    /// Only for the client itself. Nobody else sees it.
    Internal,
}

#[derive(Debug)]
pub enum Kind {
    Text,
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
    CheckpointId => Kind::Text,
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
    /// When a hook asks: after an agent did anything, and when it is about to stop. Not before: what
    /// is said then reaches the agent only together with what the tool has done.
    pub enum Moment { After = "after", End = "end" }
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
    /// One of several tasks that are added together. Its fields are those of `task`.
    NewTask {
        title: String,
        spec: Option<String>,
        first: bool,
        needs: Vec<String>,
    }
}

object! {
    /// Something that is open where a project came from: see `take_over`.
    OpenThere {
        title: String,
        /// Who wrote it, what, and its link.
        spec: String,
        /// Its page there. Whatever has this in its text is here already.
        link: String,
        /// The number of the pull request, if it is one.
        pull: Option<String>,
    }
}

commands! {
    /// Start work and get your workspace.
    start [Desk] Start {
        /// Title for a new person request; T4/S5/M7; or omit for next open task.
        what: Option<String>,
    }

    /// Merge newest trunk and set a checkpoint.
    save [Desk Tells] Save {
        /// Files/functions you will change next; nearby agents hear this.
        note: Option<String>,
    }

    /// Submit work to trunk (merges, checks, reviews, closes task).
    land [Desk Tells] Land {
        /// One sentence that non-programmers understand too.
        summary: String,
        /// Reason.
        why: String,
        ruled_out: Option<String>,
        /// If people can see a difference: media file/metric; "old -> new" for before/after.
        proof: Vec<String>,
        /// Only a step: the task stays yours.
        more: bool,
    }

    /// Revert save, file, trunk change (C12) or landing in line (S5), or pull a path from C6, K12, an agent, or S5.
    undo [Desk] Undo {
        /// Omit for last save; K12, C12, S5, or relative path.
        what: Option<String>,
        why: Option<String>,
        /// With path: restore C6 or K12, or merge edits from an agent or S5.
        at: Option<String>,
    }

    /// Write in the project's chat, for everybody.
    say [Desk Tells] Say {
        /// An agent or person (or @name in text), M7 to answer (replaces a path's note), or what it is about: T4, S12, C12, a path (stays there). Omit: for all.
        to: Option<String>,
        text: String,
        /// Files: pictures, pages, logs.
        show: Vec<String>,
    }

    /// Add, split, or update tasks.
    task [Desk Tells] Task {
        /// T4 to edit; omit to add or change current task's state.
        task: Option<TaskId>,
        title: Option<String>,
        spec: Option<String>,
        first: bool,
        needs: Option<Vec<String>>,
        /// open=give back, done=close without code, cancelled; omit task for current.
        state: Option<TaskWord>,
        note: Option<String>,
        /// Subtasks that parent waits on.
        tasks: Vec<NewTask>,
    }

    /// Submit review verdict; workspace edits land on approve.
    review [Desk Tells] Review {
        verdict: Verdict,
        /// S5, to say changes without starting it.
        what: Option<SubmissionId>,
        text: String,
    }

    /// Inspect the project, its history, or search.
    show [Reads Desk] Show {
        /// Omit: overview; "team", "me"/agent, symbol, file:lines, path, T4/C6/C3..C9/S5/M7, or search.
        what: Option<String>,
        /// Other version of a path/symbol (agent, S5, C6, trunk); not for diffs/ranges.
        at: Option<String>,
        /// Filter diff/view to path, dir, or file:100-.
        path: Option<String>,
    }

    /// See or change what holds before work lands: checks, approvals, mirror. A rule in your own words: on the page Rules.
    policy [Person] Policy {
        /// Settings to change.
        set: Option<Map<String, Value>>,
    }

    /// Take what a file held before out of the project for good, such as a password: out of every version
    /// and every copy that the hub has. Only its owner can.
    forget [Person] Forget {
        /// The file. What it holds now stays.
        path: String,
        /// Other files that held the same. Without this, what they have stays there.
        also: Vec<String>,
        /// Do it. Without this, it only says what would be gone.
        for_good: bool,
    }

    /// Saves a directory while its agent works, and says nothing, unless a hook asks. A person's
    /// folder moves to the newest trunk, with their edits on top.
    keep [Internal Desk] Keep {
        /// Set by a hook, which can tell the agent something at this moment.
        moment: Option<Moment>,
    }

    /// Where an agent is and what it has to know, for one that has just forgotten everything.
    recall [Internal Desk] Recall {}

    /// Brings in the history of a Git repository, as the beginning of a project. What the person's
    /// folder holds goes on top of it.
    import [Internal Person Desk] Import {
        /// Its folder, if the hub runs on the same computer. Otherwise all of it was sent before.
        from: Option<String>,
        /// What `.knujia/slip` in that folder says. Whoever can write there may read there.
        slip: Option<String>,
        /// Of what was sent: the newest commit, and those before which there is nothing.
        head: Option<String>,
        shallow: Vec<String>,
        /// The addresses that the person commits with. They tell which commits are theirs, and nobody keeps them.
        addresses: Vec<String>,
        /// Files whose line endings Git changes on their way into the folder. Everybody else has them without.
        other_ends: Vec<String>,
    }

    /// What is open where the project came from becomes tasks here. Whoever starts one that is a pull request goes
    /// on from its edits.
    take_over [Internal Person] TakeOver {
        /// The address of the repository, for Git.
        from: Option<String>,
        open: Vec<OpenThere>,
    }
}

/// How long `start` waits if there is nothing to do yet. The programs that agents run in give a call
/// a minute.
pub const PATIENCE: Duration = Duration::from_secs(50);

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

/// The eight that agents work with.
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

pub fn unknown(name: &str) -> Error {
    let error = err!("unknown_command", "There is no command \"{name}\".").status(404);
    // Somebody was asked to delete the project, and no agent can.
    if name == "delete" { error.next("A project is taken off the hub by its owner alone, at the end of its page About. This shows it to them: knujia open") } else { error }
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
            (Kind::Object | Kind::Fields(_), Value::String(text)) => match (serde_json::from_str(&text), self) {
                (Ok(value @ Value::Object(_)), _) => self.clean(value, at),
                // Whoever only says a few words means what it is about: a task is its title.
                (_, Kind::Fields([first, ..])) => self.clean(json!({ first.name(): text }), at),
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
    value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())
}

/// Small models sometimes close one text and open the next one inside of it, as in
/// `Add a flag.</summary>\n<parameter name="why">It was asked for.` There is only one way to read
/// that, and what they hear otherwise is that "why" is missing, though they wrote it.
fn take_apart(fields: &[Field], map: &mut Map<String, Value>) {
    for field in fields {
        let Some(text) = map.get(field.name()).and_then(Value::as_str) else { continue };
        let mut parts = text.split("<parameter name=\"");
        let first = parts.next().and_then(|text| closed(text, field.name()));
        let others = parts.map(|part| {
            let (name, text) = part.split_once("\">")?;
            let is_free = fields.iter().any(|f| f.name() == name) && map.get(name).is_none_or(says_nothing);
            is_free.then(|| (name.to_string(), closed(text, name).unwrap_or(text).into()))
        });
        if let (Some(first), Some(others)) = (first, others.collect::<Option<Map<String, Value>>>())
            && !others.is_empty()
        {
            let first = first.into();
            map.extend(others);
            map.insert(field.name().into(), first);
        }
    }
}

/// The text before the mark that ends it, if there is one.
fn closed<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let text = text.trim_end();
    let text = text.strip_suffix("</invoke>").unwrap_or(text).trim_end();
    text.strip_suffix("</parameter>").or_else(|| text.strip_suffix(&format!("</{name}>")))
}

fn clean_fields(fields: &[Field], mut map: Map<String, Value>, at: &str) -> Result<Map<String, Value>> {
    take_apart(fields, &mut map);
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
    let is_empty = |out: &Map<String, Value>, field: &Field| out.get(field.name()).is_none_or(|v| v.as_array().is_some_and(Vec::is_empty));
    // All of them at once: whoever hears of one at a time needs a call for each.
    let missing: Vec<&Field> = fields.iter().filter(|field| matches!(field.missing, Missing::Fails) && is_empty(&out, field)).collect();
    if !missing.is_empty() {
        let names = missing.iter().map(|field| format!("\"{}\"", path(field.name()))).collect::<Vec<_>>().join(" and ");
        fail!("bad_input", "{names} {} missing.", if missing.len() == 1 { "is" } else { "are" });
    }
    for field in fields {
        let empty = is_empty(&out, field);
        match (field.missing, &field.kind) {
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
        let task: Task = read(json!({ "task": 4, "needs": [], "note": "", "first": "true" })).unwrap();
        assert_eq!((task.task, task.needs, task.note, task.first), (Some(TaskId(4)), Some(vec![]), None, true));
        assert!(read::<Keep>(Value::Null).is_ok());
    }

    #[test]
    fn it_understands_what_was_meant() {
        let save: Save = read(json!({ "note": 1 })).unwrap();
        assert_eq!(save.note.as_deref(), Some("1"));
        let task: Task = read(json!({ "tasks": "[{\"title\": \"a\", \"needs\": \"T1\"}]" })).unwrap();
        assert_eq!((task.tasks[0].title.as_str(), &task.tasks[0].needs), ("a", &vec!["T1".to_string()]));
        let titles: Task = read(json!({ "tasks": ["Left", { "title": "Right" }] })).unwrap();
        assert_eq!(titles.tasks.iter().map(|t| &*t.title).collect::<Vec<_>>(), ["Left", "Right"]);
    }

    #[test]
    fn two_texts_in_one_field_are_two_fields() {
        let land = |args| read::<Land>(args).map(|l| (l.summary, l.why, l.ruled_out, l.proof)).map_err(|e| e.message.clone());
        let text = "a</summary>\n<parameter name=\"why\">b <x>\nc</why>\n<parameter name=\"ruled_out\">d</parameter>\n</invoke>\n";
        let read = land(json!({ "summary": text, "ruled_out": "", "proof": "e" }));
        assert_eq!(read, Ok(("a".into(), "b <x>\nc".into(), Some("d".into()), vec!["e".into()])));
        // What only talks about it, names no field, or names one that has its own text stays as it is.
        for text in ["Reads <parameter name=\"why\"> too", "a</summary><parameter name=\"x\">b", "a</summary><parameter name=\"why\">b"] {
            assert_eq!(land(json!({ "summary": text, "why": "w" })), Ok((text.into(), "w".into(), None, vec![])));
        }
    }

    #[test]
    fn errors_name_the_field() {
        assert_eq!(error::<Land>(json!({ "summary": "a" })), "\"why\" is missing.");
        assert_eq!(error::<Land>(json!({ "ruled_out": "a" })), "\"summary\" and \"why\" are missing.");
        assert_eq!(error::<Recall>(json!({ "x": 1 })), "There is no field \"x\". It takes none.");
        assert_eq!(error::<Undo>(json!({ "from": "K1" })), "There is no field \"from\". Fields: what, why, at.");
        assert_eq!(error::<Land>(json!({ "summary": "a", "why": "b", "more": 1 })), "more must be true or false.");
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
        assert_eq!(schema["properties"]["first"]["type"], "boolean");
        for command in COMMANDS {
            assert!(command.about.ends_with('.') && !command.about.contains("  "), "{}", command.name);
        }
    }

    /// Whoever wants a ninth has to say which one goes.
    #[test]
    fn agents_need_eight_words() {
        let words: Vec<&str> = for_agents().map(|c| c.name).collect();
        assert_eq!(words, ["start", "save", "land", "undo", "say", "task", "review", "show"]);
        let chars: usize = for_agents().map(|c| c.about.len() + c.schema().to_string().len()).sum();
        assert!(chars <= 3068, "The tools cost every conversation {chars} chars (limit 3068).");
    }
}
