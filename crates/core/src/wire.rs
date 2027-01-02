//! What travels between an agent's directory and the hub.
//!
//! A message is a JSON head and, behind it, the contents of files: the length of the head in four
//! bytes, the head, then all contents back to back. A message without files may be plain JSON.

use crate::ids::{ChangeId, WorkspaceId};
use crate::objects::{EMPTY_TREE, Edits, FileRef, MAX_FILE};
use crate::{Error, Hash, Result, err, fail};
use serde::de::{DeserializeOwned, DeserializeSeed, EnumAccess, IgnoredAny, MapAccess, VariantAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::Read as IoRead;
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

fn decimal_len(mut n: usize) -> usize {
    let mut len = 1;
    while n >= 10 {
        n /= 10;
        len += 1;
    }
    len
}

fn format_usize(mut n: usize, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    &buf[i..]
}

pub fn pack(head: &impl Serialize, blobs: &[(Hash, Arc<[u8]>)]) -> Result<Vec<u8>> {
    if blobs.is_empty() {
        let json = serde_json::to_vec(head)?;
        if json.first() != Some(&b'{') || json.last() != Some(&b'}') {
            fail!("bad_input", "A message head must be a JSON object.");
        }
        return Ok(json);
    }
    let mut body_bytes = 0usize;
    let mut blobs_json_bytes = 12usize;
    for (_, data) in blobs {
        body_bytes = body_bytes.checked_add(data.len()).ok_or_else(|| err!("too_large", "The message is too large."))?;
        blobs_json_bytes = blobs_json_bytes.saturating_add(70 + decimal_len(data.len()));
    }
    let mut out = Vec::with_capacity(
        body_bytes
            .saturating_add(blobs_json_bytes)
            .saturating_add(blobs.len().saturating_mul(128))
            .saturating_add(260),
    );
    out.extend_from_slice(&[0u8; 4]);
    serde_json::to_writer(&mut out, head)?;
    if out.get(4) != Some(&b'{') || out.last() != Some(&b'}') {
        fail!("bad_input", "A message head must be a JSON object.");
    }
    out.pop();
    out.reserve_exact(blobs_json_bytes.saturating_add(body_bytes));
    if out.len() > 5 {
        out.extend_from_slice(br#","blobs":["#);
    } else {
        out.extend_from_slice(br#""blobs":["#);
    }
    let mut entry = [0u8; 90];
    entry[0] = b',';
    entry[1] = b'[';
    entry[2] = b'"';
    entry[67] = b'"';
    entry[68] = b',';
    let mut digits = [0u8; 20];
    for (i, (hash, data)) in blobs.iter().enumerate() {
        entry[3..67].copy_from_slice(&hash.to_hex());
        let len_bytes = format_usize(data.len(), &mut digits);
        let end = 69 + len_bytes.len();
        entry[69..end].copy_from_slice(len_bytes);
        entry[end] = b']';
        let start = usize::from(i == 0);
        out.extend_from_slice(&entry[start..=end]);
    }
    out.extend_from_slice(b"]}");
    let json_len = out.len() - 4;
    out[..4].copy_from_slice(&u32::try_from(json_len)?.to_be_bytes());
    for (_, data) in blobs {
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// Reads JSON that somebody sent. Nothing at all is an empty object.
pub fn read<T: DeserializeOwned>(json: &[u8]) -> Result<T> {
    serde_json::from_slice(if json.is_empty() { b"{}" } else { json }).map_err(invalid)
}

fn invalid(error: serde_json::Error) -> Error {
    err!("bad_input", "The input is not valid: {error}.")
}

type SliceDeserializer<'de> = serde_json::Deserializer<serde_json::de::SliceRead<'de>>;

/// Top-level JSON key borrowed from the slice when unescaped so stripping `"blobs"` never allocates.
enum Key<'de> {
    Borrowed(&'de str),
    Owned(String),
}

impl Key<'_> {
    fn as_str(&self) -> &str {
        match self {
            Key::Borrowed(s) => s,
            Key::Owned(s) => s,
        }
    }
}

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = Key<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a field name")
            }
            fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> std::result::Result<Key<'de>, E> {
                Ok(Key::Borrowed(v))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Key<'de>, E> {
                Ok(Key::Owned(v.to_owned()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> std::result::Result<Key<'de>, E> {
                Ok(Key::Owned(v))
            }
        }
        d.deserialize_str(KeyVisitor)
    }
}

struct StripBlobsMap<'a, A> {
    map: A,
    blobs: &'a mut Option<Vec<(Hash, usize)>>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for StripBlobsMap<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> std::result::Result<Option<K::Value>, Self::Error> {
        loop {
            let Some(key) = self.map.next_key::<Key<'de>>()? else {
                return Ok(None);
            };
            if key.as_str() == "blobs" {
                *self.blobs = Some(self.map.next_value()?);
                continue;
            }
            return match key {
                Key::Borrowed(s) => seed.deserialize(serde::de::value::BorrowedStrDeserializer::new(s)).map(Some),
                Key::Owned(s) => seed.deserialize(serde::de::value::StringDeserializer::new(s)).map(Some),
            };
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> std::result::Result<V::Value, Self::Error> {
        self.map.next_value_seed(seed)
    }
}

