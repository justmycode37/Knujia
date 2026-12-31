//! What travels between an agent's directory and the hub.
//!
//! A message is a JSON head and, behind it, the contents of files: the length of the head in four
//! bytes, the head, then all contents back to back. A message without files may be plain JSON.

use crate::ids::WorkspaceId;
use crate::objects::{Edits, FileRef};
use crate::{Error, Hash, Result, err, fail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub type Blobs = HashMap<Hash, Arc<[u8]>>;

/// A call. The state of the agent's directory rides along, so most commands need one round trip.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Request {
    /// What the agent asked for: the command's fields.
    #[serde(default)]
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desk: Option<Desk>,
    /// What the agent runs on, if its program or it itself says so. That can change with every call.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

/// What an agent's directory holds: a snapshot, and edits on top of it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Desk {
    /// The work the directory was last used for.
    pub workspace: Option<WorkspaceId>,
    pub tree: Hash,
    /// Which answer the directory holds: another random number whenever one was put in place. If
    /// the hub gets the same one twice, its last answer was lost or came too late, and only what
    /// changed since the last request is new. Without this, an agent would collide with itself.
    #[serde(default)]
    pub stamp: u64,
    /// Goes up with the edits that were found since then. So a request that was held up somewhere
    /// can't undo what a later one has brought.
    #[serde(default)]
    pub turn: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: Edits,
    /// What the agent has read since the last request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<Read>,
    /// Only take in the edits. Nobody has asked for anything, and something may be running in there,
    /// so the directory has to stay as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays: bool,
}

/// A part of a file that an agent has in its head now. The hub remembers it, and tells the agent
/// when it is no longer true.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Read {
    pub path: String,
    /// The file as it was when it was read.
    pub hash: Hash,
    /// The first and last line, or `None` for all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Response {
    /// What the agent gets to read.
    pub reply: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desk: Option<Move>,
    /// There is nothing yet. Whoever has time asks again without the directory, which others may
    /// need meanwhile, and gets the answer when there is something.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub later: bool,
}

/// What the directory should hold now. The hub has all edits that were sent, so they count as
/// part of what is already there.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Move {
    pub workspace: Option<WorkspaceId>,
    pub tree: Hash,
    /// Every path that differs from the directory as it was sent, or `None` if it should go.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, Option<FileRef>>,
    /// Edits that were sent and are not part of `tree`, because the hub can't store them, with what
    /// `tree` has instead. They stay in the directory as edits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left_out: BTreeMap<String, Option<FileRef>>,
}

pub fn pack(head: &impl Serialize, blobs: &[(Hash, Arc<[u8]>)]) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Head<'a, T> {
        #[serde(flatten)]
        head: &'a T,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        blobs: Vec<(Hash, usize)>,
    }
    let json = serde_json::to_vec(&Head { head, blobs: blobs.iter().map(|(hash, data)| (*hash, data.len())).collect() })?;
    if blobs.is_empty() {
        return Ok(json);
    }
    let mut out = Vec::with_capacity(4 + json.len() + blobs.iter().map(|(_, data)| data.len()).sum::<usize>());
    out.extend_from_slice(&u32::try_from(json.len())?.to_be_bytes());
    out.extend_from_slice(&json);
    blobs.iter().for_each(|(_, data)| out.extend_from_slice(data));
    Ok(out)
}

/// Reads JSON that somebody sent. Nothing at all is an empty object.
pub fn read<T: DeserializeOwned>(json: &[u8]) -> Result<T> {
    serde_json::from_slice(if json.is_empty() { b"{}" } else { json }).map_err(invalid)
}

fn invalid(error: serde_json::Error) -> Error {
    err!("bad_input", "The input is not valid: {error}.")
}

