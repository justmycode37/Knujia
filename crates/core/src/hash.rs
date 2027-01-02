use crate::{Error, Result, err};
use rusqlite::ToSql;
use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;
use std::str::FromStr;

const HEX: &[u8; 16] = b"0123456789abcdef";

const HEX_VAL: [u8; 256] = {
    let mut table = [0xFFu8; 256];
    let mut i = 0u8;
    while i < 10 {
        table[(b'0' + i) as usize] = i;
        i += 1;
    }
    let mut i = 0u8;
    while i < 6 {
        table[(b'a' + i) as usize] = 10 + i;
        i += 1;
    }
    table
};

/// The SHA-256 of something. Whatever has the same hash is the same thing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    pub fn of(data: &[u8]) -> Hash {
        Hash(Sha256::digest(data).into())
    }

    /// The hash of several pieces, one after the other.
    pub fn of_parts(parts: &[&[u8]]) -> Hash {
        let mut sha = Sha256::new();
        parts.iter().for_each(|part| sha.update(part));
        Hash(sha.finalize().into())
    }

    /// Encodes the hash as 64 lowercase ASCII hex bytes on the stack.
    pub fn to_hex(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for (slot, &byte) in out.as_chunks_mut::<2>().0.iter_mut().zip(&self.0) {
            slot[0] = HEX[(byte >> 4) as usize];
            slot[1] = HEX[(byte & 15) as usize];
        }
        out
    }

    fn short_hex(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        for (slot, &byte) in out.as_chunks_mut::<2>().0.iter_mut().zip(&self.0[..6]) {
            slot[0] = HEX[(byte >> 4) as usize];
            slot[1] = HEX[(byte & 15) as usize];
        }
        out
    }

    /// Enough of it to tell things apart in a log.
    pub fn short(&self) -> String {
        let buf = self.short_hex();
        std::str::from_utf8(&buf).expect("ascii hex").to_owned()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = vec![0u8; bytes.len().checked_mul(2).expect("hex output fits in memory")];
    for (slot, &byte) in out.as_chunks_mut::<2>().0.iter_mut().zip(bytes) {
        slot[0] = HEX[(byte >> 4) as usize];
        slot[1] = HEX[(byte & 15) as usize];
    }
    String::from_utf8(out).expect("ascii hex")
}

/// Reads what [`hex`] wrote, and nothing else: two texts never mean the same.
pub fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[high, low] in pairs {
        let hi = HEX_VAL[high as usize];
        let lo = HEX_VAL[low as usize];
        if (hi | lo) >= 16 {
            return None;
        }
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn parse_bytes(text: &[u8]) -> Option<Hash> {
    let bytes: &[u8; 64] = text.try_into().ok()?;
    let mut out = [0u8; 32];
    let mut bad = 0u8;
    for (slot, &[high, low]) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        let hi = HEX_VAL[high as usize];
        let lo = HEX_VAL[low as usize];
        bad |= hi | lo;
        *slot = (hi << 4) | lo;
    }
    (bad < 16).then_some(Hash(out))
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let buf = self.to_hex();
        f.write_str(std::str::from_utf8(&buf).expect("ascii hex"))
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let buf = self.short_hex();
        f.write_str(std::str::from_utf8(&buf).expect("ascii hex"))
    }
}

impl FromStr for Hash {
    type Err = Error;
    fn from_str(text: &str) -> Result<Hash> {
        parse_bytes(text.as_bytes()).ok_or_else(|| err!("bad_input", "That is not a hash."))
    }
}

impl Serialize for Hash {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let buf = self.to_hex();
        s.serialize_str(std::str::from_utf8(&buf).expect("ascii hex"))
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Hash, D::Error> {
        struct Hex;
        impl serde::de::Visitor<'_> for Hex {
            type Value = Hash;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a 64-character lowercase hex hash")
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Hash, E> {
                parse_bytes(text.as_bytes()).ok_or_else(|| E::custom("That is not a hash."))
            }
        }
        d.deserialize_str(Hex)
    }
}