struct StripBlobsVisitor<'a, V> {
    visitor: V,
    blobs: &'a mut Option<Vec<(Hash, usize)>>,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for StripBlobsVisitor<'_, V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.visitor.expecting(f)
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<V::Value, A::Error> {
        self.visitor.visit_map(StripBlobsMap { map, blobs: self.blobs })
    }
}

struct IgnoreHeadVisitor<'a> {
    blobs: &'a mut Option<Vec<(Hash, usize)>>,
}

impl<'de> Visitor<'de> for IgnoreHeadVisitor<'_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<(), A::Error> {
        let mut map = StripBlobsMap { map, blobs: self.blobs };
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(())
    }
}

struct EnumHeadVisitor<'a, V> {
    visitor: V,
    blobs: &'a mut Option<Vec<(Hash, usize)>>,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for EnumHeadVisitor<'_, V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.visitor.expecting(f)
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<V::Value, A::Error> {
        self.visitor.visit_enum(HeadEnumAccess { map: StripBlobsMap { map, blobs: self.blobs } })
    }
}

struct HeadEnumAccess<'a, A> {
    map: StripBlobsMap<'a, A>,
}

impl<'de, 'a, A: MapAccess<'de>> EnumAccess<'de> for HeadEnumAccess<'a, A> {
    type Error = A::Error;
    type Variant = HeadVariantAccess<'a, A>;

    fn variant_seed<V: DeserializeSeed<'de>>(mut self, seed: V) -> std::result::Result<(V::Value, Self::Variant), Self::Error> {
        let Some(variant) = self.map.next_key_seed(seed)? else {
            return Err(serde::de::Error::custom("expected enum variant"));
        };
        Ok((variant, HeadVariantAccess { map: self.map }))
    }
}

struct HeadVariantAccess<'a, A> {
    map: StripBlobsMap<'a, A>,
}

impl<'de, A: MapAccess<'de>> HeadVariantAccess<'_, A> {
    fn drain(&mut self) -> std::result::Result<(), A::Error> {
        if self.map.next_key::<IgnoredAny>()?.is_some() {
            return Err(serde::de::Error::custom("expected a single enum variant"));
        }
        Ok(())
    }
}

impl<'de, A: MapAccess<'de>> VariantAccess<'de> for HeadVariantAccess<'_, A> {
    type Error = A::Error;

