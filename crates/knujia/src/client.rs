//! Stands in for `knujia-client` until it is there.

use knujia_core::reply::Reply;
use knujia_core::wire::Read;
use knujia_core::{Result, fail};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Who is calling, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Who {
    pub name: Option<String>,
    pub model: Option<String>,
    /// The program the agent runs in, such as "claude".
    pub client: Option<String>,
    /// What that program calls the conversation. A resumed conversation is the same agent.
    pub session: Option<String>,
}

/// A reply, and the id under which the hub knows whether the agent got it.
pub struct Answer {
    pub reply: Reply,
    pub id: String,
}

pub struct Client {
    dir: PathBuf,
}

impl Client {
    pub fn find(dir: &Path, _who: Who) -> Result<Client> {
        fail!("no_project", "{} is not part of a Knujia project.", dir.display());
    }
    pub fn agent(&self) -> Option<&str> {
        None
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn project_dir(&self) -> &Path {
        &self.dir
    }
    pub fn call(&self, _command: &str, _args: Value) -> Result<Answer> {
        fail!("not_ready", "Not yet.");
    }
    pub fn hook(&self, _args: Value) -> Result<Answer> {
        fail!("not_ready", "Not yet.");
    }
    /// The agent has this answer in front of it. News in others is given again.
    pub fn handed_over(&self, _id: &str) {}
    pub fn has_read(&self, _read: &[Read]) {}
}

/// The hub of this computer.
pub const DEFAULT_HUB: &str = "http://127.0.0.1:7420";

/// A person's own connection to a hub, for what isn't about one project.
pub struct Person;

impl Person {
    /// Starts the hub if it is one on this computer and isn't running.
    pub fn at(hub: &str) -> Result<Person> {
        fail!("no_access", "You have no access to {hub}.");
    }
    /// Makes a project and writes `.knujia/config.json` into the directory.
    pub fn create_project(&self, _name: &str, _dir: &Path) -> Result<()> {
        fail!("not_ready", "Not yet.");
    }
}
