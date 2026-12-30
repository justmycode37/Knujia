//! Messages between agents, and between agents and people. News rides along with every reply.

use crate::Topic;
use crate::hub::{Ctx, Found};
use crate::project::{Tx, View};
use crate::rows::*;
use knujia_core::commands::Say;
use knujia_core::ids::*;
use knujia_core::time::now;
use knujia_core::{Result, fail};

pub fn say(_ctx: &Ctx, _a: &Say) -> Result<Found> {
    fail!("not_built", "Messages come with one of the next landings.")
}

/// Puts a message into the inboxes of some agents. `from` is empty if the hub itself says it.
pub fn tell(tx: &Tx, from: &str, to: &[impl AsRef<str>], text: &str, task: Option<TaskId>) -> Result<Option<MessageId>> {
    if to.is_empty() {
        return Ok(None);
    }
    let names: Vec<&str> = to.iter().map(AsRef::as_ref).collect();
    let id = MessageId(tx.insert(
        "INSERT INTO messages (sender, target, text, task, options, at) VALUES (?1, ?2, ?3, ?4, '[]', ?5)",
        (from, names.join(", "), text, task, now()),
    )?);
    for name in names {
        tx.run("INSERT OR IGNORE INTO receipts (agent, message) VALUES (?1, ?2)", (name, id))?;
        tx.ring(Topic::Inbox(name.into()));
    }
    Ok(Some(id))
}

/// What was said about a task, oldest first.
pub fn thread(view: &View, task: TaskId) -> Result<Vec<String>> {
    let mut messages: Vec<Message> = view.all("WHERE task = ?1 AND sender <> '' ORDER BY id DESC LIMIT 10", (task,))?;
    messages.reverse();
    Ok(messages.iter().map(|m| format!("{} {}: {}", m.id, m.sender, m.text)).collect())
}

/// What whoever works on these files should know: what was said to them, and to the directories they
/// are in. The most fitting first.
pub fn about(_view: &View, _paths: &[String]) -> Result<Vec<String>> {
    Ok(vec![])
}

/// What an agent hasn't heard yet: messages, outcomes of its landings, what is no longer true.
pub fn news(ctx: &Ctx) -> Result<Vec<String>> {
    ctx.project.write(|tx| {
        let unread: Vec<Message> = tx.all(
            "JOIN receipts r ON r.message = messages.id WHERE r.agent = ?1 AND r.read IS NULL ORDER BY messages.id LIMIT 30",
            (&ctx.who.name,),
        )?;
        for m in &unread {
            tx.run("UPDATE receipts SET read = ?1 WHERE agent = ?2 AND message = ?3", (now(), &ctx.who.name, m.id))?;
        }
        Ok(unread.iter().map(|m| if m.sender.is_empty() { m.text.clone() } else { format!("{} from {}: {}", m.id, m.sender, m.text) }).collect())
    })
}