    fn unit_variant(mut self) -> std::result::Result<(), Self::Error> {
        let () = self.map.next_value()?;
        self.drain()
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(mut self, seed: T) -> std::result::Result<T::Value, Self::Error> {
        let value = self.map.next_value_seed(seed)?;
        self.drain()?;
        Ok(value)
    }

    fn tuple_variant<V: Visitor<'de>>(mut self, len: usize, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        struct Seed<V>(usize, V);
        impl<'de, V: Visitor<'de>> DeserializeSeed<'de> for Seed<V> {
            type Value = V::Value;
            fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<V::Value, D::Error> {
                d.deserialize_tuple(self.0, self.1)
            }
        }
        let value = self.map.next_value_seed(Seed(len, visitor))?;
        self.drain()?;
        Ok(value)
    }

    fn struct_variant<V: Visitor<'de>>(mut self, fields: &'static [&'static str], visitor: V) -> std::result::Result<V::Value, Self::Error> {
        struct Seed<V>(&'static [&'static str], V);
        impl<'de, V: Visitor<'de>> DeserializeSeed<'de> for Seed<V> {
            type Value = V::Value;
            fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<V::Value, D::Error> {
                d.deserialize_struct("", self.0, self.1)
            }
        }
        let value = self.map.next_value_seed(Seed(fields, visitor))?;
        self.drain()?;
        Ok(value)
    }
}

/// Streams a framed JSON header directly into `T` while extracting top-level `"blobs"` without a DOM.
struct HeadDeserializer<'a, 'de> {
    de: &'a mut SliceDeserializer<'de>,
    blobs: &'a mut Option<Vec<(Hash, usize)>>,
}

impl<'de> Deserializer<'de> for HeadDeserializer<'_, 'de> {
    type Error = serde_json::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        self.de.deserialize_map(StripBlobsVisitor { visitor, blobs: self.blobs })
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> std::result::Result<V::Value, Self::Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        self.de.deserialize_map(IgnoreHeadVisitor { blobs: self.blobs })?;
        visitor.visit_unit()
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> std::result::Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> std::result::Result<V::Value, Self::Error> {
        self.de.deserialize_map(EnumHeadVisitor { visitor, blobs: self.blobs })
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct identifier
    }
}

/// Reads a message. Every content is checked against its hash.
pub fn unpack<T: DeserializeOwned>(message: &[u8]) -> Result<(T, Blobs)> {
    let broken = || err!("bad_input", "The message arrived damaged.");
    if matches!(message.first(), None | Some(b'{')) {
        return Ok((read(message)?, Blobs::new()));
    }
    let (length, rest) = message.split_first_chunk::<4>().ok_or_else(broken)?;
    let (json, mut rest) = rest.split_at_checked(u32::from_be_bytes(*length) as usize).ok_or_else(broken)?;
    if json.is_empty() {
        fail!("bad_input", "The input is not valid: missing blobs.");
    }
    let mut de = serde_json::Deserializer::from_slice(json);
    let mut list: Option<Vec<(Hash, usize)>> = None;
    let head = T::deserialize(HeadDeserializer { de: &mut de, blobs: &mut list }).map_err(invalid)?;
    de.end().map_err(invalid)?;
    let Some(list) = list else {
        fail!("bad_input", "The input is not valid: missing blobs.");
    };
    let mut blobs = Blobs::with_capacity(list.len());
    for (hash, size) in list {
        let (data, after) = rest.split_at_checked(size).ok_or_else(broken)?;
        if Hash::of(data) != hash {
            fail!("damaged", "A file arrived damaged.");
        }
        blobs.insert(hash, data.into());
        rest = after;
    }
    Ok((head, blobs))
}

