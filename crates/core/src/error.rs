use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fmt;
use std::ops::{Deref, DerefMut};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error an agent can act on: a stable code, a plain message and what to do next.
///
/// Any other error becomes one of these with `?`, with the code `internal`.
#[derive(Clone)]
pub struct Error(Box<Details>);

#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub code: Cow<'static, str>,
    pub message: String,
    /// What the reader can do about it, most useful first.
    pub next: Vec<String>,
    /// More fields for the reader, such as the agents who are in the way.
    pub data: Map<String, Value>,
    /// The HTTP status it travels with.
    pub status: u16,
}

impl Error {
    pub fn new(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Error {
        Error(Box::new(Details { code: code.into(), message: message.into(), next: vec![], data: Map::new(), status: 400 }))
    }

    pub fn status(mut self, status: u16) -> Error {
        self.status = status;
        self
    }

    /// Adds a next step.
    pub fn next(mut self, step: impl Into<String>) -> Error {
        self.next.push(step.into());
        self
    }

    /// Adds what has to be done before anything else.
    pub fn first(mut self, step: impl Into<String>) -> Error {
        self.next.insert(0, step.into());
        self
    }

    pub fn with(mut self, key: &str, value: impl serde::Serialize) -> Error {
        self.data.insert(key.into(), serde_json::to_value(value).unwrap_or(Value::Null));
        self
    }

    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("code".into(), self.code.clone().into());
        out.insert("message".into(), self.message.clone().into());
        if !self.next.is_empty() {
            out.insert("next".into(), self.next.clone().into());
        }
        out.extend(self.data.clone());
        Value::Object(out)
    }

    /// Reads what [`Error::to_json`] wrote, on the other side of a connection.
    pub fn from_json(status: u16, value: Value) -> Error {
        let Value::Object(mut data) = value else {
            return Error::new("hub_error", format!("The hub answered {status}.")).status(status);
        };
        let mut text = |key: &str| match data.remove(key) {
            Some(Value::String(text)) => Some(text),
            _ => None,
        };
        let code = text("code").unwrap_or_else(|| "hub_error".into());
        let message = text("message").unwrap_or_else(|| format!("The hub answered {status}."));
        let next = data.remove("next").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        Error(Box::new(Details { code: code.into(), message, next, data, status }))
    }
}

impl Deref for Error {
    type Target = Details;
    fn deref(&self) -> &Details {
        &self.0
    }
}

impl DerefMut for Error {
    fn deref_mut(&mut self) -> &mut Details {
        &mut self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        self.next.iter().try_for_each(|step| write!(f, "\n  next: {step}"))?;
        self.data.iter().try_for_each(|(key, value)| write!(f, "\n  {key}: {value}"))
    }
}

/// Everything that isn't meant for the reader: a full disk, a broken database, a bug.
impl<E: std::error::Error> From<E> for Error {
    fn from(error: E) -> Error {
        let mut message = error.to_string();
        let mut source = error.source();
        while let Some(cause) = source {
            message = format!("{message}: {cause}");
            source = cause.source();
        }
        Error::new("internal", message).status(500)
    }
}

/// Makes an [`Error`]: `err!("over", "{task} is done.")`.
#[macro_export]
macro_rules! err {
    ($code:expr, $($message:tt)+) => { $crate::Error::new($code, format!($($message)+)) };
}

/// Returns an [`Error`] from the function it is used in.
#[macro_export]
macro_rules! fail {
    ($code:expr, $($message:tt)+) => { return Err($crate::err!($code, $($message)+)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_survives_the_wire() {
        let sent = err!("area_taken", "{} is there.", "ann").status(409).next("Ask ann.").with("by", "ann");
        let got = Error::from_json(409, sent.to_json());
        assert_eq!(*got, *sent);
    }

    #[test]
    fn other_errors_are_internal() {
        fn read() -> Result<Vec<u8>> {
            Ok(std::fs::read("/does/not/exist")?)
        }
        let error = read().unwrap_err();
        assert!(error.is("internal"));
        assert_eq!(error.status, 500);
    }
}
