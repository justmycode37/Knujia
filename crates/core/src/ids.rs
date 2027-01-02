use crate::{Error, Result, err};
use rusqlite::ToSql;
use rusqlite::types::{Assign, FromSql, FromSqlResult, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident $letter:literal $word:literal,)*) => {
        $(
            $(#[$doc])*
            #[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $name(pub i64);

            impl fmt::Display for $name {
                fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    write!(f, concat!($letter, "{}"), self.0)
                }
            }

            impl fmt::Debug for $name {
                fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    fmt::Display::fmt(self, f)
                }
            }

            /// Reads "T4", "t4" and just "4".
            impl FromStr for $name {
                type Err = Error;
                fn from_str(text: &str) -> Result<$name> {
                    let text = text.trim();
                    let digits = text.strip_prefix($letter).or_else(|| text.strip_prefix(&$letter.to_lowercase())).unwrap_or(text);
                    number(digits).map($name).ok_or_else(|| {
                        err!("bad_input", concat!("\"{}\" is not a ", $word, " id. They look like ", $letter, "12."), text)
                    })
                }
            }

            impl Serialize for $name {
                fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                    s.collect_str(self)
                }
            }

            impl<'de> Deserialize<'de> for $name {
                fn deserialize<D: Deserializer<'de>>(d: D) -> Result<$name, D::Error> {
                    String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
                }
            }

            impl ToSql for $name {
                fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
                    self.0.to_sql(to)
                }
            }

            impl FromSql for $name {
                fn column_result(value: ValueRef) -> FromSqlResult<$name> {
                    i64::column_result(value).map($name)
                }
            }
        )*
    };
}

ids! {
    /// Something to do.
    TaskId "T" "task",
    /// One agent's work on one task.
    WorkspaceId "W" "workspace",
    /// Work on its way to trunk.
    SubmissionId "S" "submission",
    /// Work that is on trunk.
    ChangeId "C" "change",
    MessageId "M" "message",
    /// A state of a workspace to come back to.
    CheckpointId "K" "checkpoint",
}

fn number(digits: &str) -> Option<i64> {
    let ok = (1..=15).contains(&digits.len()) && digits.bytes().all(|c| c.is_ascii_digit());
    ok.then(|| digits.parse().ok()).flatten()
}

/// Any id, for commands that take all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ref {
    Task(TaskId),
    Workspace(WorkspaceId),
    Submission(SubmissionId),
    Change(ChangeId),
    Message(MessageId),
    Checkpoint(CheckpointId),
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Ref::Task(id) => id.fmt(f),
            Ref::Workspace(id) => id.fmt(f),
            Ref::Submission(id) => id.fmt(f),
            Ref::Change(id) => id.fmt(f),
            Ref::Message(id) => id.fmt(f),
            Ref::Checkpoint(id) => id.fmt(f),
        }
    }
}

/// Reads an id of any kind. `None` if it is something else, such as a name or a path.
pub fn parse_ref(text: &str) -> Option<Ref> {
    let text = text.trim();
    let letter = text.chars().next().filter(char::is_ascii_alphabetic)?;
    let n = number(&text[1..])?;
    Some(match letter.to_ascii_uppercase() {
        'T' => Ref::Task(TaskId(n)),
        'W' => Ref::Workspace(WorkspaceId(n)),
        'S' => Ref::Submission(SubmissionId(n)),
        'C' => Ref::Change(ChangeId(n)),
        'M' => Ref::Message(MessageId(n)),
        'K' => Ref::Checkpoint(CheckpointId(n)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_read_what_agents_write() {
        for text in ["T12", "t12", "12", " T12 "] {
            assert_eq!(text.parse::<TaskId>().unwrap(), TaskId(12));
        }
        for text in ["C12", "T", "", "T-1", "T1.5", "T99999999999999999999"] {
            assert!(text.parse::<TaskId>().unwrap_err().is("bad_input"), "{text}");
        }
    }

    #[test]
    fn refs_are_told_from_names() {
        assert_eq!(parse_ref("c6"), Some(Ref::Change(ChangeId(6))));
        for text in ["opus-2", "src/T4", "T4x", "X4", "", "ä4", "7"] {
            assert_eq!(parse_ref(text), None, "{text}");
        }
    }
}