/// Where each content lies inside a packed message, as `(hash, offset, size)`, without reading the
/// contents themselves. `len` is the total byte length of the message; each offset is from its start.
pub fn blob_offsets(reader: &mut impl IoRead, len: u64) -> Result<Vec<(Hash, u64, usize)>> {
    let broken = || err!("bad_input", "The message arrived damaged.");
    if len == 0 {
        return Ok(vec![]);
    }
    let mut stack = [0u8; 4096];
    let want = len.min(stack.len() as u64) as usize;
    let mut got = 0;
    while got < want {
        match reader.read(&mut stack[got..want]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(broken()),
        }
    }
    if got < want {
        return Err(broken());
    }
    if stack[0] == b'{' {
        return Ok(vec![]);
    }
    if got < 4 {
        return Err(broken());
    }
    let json_len = u32::from_be_bytes([stack[0], stack[1], stack[2], stack[3]]) as usize;
    let body_start = 4u64.checked_add(json_len as u64).ok_or_else(broken)?;
    if body_start > len || json_len as u64 > MAX_FILE {
        return Err(broken());
    }
    let owned;
    let json = if body_start <= got as u64 {
        &stack[4..4 + json_len]
    } else {
        let remaining = (4 + json_len) - got;
        let mut buf = Vec::with_capacity(json_len.min(64 << 10));
        buf.extend_from_slice(&stack[4..got]);
        if reader.by_ref().take(remaining as u64).read_to_end(&mut buf).map_err(|_| broken())? != remaining {
            return Err(broken());
        }
        owned = buf;
        &owned[..]
    };
    #[derive(Deserialize)]
    struct Head {
        blobs: Vec<(Hash, usize)>,
    }
    let head: Head = read(json)?;
    let mut at = body_start;
    let mut spans = Vec::with_capacity(head.blobs.len());
    for (hash, size) in head.blobs {
        let end = at.checked_add(size as u64).ok_or_else(broken)?;
        if end > len {
            return Err(broken());
        }
        spans.push((hash, at, size));
        at = end;
    }
    Ok(spans)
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

    #[test]
    fn blob_offsets_finds_every_content_without_reading_bodies() {
        let blobs: Vec<(Hash, Arc<[u8]>)> = [b"".as_slice(), b"hello\0world", &vec![7u8; 8192]].into_iter().map(|b| (Hash::of(b), Arc::from(b))).collect();
        // Both a small header (< 4 KiB stack buffer) and a large header (> 4 KiB heap path).
        for pad in [16usize, 6000] {
            let head = json!({ "pad": "x".repeat(pad), "nested": { "k": [1, 2, 3] } });
            let packed = pack(&head, &blobs).unwrap();
            let mut cursor = std::io::Cursor::new(&packed);
            let spans = blob_offsets(&mut cursor, packed.len() as u64).unwrap();
            assert_eq!(spans.len(), blobs.len());
            for ((hash, data), (got_hash, offset, size)) in blobs.iter().zip(spans) {
                assert_eq!(*hash, got_hash);
                let start = offset as usize;
                assert_eq!(&packed[start..start + size], &**data);
            }
            // The reader stopped right after the JSON header (or at 4 KiB stack cap), well before the 8 KiB body end.
            assert!(cursor.position() < packed.len() as u64);
        }

        // Plain JSON and empty messages carry no blobs.
        assert!(blob_offsets(&mut &b""[..], 0).unwrap().is_empty());
        assert!(blob_offsets(&mut &br#"{"a":1}"#[..], 7).unwrap().is_empty());

        // Hostile / truncated / malformed headers fail cleanly without panic or huge allocation.
        assert!(blob_offsets(&mut &[0, 0, 1][..], 3).is_err());
        assert!(blob_offsets(&mut &[0, 0, 0, 0][..], 4).is_err());
        assert!(blob_offsets(&mut &[0, 0, 0, 2, b'{', b'}'][..], 6).is_err());
        // Uppercase hex hashes are rejected, matching `Hash::from_str`.
        let upper = format!(r#"{{"blobs":[["{}",0]]}}"#, Hash::of(b"").to_string().to_uppercase());
        let upper_msg = [&(upper.len() as u32).to_be_bytes()[..], upper.as_bytes()].concat();
        assert!(blob_offsets(&mut &upper_msg[..], upper_msg.len() as u64).is_err());
        assert!(blob_offsets(&mut &[0xff, 0xff, 0xff, 0xff, b'{', b'}'][..], u64::MAX).is_err());
        assert!(blob_offsets(&mut &[0, 0, 0, 10, b'{'][..], 14).is_err());
        let packed = pack(&json!({}), &blobs).unwrap();
        assert!(blob_offsets(&mut &packed[..packed.len() - 1], (packed.len() - 1) as u64).is_err());
        // Lying len larger than actual bytes is caught.
        assert!(blob_offsets(&mut &packed[..10], packed.len() as u64).is_err());
    }

    #[test]
    fn blob_offsets_matches_unpack_on_random_corruptions() {
        let b1: Arc<[u8]> = b"first".as_slice().into();
        let b2: Arc<[u8]> = b"second-blob".as_slice().into();
        let message = pack(&Request { args: json!({ "note": "x" }), ..Request::default() }, &[(Hash::of(&b1), b1), (Hash::of(&b2), b2)]).unwrap();
        let mut seed = 19u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for _ in 0..3000 {
            let mut bytes = message.clone();
            for _ in 0..1 + below(3) {
                let at = below(bytes.len());
                match below(4) {
                    0 => bytes.truncate(at.max(1)),
                    1 => bytes[at] ^= 1 << below(8),
                    2 => bytes[at..].iter_mut().take(4).for_each(|byte| *byte = 0xff),
                    _ => bytes.splice(at..at, b"{\"blobs\":".repeat(1 + below(100))).for_each(drop),
                }
            }
            let offsets = blob_offsets(&mut &bytes[..], bytes.len() as u64);
            if let Ok((_, expected)) = unpack::<serde::de::IgnoredAny>(&bytes) {
                let spans = offsets.expect("valid unpack must have valid blob_offsets");
                let mut got = Blobs::new();
                for (hash, offset, size) in spans {
                    let start = offset as usize;
                    got.insert(hash, bytes[start..start + size].into());
                }
                assert_eq!(got, expected);
            }
        }
    }

    fn frame(head_json: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + head_json.len() + body.len());
        out.extend_from_slice(&(head_json.len() as u32).to_be_bytes());
        out.extend_from_slice(head_json);
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn pack_and_unpack_handle_edge_cases_and_serde_attributes() {
        let d1: Arc<[u8]> = b"alpha".as_slice().into();
        let d2: Arc<[u8]> = b"xyz".as_slice().into();
        let h1 = Hash::of(&d1);
        let h2 = Hash::of(&d2);

        // Empty head `{}` with and without blobs.
        let empty_plain = pack(&json!({}), &[]).unwrap();
        assert_eq!(empty_plain, b"{}");
        let (v, b) = unpack::<Value>(&empty_plain).unwrap();
        assert_eq!(v, json!({}));
        assert!(b.is_empty());

        let empty_framed = pack(&json!({}), &[(h1, d1.clone()), (h2, d2.clone())]).unwrap();
        let (v, b) = unpack::<Value>(&empty_framed).unwrap();
        assert_eq!(v, json!({}));
        assert_eq!(b.len(), 2);
        assert_eq!(b[&h1], d1);
        assert_eq!(b[&h2], d2);
        let (req, b) = unpack::<Request>(&empty_framed).unwrap();
        assert!(req.desk.is_none());
        assert_eq!(b.len(), 2);
        let (_, b) = unpack::<serde::de::IgnoredAny>(&empty_framed).unwrap();
        assert_eq!(b.len(), 2);

        // Non-object head rejected by pack.
        assert!(pack(&json!([1, 2]), &[(h1, d1.clone())]).is_err());
        assert!(pack(&json!(123), &[(h1, d1.clone())]).is_err());
        assert!(pack(&json!([1, 2]), &[]).is_err());

        // Non-object, empty, missing-blobs, bad-blobs, and trailing-garbage framed headers all fail with bad_input.
        let bad_frames = [
            frame(b"", b""),
            frame(b"{}", b""),
            frame(br#"{"a":1}"#, b""),
            frame(b"[1,2]", b""),
            frame(b"null", b""),
            frame(b"123", b""),
            frame(b"\"str\"", b""),
            frame(b"true", b""),
            frame(br#"{"blobs":null}"#, b""),
            frame(br#"{"blobs":"nope"}"#, b""),
            frame(br#"{"blobs":123}"#, b""),
            frame(br#"{"blobs":[]} trailing"#, b""),
            frame(format!(r#"{{"blobs":[["{}",3]]}}"#, h2.to_string().to_uppercase()).as_bytes(), &d2),
        ];
        for bad in &bad_frames {
            assert!(unpack::<Request>(bad).unwrap_err().is("bad_input"), "Request should reject {bad:?}");
            assert!(unpack::<Value>(bad).unwrap_err().is("bad_input"), "Value should reject {bad:?}");
            assert!(unpack::<serde::de::IgnoredAny>(bad).unwrap_err().is("bad_input"), "IgnoredAny should reject {bad:?}");
        }

        // Duplicate `"blobs"` key: last one wins.
        let dup_json = format!(r#"{{"args":{{"k":1}},"blobs":[["{h1}",5]],"blobs":[["{h2}",3]]}}"#);
        let dup_msg = frame(dup_json.as_bytes(), &d2);
        let (req, blobs) = unpack::<Request>(&dup_msg).unwrap();
        assert_eq!(req.args, json!({ "k": 1 }));
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[&h2], d2);
        let (val, blobs) = unpack::<Value>(&dup_msg).unwrap();
        assert_eq!(val, json!({ "args": { "k": 1 } }));
        assert_eq!(blobs.len(), 1);
        let (_, blobs) = unpack::<serde::de::IgnoredAny>(&dup_msg).unwrap();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[&h2], d2);

        // Escaped `"blobs"` key (`"bl\u006fbs"`) is still stripped and parsed.
        let esc_json = format!(r#"{{"args":{{"k":2}},"bl\u006fbs":[["{h2}",3]]}}"#);
        let esc_msg = frame(esc_json.as_bytes(), &d2);
        let (val, blobs) = unpack::<Value>(&esc_msg).unwrap();
        assert_eq!(val, json!({ "args": { "k": 2 } }));
        assert_eq!(blobs[&h2], d2);
        let (_, blobs) = unpack::<serde::de::IgnoredAny>(&esc_msg).unwrap();
        assert_eq!(blobs[&h2], d2);

        // Nested `"blobs"` field inside `args` is preserved intact.
        let nested_req = Request { args: json!({ "blobs": [1, 2, 3] }), ..Request::default() };
        let nested_msg = pack(&nested_req, &[(h1, d1.clone())]).unwrap();
        let (got, blobs) = unpack::<Request>(&nested_msg).unwrap();
        assert_eq!(got.args, json!({ "blobs": [1, 2, 3] }));
        assert_eq!(blobs[&h1], d1);

        // IgnoredAny still detects corrupted blob payloads.
        let mut damaged = nested_msg.clone();
        *damaged.last_mut().unwrap() ^= 0xff;
        assert!(unpack::<serde::de::IgnoredAny>(&damaged).unwrap_err().is("damaged"));

        // Trailing bytes after blob body are accepted (matching blob_offsets).
        let mut with_tail = empty_framed.clone();
        with_tail.extend_from_slice(b"extra-tail");
        let (_, blobs) = unpack::<Value>(&with_tail).unwrap();
        assert_eq!(blobs.len(), 2);
        let spans = blob_offsets(&mut &with_tail[..], with_tail.len() as u64).unwrap();
        assert_eq!(spans.len(), 2);

        // `#[serde(flatten)]`, `#[serde(tag = ...)]`, `#[serde(deny_unknown_fields)]`, `Option`, newtype, and externally-tagged enum.
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Inner {
            b: String,
        }
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Flattened {
            a: i32,
            #[serde(flatten)]
            inner: Inner,
        }
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "kind")]
        enum Tagged {
            One { x: i32 },
            Two { y: String },
        }
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Strict {
            a: i32,
        }
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Wrap(Strict);
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        enum External {
            One { x: i32 },
            Two(String),
        }

        let flat = Flattened { a: 7, inner: Inner { b: "hi".into() } };
        let packed_flat = pack(&flat, &[(h2, d2.clone())]).unwrap();
        let (got_flat, got_blobs) = unpack::<Flattened>(&packed_flat).unwrap();
        assert_eq!(got_flat, flat);
        assert_eq!(got_blobs[&h2], d2);

        // `"blobs"` placed first in JSON object still works for flatten/tagged/strict/enum.
        let blobs_first_flat = frame(format!(r#"{{"blobs":[["{h2}",3]],"a":7,"b":"hi"}}"#).as_bytes(), &d2);
        assert_eq!(unpack::<Flattened>(&blobs_first_flat).unwrap().0, flat);

        let tagged = Tagged::One { x: 99 };
        let packed_tagged = pack(&tagged, &[(h2, d2.clone())]).unwrap();
        let (got_tagged, got_blobs) = unpack::<Tagged>(&packed_tagged).unwrap();
        assert_eq!(got_tagged, tagged);
        assert_eq!(got_blobs[&h2], d2);
        let blobs_first_tagged = frame(format!(r#"{{"blobs":[["{h2}",3]],"kind":"Two","y":"ok"}}"#).as_bytes(), &d2);
        assert_eq!(unpack::<Tagged>(&blobs_first_tagged).unwrap().0, Tagged::Two { y: "ok".into() });

        let strict = Strict { a: 5 };
        let packed_strict = pack(&strict, &[(h2, d2.clone())]).unwrap();
        assert_eq!(unpack::<Strict>(&packed_strict).unwrap().0, strict);
        assert_eq!(unpack::<Option<Strict>>(&packed_strict).unwrap().0, Some(Strict { a: 5 }));
        assert_eq!(unpack::<Wrap>(&packed_strict).unwrap().0, Wrap(Strict { a: 5 }));

        let ext = External::One { x: 11 };
        let packed_ext = pack(&ext, &[(h2, d2.clone())]).unwrap();
        assert_eq!(unpack::<External>(&packed_ext).unwrap().0, ext);
        let ext2 = External::Two("hello".into());
        let packed_ext2 = pack(&ext2, &[(h2, d2.clone())]).unwrap();
        assert_eq!(unpack::<External>(&packed_ext2).unwrap().0, ext2);
        let blobs_first_ext = frame(format!(r#"{{"blobs":[["{h2}",3]],"Two":"hello"}}"#).as_bytes(), &d2);
        assert_eq!(unpack::<External>(&blobs_first_ext).unwrap().0, ext2);
        // Non-object target types fail cleanly on valid framed messages.
        assert!(unpack::<u64>(&empty_framed).unwrap_err().is("bad_input"));
        assert!(unpack::<Vec<i32>>(&empty_framed).unwrap_err().is("bad_input"));
        assert!(unpack::<()>(&empty_framed).unwrap_err().is("bad_input"));
        // Externally-tagged enum with two non-blobs keys fails cleanly.
        let two_variants = frame(format!(r#"{{"Two":"a","One":{{"x":1}},"blobs":[["{h2}",3]]}}"#).as_bytes(), &d2);
        assert!(unpack::<External>(&two_variants).unwrap_err().is("bad_input"));

        // `blob_offsets` parity with `unpack` on duplicate hash entries and large headers.
        let dup_blobs = vec![(h1, d1.clone()), (h2, d2.clone()), (h1, d1.clone())];
        let large_head = json!({ "pad": "p".repeat(6000) });
        let packed_large = pack(&large_head, &dup_blobs).unwrap();
        let spans = blob_offsets(&mut &packed_large[..], packed_large.len() as u64).unwrap();
        let (_, expected) = unpack::<Value>(&packed_large).unwrap();
        assert_eq!(spans.len(), 3);
        let mut rebuilt = Blobs::new();
        for (hash, offset, size) in spans {
            let start = offset as usize;
            rebuilt.insert(hash, packed_large[start..start + size].into());
        }
        assert_eq!(rebuilt, expected);
    }

    #[test]
    #[ignore]
    fn bench_wire_and_hash() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn median_of_5(mut f: impl FnMut()) -> Duration {
            f(); // warmup
            let mut times = [Duration::ZERO; 5];
            for slot in &mut times {
                let start = Instant::now();
                f();
                *slot = start.elapsed();
            }
            times.sort();
            times[2]
        }

        const N_FILES: usize = 10_000;
        let mut files = BTreeMap::new();
        let mut blobs = Vec::with_capacity(N_FILES);
        for i in 0..N_FILES {
            let content = format!("// file {i}\npub fn f_{i}() -> usize {{ {i} }}\n");
            let data: Arc<[u8]> = content.as_bytes().into();
            let hash = Hash::of(&data);
            files.insert(format!("crates/mod_{:02}/src/file_{i:04}.rs", i / 100), Some(FileRef { kind: Kind::File, hash }));
            blobs.push((hash, data));
        }
        let mv = Move {
            workspace: Some(WorkspaceId(7)),
            tree: Hash::of(b"root-tree"),
            on: Some((ChangeId(42), Hash::of(b"change-42"))),
            files,
            left_out: BTreeMap::new(),
        };

        let pack_dur = median_of_5(|| {
            let out = pack(black_box(&mv), black_box(&blobs)).unwrap();
            black_box(out);
        });

        let packed = pack(&mv, &blobs).unwrap();
        let unpack_dur = median_of_5(|| {
            let (got, got_blobs) = unpack::<Move>(black_box(&packed)).unwrap();
            assert_eq!(got.files.len(), N_FILES);
            assert_eq!(got_blobs.len(), N_FILES);
            black_box((got, got_blobs));
        });

        const N_HASHES: usize = 100_000;
        let hashes: Vec<Hash> = (0u32..N_HASHES as u32).map(|i| Hash::of(&i.to_le_bytes())).collect();
        let hash_roundtrip_dur = median_of_5(|| {
            let encoded = serde_json::to_vec(black_box(&hashes)).unwrap();
            let decoded: Vec<Hash> = serde_json::from_slice(black_box(&encoded)).unwrap();
            assert_eq!(decoded.len(), N_HASHES);
            black_box(decoded);
        });

        let blob_256kb: Vec<u8> = (0usize..(256 << 10)).map(|i| (i.wrapping_mul(31) ^ (i >> 3)) as u8).collect();
        let hex_dur = median_of_5(|| {
            let encoded = crate::hash::hex(black_box(&blob_256kb));
            assert_eq!(encoded.len(), 512 << 10);
            black_box(encoded);
        });

        println!("pack_10k_files_header:     {:>8.3} ms ({} bytes)", pack_dur.as_secs_f64() * 1e3, packed.len());
        println!("unpack_10k_files_header:   {:>8.3} ms", unpack_dur.as_secs_f64() * 1e3);
        println!("hash_serde_roundtrip_100k: {:>8.3} ms", hash_roundtrip_dur.as_secs_f64() * 1e3);
        println!("hex_256kb_blob:            {:>8.3} ms ({:.1} us)", hex_dur.as_secs_f64() * 1e3, hex_dur.as_secs_f64() * 1e6);
    }
}
