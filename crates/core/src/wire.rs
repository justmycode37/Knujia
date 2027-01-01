//! What travels between an agent's directory and the hub.
//!
//! A message is a JSON head and, behind it, the contents of files: the length of the head in four
//! bytes, the head, then all contents back to back. A message without files may be plain JSON.

use crate::ids::{ChangeId, WorkspaceId};
use crate::objects::{EMPTY_TREE, Edits, FileRef};
use crate::{Error, Hash, Result, err, fail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub type Blobs = HashMap<Hash, Arc<[u8]>>;

/// A change on trunk. Its hash covers all those before it, so a hub that doesn't know it has gone back in time.
pub type On = (ChangeId, Hash);

/// So many changes before its newest one a computer names. A hub loses a minute or two, and hardly more lands in them.
pub const KNOWN: usize = 10;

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
    /// The newest change that this computer has a receipt of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knows: Option<On>,
    /// The few that came last. The newest may have lost its place on trunk, and then one of these says what is new here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<On>,
    /// The last time that something was taken out of the project for good, as far as its receipts know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgotten: Option<i64>,
    /// The number of the computer it works on. Its checks run there first.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub computer: String,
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
    /// Without a snapshot, every file is an edit, and what isn't among them was deleted. But these files of the last
    /// snapshot can't be offered: they wait for a yes, or can't be read here. Nobody has deleted them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub not_offered: BTreeMap<String, FileRef>,
    /// What the agent has read since the last request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<Read>,
    /// Only take in the edits. Nobody has asked for anything, and something may be running in there,
    /// so the directory has to stay as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays: bool,
    /// The change that is in the snapshot. Without a snapshot, those that the directory was at, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<On>,
}

/// A new directory, with nothing in it.
impl Default for Desk {
    fn default() -> Desk {
        Desk { workspace: None, tree: *EMPTY_TREE, stamp: 0, turn: 0, edits: Edits::new(), not_offered: BTreeMap::new(), read: vec![], stays: false, on: vec![] }
    }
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
    /// Receipts of changes that are new to this computer, by the hash of each. They travel with the contents,
    /// and only the hub can read them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landed: Vec<(On, Hash)>,
    /// When something was taken out of the project for good, if ever. Receipts from before may have it in them.
    #[serde(default, skip_serializing_if = "is_never")]
    pub forgotten: i64,
    /// What that was, if it is new to this computer: under the hub's seal, and by its hash, like a receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Hash>,
    /// Which project it is, by the hash of its first change. Another one may get its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Hash>,
}

fn is_never(at: &i64) -> bool {
    *at == 0
}

/// What the directory should hold now. The hub has all edits that were sent, so they count as
/// part of what is already there.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Move {
    pub workspace: Option<WorkspaceId>,
    pub tree: Hash,
    /// The newest change in it, if that may be another one than before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<On>,
    /// Every path that differs from the directory as it was sent, or `None` if it should go.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, Option<FileRef>>,
    /// Edits that were sent and are not part of `tree`, because the hub can't store them, with what
    /// `tree` has instead. They stay in the directory as edits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left_out: BTreeMap<String, Option<FileRef>>,
}

/// Who is out after a person has signed out all others.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SignedOut {
    /// Other computers and browsers of theirs.
    pub signed_out: usize,
    /// How many stay, because nobody knows yet whether the one that asks isn't the wrong one.
    #[serde(default, skip_serializing_if = "is_none")]
    pub left: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub came: Vec<Came>,
}

/// Somebody who is in a project by an invitation from what was thrown out. Nobody sends them away unasked: the person
/// may have invited them there, before somebody else had it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Came {
    /// The number of the invitation.
    pub id: i64,
    pub person: String,
    pub project: String,
}

fn is_none(number: &usize) -> bool {
    *number == 0
}

/// One version of a file on its way to what it is, for whoever asks whose that is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// It may have had another name.
    pub path: String,
    #[serde(default)]
    pub file: Option<FileRef>,
    /// Which change brought it. None if it isn't on trunk.
    #[serde(default)]
    pub change: Option<ChangeId>,
    /// It is from whoever asks, or from an agent of theirs.
    pub is_own: bool,
    /// Its author, and the person that this one belongs to. A commit from Git belongs to nobody.
    pub by: String,
    pub of: String,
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
        let sent = Request { args: json!({ "note": "x" }), desk: Some(Desk { workspace: Some(WorkspaceId(3)), tree: hash, stamp: u64::MAX, turn: 2, edits, read: vec![Read { path: "a".into(), hash, lines: Some((1, 20)) }], stays: false, on: vec![(ChangeId(1), hash)], ..Desk::default() }), ..Request::default() };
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
        let desk = Desk { workspace: None, tree: hash, stamp: 1, turn: 2, edits, ..Desk::default() };
        let message = pack(&Request { args: json!({ "note": "x" }), desk: Some(desk), ..Request::default() }, &[(hash, data)]).unwrap();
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