impl ToSql for Hash {
    fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
        to.assign_transient_blob(self.0)
    }
}

impl FromSql for Hash {
    fn column_result(value: ValueRef) -> FromSqlResult<Hash> {
        value.as_blob()?.try_into().map(Hash).map_err(|_| FromSqlError::InvalidType)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_read_what_they_write() {
        let hash = Hash::of(b"abc");
        assert_eq!(hash.to_string(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hash.to_string().parse::<Hash>().unwrap(), hash);
        assert_eq!(Hash::of_parts(&[b"a", b"bc"]), hash);
        assert!("xyz".parse::<Hash>().is_err());
        assert_eq!(serde_json::from_str::<Hash>(&serde_json::to_string(&hash).unwrap()).unwrap(), hash);
    }

    #[test]
    fn hash_short_and_debug_match_first_twelve_hex_chars() {
        let cases = [Hash::of(b"abc"), Hash([0; 32]), Hash([0xff; 32]), Hash(std::array::from_fn(|i| i as u8))];
        for hash in cases {
            let full = hash.to_string();
            assert_eq!(full.len(), 64);
            assert_eq!(full, hex(&hash.0));
            assert_eq!(hash.short(), &full[..12]);
            assert_eq!(format!("{hash:?}"), hash.short());
        }
    }

    #[test]
    fn hex_and_hash_parsing_reject_non_canonical_inputs() {
        assert_eq!(hex(b""), "");
        assert_eq!(unhex(b""), Some(vec![]));
        let all_bytes: Vec<u8> = (0u8..=255).collect();
        let encoded = hex(&all_bytes);
        assert_eq!(encoded.len(), 512);
        assert_eq!(unhex(encoded.as_bytes()), Some(all_bytes));

        for bad in [b"0".as_slice(), b"0a1", b"AA", b"0F", b"aG", b"gg", b" 0", b"/0", b":0", b"@0", b"`0", b"\x80\xff"] {
            assert_eq!(unhex(bad), None, "expected unhex to reject {bad:?}");
        }

        let hash = Hash::of(b"abc");
        let full = hash.to_string();
        assert!(full.to_uppercase().parse::<Hash>().is_err());
        assert!(serde_json::from_str::<Hash>(&format!("\"{}\"", full.to_uppercase())).is_err());
        for pos in [0, 1, 31, 32, 62, 63] {
            let mut mutated = full.clone().into_bytes();
            mutated[pos] = if mutated[pos].is_ascii_alphabetic() { mutated[pos].to_ascii_uppercase() } else { b'A' };
            let text = std::str::from_utf8(&mutated).unwrap();
            assert!(text.parse::<Hash>().is_err(), "uppercase at {pos} must fail");
            assert!(serde_json::from_str::<Hash>(&format!("\"{text}\"")).is_err(), "serde uppercase at {pos} must fail");
        }
        assert!(full[..63].parse::<Hash>().is_err());
        assert!(format!("{full}0").parse::<Hash>().is_err());
        assert!("".parse::<Hash>().is_err());
        for bad_json in ["123", "null", "true", "[]", "{}", "\"\"", "\"00\""] {
            assert!(serde_json::from_str::<Hash>(bad_json).is_err(), "must reject {bad_json}");
        }

        // JSON unicode escapes that decode to canonical lowercase hex still work.
        let escaped = format!("\"\\u0062{}\"", &full[1..]);
        assert_eq!(serde_json::from_str::<Hash>(&escaped).unwrap(), hash);

        // Hash works as a JSON object map key.
        let mut map = std::collections::BTreeMap::new();
        map.insert(hash, 42u32);
        let json = serde_json::to_string(&map).unwrap();
        let got: std::collections::BTreeMap<Hash, u32> = serde_json::from_str(&json).unwrap();
        assert_eq!(got, map);
    }
}
