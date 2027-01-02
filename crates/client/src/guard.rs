//! Nothing that an agent or a folder sends has a secret in it. Everything of theirs goes through here right
//! before it leaves: files, what somebody says, why something lands, and what proves it.

use crate::keeper::folders;
use crate::project_of;
use knujia_core::leaks::{Leaks, Value};
use knujia_core::{Error, Result, err};
use knujia_folder::secrets;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The home of the process that looks after all folders on this computer. Only that one can go to those of other
/// projects without a question to the person, and all files go through it.
pub static ALL: OnceLock<PathBuf> = OnceLock::new();

/// What has to stay here, for somebody who works in `dir`. It is read every time: these are a few small files.
pub fn leaks(dir: Option<&Path>) -> Result<Leaks> {
    let own: BTreeSet<&Path> = dir.into_iter().chain(dir.and_then(project_of)).collect();
    let mut leaks = Leaks::default();
    for dir in &own {
        secrets(dir)?.iter().for_each(|(path, text)| leaks.add(path, text));
    }
    for (dir, _) in ALL.get().map(|home| folders(home)).unwrap_or_default() {
        if !own.contains(&*dir) {
            // What is wrong in another project is said there.
            secrets(&dir).unwrap_or_default().iter().for_each(|(path, text)| leaks.add(&dir.join(path).display().to_string(), text));
        }
    }
    Ok(leaks)
}

/// `what` has a secret in it.
pub fn gives_away(what: &str, value: &Value) -> Error {
    let Value { path, name } = value;
    let Some(name) = name else {
        return err!("gives_away", "{what} has a part of {path} in it, and that never leaves this computer.").next(format!("Name the file instead of what is in it: {path}."));
    };
    err!("gives_away", "{what} has the value of {name} in it, and that never leaves this computer.")
        .next(format!("Write {name} instead. Code reads it from the environment, and {path} has it in every directory."))
        .next(format!("If everybody may read it, write \"# public: {name}=value\" into {path} as a line of its own, with the value itself for \"value\"."))
}