/// Reads a message. Every content is checked against its hash.
pub fn unpack<T: DeserializeOwned>(message: &[u8]) -> Result<(T, Blobs)> {
    let broken = || err!("bad_input", "The message arrived damaged.");
    if matches!(message.first(), None | Some(b'{')) {
        return Ok((read(message)?, Blobs::new()));
    }
    let (length, rest) = message.split_first_chunk::<4>().ok_or_else(broken)?;
    let (json, mut rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize).ok_or_else(broken)?;
    let mut head: Value = read(json)?;
    let list = head.as_object_mut().and_then(|map| map.remove("blobs")).unwrap_or_default();
    let mut blobs = Blobs::new();
    for (hash, size) in serde_json::from_value::<Vec<(Hash, usize)>>(list).map_err(invalid)? {
        let (data, after) = rest.split_at_checked(size).ok_or_else(broken)?;
        if Hash::of(data) != hash {
            fail!("damaged", "A file arrived damaged.");
        }
        blobs.insert(hash, data.into());
        rest = after;
    }
    Ok((serde_json::from_value(head).map_err(invalid)?, blobs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{Entry, Kind, Node, Tree};
    use serde_json::json;

    #[test]
    fn messages_carry_files() {
        let data: Arc<[u8]> = b"hello\0world".as_slice().into();
        let hash = Hash::of(&data);
        let edits = [("a".to_string(), Some(FileRef { kind: Kind::File, hash })), ("b".to_string(), None)].into();
        let sent = Request { args: json!({ "note": "x" }), desk: Some(Desk { workspace: Some(WorkspaceId(3)), tree: hash, stamp: u64::MAX, turn: 2, edits, read: vec![Read { path: "a".into(), hash, lines: Some((1, 20)) }], stays: false }), model: String::new() };
        let mut packed = pack(&sent, &[(hash, data.clone())]).unwrap();
        let (got, blobs) = unpack::<Request>(&packed).unwrap();
        assert_eq!(serde_json::to_value(&got).unwrap(), serde_json::to_value(&sent).unwrap());
        assert_eq!(blobs[&hash], data);
        *packed.last_mut().unwrap() ^= 1;
        assert!(unpack::<Request>(&packed).unwrap_err().is("damaged"));
        assert!(unpack::<Request>(&packed[..packed.len() - 1]).is_err());
    }

    #[test]
    fn whatever_arrives_is_a_message_or_an_error() {
        let data: Arc<[u8]> = b"hello".as_slice().into();
        let hash = Hash::of(&data);
        let edits = [("a/b".to_string(), Some(FileRef { kind: Kind::File, hash }))].into();
        let desk = Desk { workspace: None, tree: hash, stamp: 1, turn: 2, edits, read: vec![], stays: false };
        let message = pack(&Request { args: json!({ "note": "x" }), desk: Some(desk), model: String::new() }, &[(hash, data)]).unwrap();
        let tree = Tree::new(["a", "ä"].map(|name| Entry { name: name.into(), node: Node::Dir(hash) }).into()).encode();
        let mut seed = 5u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for _ in 0..3000 {
            for (whole, is_message) in [(&message, true), (&tree, false)] {
                let mut bytes = whole.clone();
                for _ in 0..1 + below(3) {
                    let at = below(bytes.len());
                    match below(4) {
                        0 => bytes.truncate(at.max(1)),
                        1 => bytes[at] ^= 1 << below(8),
                        2 => bytes[at..].iter_mut().take(4).for_each(|byte| *byte = 0xff),
                        _ => bytes.splice(at..at, b"[{\"a\":".repeat(1 + below(2000))).for_each(drop),
                    }
                }
                if is_message { _ = unpack::<Request>(&bytes) } else { _ = Tree::decode(&bytes) }
            }
        }
    }

    #[test]
    fn plain_json_is_a_message_too() {
        let (got, _) = unpack::<Request>(br#"{"args":{"a":1}}"#).unwrap();
        assert_eq!(got.args, json!({ "a": 1 }));
        assert!(unpack::<Request>(b"").unwrap().0.desk.is_none());
        assert!(unpack::<Request>(b"{nope").unwrap_err().is("bad_input"));
        assert!(unpack::<Request>(&[0, 0, 1]).is_err());
    }
}
