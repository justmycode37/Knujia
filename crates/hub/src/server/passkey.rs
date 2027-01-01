//! Passkeys: a person proves with one touch that they have a key which never leaves their device. The
//! browser brings the public one in a form that needs no reading, so this is a comparison of a few bytes
//! and one signature.

use knujia_core::{Hash, Result, err};
use ring::signature::{ECDSA_P256_SHA256_ASN1, ED25519, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey, VerificationAlgorithm};
use serde::{Deserialize, Deserializer};

/// Bytes, sent as hex.
#[derive(Clone, Debug, PartialEq)]
pub struct Bytes(pub Vec<u8>);

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        let text = String::deserialize(d)?;
        let (pairs, rest) = text.as_bytes().as_chunks::<2>();
        let digit = |c: u8| (c as char).to_digit(16).map(|digit| digit as u8);
        let bytes: Option<Vec<u8>> = pairs.iter().map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?)).collect();
        bytes.filter(|_| rest.is_empty()).map(Bytes).ok_or_else(|| serde::de::Error::custom("this is no hex"))
    }
}

/// What a browser sends when it has made a passkey.
#[derive(Debug, Deserialize)]
pub struct Made {
    pub id: Bytes,
    /// The public key, as `getPublicKey()` gives it.
    pub key: Bytes,
    client: Bytes,
    auth: Bytes,
}

/// What a browser sends when somebody has used one.
#[derive(Debug, Deserialize)]
pub struct Used {
    pub id: Bytes,
    client: Bytes,
    auth: Bytes,
    signature: Bytes,
}

/// The kinds of keys that devices make, by how their public form begins: that of the phones and computers of
/// Apple, Google and most others, that of some sticks, and that of Windows, which has 2048 bits. The rest of
/// it is the key.
static KINDS: [(&[u8], usize, &dyn VerificationAlgorithm); 3] = [
    (&[0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00], 65, &ECDSA_P256_SHA256_ASN1),
    (&[0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00], 32, &ED25519),
    (&[0x30, 0x82, 0x01, 0x22, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00, 0x03, 0x82, 0x01, 0x0f, 0x00], 270, &RSA_PKCS1_2048_8192_SHA256),
];

/// The person has shown the device who they are, and not only touched it.
const PRESENT: u8 = 1;
const VERIFIED: u8 = 4;

fn wrong(why: &str) -> knujia_core::Error {
    err!("wrong_passkey", "This passkey didn't work: {why}.").status(403).next("Try it again.")
}

/// Whether what the browser says and signs is meant for this hub, for this moment and for this purpose.
///
/// A challenge is written in hex, and its length can be divided by four, so it is base64url too. The page gives
/// the browser what that stands for, and the browser, which writes base64url, says the same letters again.
fn is_for_us(client: &Bytes, auth: &Bytes, what: &str, challenge: &str, origin: &str) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Client {
        r#type: String,
        challenge: String,
        origin: String,
        #[serde(default)]
        cross_origin: bool,
    }
    let said: Client = serde_json::from_slice(&client.0).map_err(|_| wrong("the browser sent something else"))?;
    if said.r#type != what || said.challenge != challenge {
        return Err(wrong("it was for something else"));
    }
    if said.origin != origin || said.cross_origin || auth.0.get(..32) != Some(&name_hash(origin).0[..]) {
        return Err(wrong("it belongs to another website"));
    }
    if auth.0.get(32).is_none_or(|flags| flags & (PRESENT | VERIFIED) != PRESENT | VERIFIED) || auth.0.len() < 37 {
        return Err(wrong("the device didn't check who you are"));
    }
    Ok(())
}

/// The name of the hub that its passkeys are bound to: without the port. An origin has a name and maybe a port
/// and nothing else, `Server::publish` sees to that: no address in brackets, no slash at the end.
pub fn name(origin: &str) -> &str {
    let host = origin.split_once("://").map_or(origin, |(_, host)| host);
    host.rsplit_once(':').map_or(host, |(name, _)| name)
}

fn name_hash(origin: &str) -> Hash {
    Hash::of(name(origin).as_bytes())
}

fn kind(key: &[u8]) -> Result<(&[u8], &'static dyn VerificationAlgorithm)> {
    KINDS
        .iter()
        .find_map(|(begin, length, algorithm)| Some((key.strip_prefix(*begin).filter(|key| key.len() == *length)?, *algorithm)))
        .ok_or_else(|| wrong("its key is none of P-256, Ed25519 and RSA with 2048 bits").next("Make it on another device, or with another program for passkeys."))
}

/// Whether a new passkey can be kept. `challenge` is what we have given the browser for it, once. Nobody signs
/// anything here: who has it is shown when it is used.
pub fn check_new(made: &Made, challenge: &str, origin: &str) -> Result<()> {
    is_for_us(&made.client, &made.auth, "webauthn.create", challenge, origin)?;
    kind(&made.key.0)?;
    // More than any device uses, and it is what we look it up by.
    if made.id.0.is_empty() || made.id.0.len() > 1023 {
        return Err(wrong("it has no name"));
    }
    Ok(())
}

/// Whether whoever has the key that belongs to `key` has just agreed to come in.
///
/// Devices may also count how often a key was used, to show a copy of it. We don't look: keys that are on
/// several devices always say 0, those that count are in a chip that doesn't give them away, and whoever had
/// a copy and came first would shut out the person instead.
pub fn check(used: &Used, key: &[u8], challenge: &str, origin: &str) -> Result<()> {
    is_for_us(&used.client, &used.auth, "webauthn.get", challenge, origin)?;
    let (key, algorithm) = kind(key)?;
    let signed = [&used.auth.0[..], &Hash::of(&used.client.0).0].concat();
    UnparsedPublicKey::new(algorithm, key).verify(&signed, &used.signature.0).map_err(|_| wrong("the signature is wrong"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};

    const ORIGIN: &str = "https://hub.example";
    const CHALLENGE: &str = "00112233445566778899aabbccddeeff0011223344556677";

    fn said(what: &str, challenge: &str, origin: &str) -> Bytes {
        Bytes(format!(r#"{{"type":"{what}","challenge":"{challenge}","origin":"{origin}"}}"#).into_bytes())
    }

    fn device(name: &str, flags: u8) -> Bytes {
        Bytes([&Hash::of(name.as_bytes()).0[..], &[flags, 0, 0, 0, 0]].concat())
    }

    fn signed(client: &Bytes, auth: &Bytes) -> Vec<u8> {
        [&auth.0[..], &Hash::of(&client.0).0].concat()
    }

    fn hex(text: &str) -> Bytes {
        serde_json::from_value(text.into()).unwrap()
    }

    #[test]
    fn a_passkey_of_each_kind_lets_its_person_in() {
        let random = SystemRandom::new();
        let (client, auth) = (said("webauthn.get", CHALLENGE, ORIGIN), device("hub.example", 5));
        let phone = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
        let phone = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, phone.as_ref(), &random).unwrap();
        let stick = Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&random).unwrap().as_ref()).unwrap();
        let message = signed(&client, &auth);
        // ring makes no keys of the third kind, so this one is from OpenSSL, for these very words.
        let windows = "3082010a0282010100e3fdd7ac8fde78f67923d622fbf96aa5c0b675483e8b0923bac67d2a6203a0005b22d703453878cd85537983da7d408f308e4bf07b68b8bbd8d3572c4356890c80b9f79fdf2d83cc73f398f271587278f8fd42e3717abd75dbc65b1694e7fd980272a9bc43065ced389520a7bd3c5caa18c02ad53269a9cc6658a82da711aeb761bce300d7144591bb9be0becebbefc688db4286b22ff34aaab64dba39f6415015bd15506f2c74bad82418d3c3dea7b52c958f37cd96938720ccd2b299c1da0c4a22fbc94c88a565da9c241cb52416e6e8a0fdc159cbc6e28ada707be0030733e5a63ad40e5ce1dcc53e285f1aa5771bcb5171693dcb1c3c402bcf400fd04b0d0203010001";
        let by_windows = "9880578f863eb9d1c47350f13a89b7145ea56292380db8870ec01a64fef1e0a374d931309fd5bb9d4c902d68eb0d699181330a59661d417d1ecbdfcd8f70feaaf0979f80cc034f9b978fabb186685598777d060c285074ecc1d7952e45bb047f24259d99fb66dfc9b50769820ebc2593593d7e4c609275672ef3bc67f2edb1d4603f1bf6b32ebe984734b41e77f6df1e465cbc4e3d2dac76c424e46e808264c5ab01f12f847f4ce66e25735653a538a4b113270202ad00e64ff102672cd28dc0235a2f8e2b50218b17095ce945a2071e1365c751411195e3fea392d6a116638ae54458fec086daebde6e39e3b3bfef4cc66a881a3a0e60581e865583985c5526";
        let keys = [phone.public_key().as_ref().to_vec(), stick.public_key().as_ref().to_vec(), hex(windows).0];
        let signatures = [phone.sign(&random, &message).unwrap().as_ref().to_vec(), stick.sign(&message).as_ref().to_vec(), hex(by_windows).0];
        for (n, ((begin, ..), (key, signature))) in KINDS.iter().zip(keys.iter().zip(signatures)).enumerate() {
            let key = [begin, &key[..]].concat();
            let made = |auth| Made { id: Bytes(vec![1]), key: Bytes(key.clone()), client: said("webauthn.create", CHALLENGE, ORIGIN), auth };
            check_new(&made(device("hub.example", 0x45)), CHALLENGE, ORIGIN).unwrap();
            let mut used = Used { id: Bytes(vec![1]), client: client.clone(), auth: auth.clone(), signature: Bytes(signature) };
            check(&used, &key, CHALLENGE, ORIGIN).unwrap_or_else(|e| panic!("{n}: {e:?}"));
            // One other bit anywhere, and it isn't them.
            used.auth.0[36] ^= 1;
            assert!(check(&used, &key, CHALLENGE, ORIGIN).is_err_and(|e| e.message.contains("signature")), "{n}");
            used.auth.0[36] ^= 1;
            let last = used.signature.0.len() - 1;
            used.signature.0[last] ^= 1;
            check(&used, &key, CHALLENGE, ORIGIN).unwrap_err();
        }
    }

    /// Recorded in Chrome 2026 with its virtual device, by the code of our own page.
    #[test]
    fn what_a_real_browser_sends_is_understood() {
        let origin = "http://localhost:54718";
        let made: Made = serde_json::from_str(
            r#"{"id":"f83e46a10fb82f18ebf360be0badaf710923e5039d464e43f75478fa790de97a","key":"3059301306072a8648ce3d020106082a8648ce3d03010703420004ae6ed7ac2a86cb0a661a11169ff40a5049ea90756abc963240e26efa1c6f9e80f402ff74a46cbbd30319e99ec4a56735e400b7f6b8389ea343a796645e478b8d","client":"7b2274797065223a22776562617574686e2e637265617465222c226368616c6c656e6765223a22303031313232333334343535363637373838393961616262636364646565666630303131323233333434353536363737222c226f726967696e223a22687474703a2f2f6c6f63616c686f73743a3534373138222c2263726f73734f726967696e223a66616c73657d","auth":"49960de5880e8c687434170f6476605b8fe4aeb9a28632c7995cf3ba831d97634500000001010203040506070801020304050607080020f83e46a10fb82f18ebf360be0badaf710923e5039d464e43f75478fa790de97aa5010203262001215820ae6ed7ac2a86cb0a661a11169ff40a5049ea90756abc963240e26efa1c6f9e80225820f402ff74a46cbbd30319e99ec4a56735e400b7f6b8389ea343a796645e478b8d"}"#,
        )
        .unwrap();
        let used: Used = serde_json::from_str(
            r#"{"id":"f83e46a10fb82f18ebf360be0badaf710923e5039d464e43f75478fa790de97a","client":"7b2274797065223a22776562617574686e2e676574222c226368616c6c656e6765223a22303031313232333334343535363637373838393961616262636364646565666630303131323233333434353536363737222c226f726967696e223a22687474703a2f2f6c6f63616c686f73743a3534373138222c2263726f73734f726967696e223a66616c73657d","auth":"49960de5880e8c687434170f6476605b8fe4aeb9a28632c7995cf3ba831d97630500000002","signature":"3045022100ce21d302b6b8adef58126ade7ba1f7d71a5321234dba0b2bde59f6a0633c2b3e022030fbe6e86a3fe05681fff6ee0900d6a54e3c61420a02f85a869d35a124517896"}"#,
        )
        .unwrap();
        check_new(&made, CHALLENGE, origin).unwrap();
        assert_eq!(made.id, used.id);
        check(&used, &made.key.0, CHALLENGE, origin).unwrap();
        check(&used, &made.key.0, &CHALLENGE.replace('7', "8"), origin).unwrap_err();
    }

    #[test]
    fn a_passkey_is_good_for_one_website_one_moment_and_one_purpose() {
        let stick = Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap().as_ref()).unwrap();
        let key = [KINDS[1].0, stick.public_key().as_ref()].concat();
        let get = "webauthn.get";
        let elsewhere = "https://evil.example";
        let framed = Bytes(format!(r#"{{"type":"{get}","challenge":"{CHALLENGE}","origin":"{ORIGIN}","crossOrigin":true}}"#).into_bytes());
        let ours = device("hub.example", 5);
        // Each of them is signed as it should be.
        let cases = [
            (said(get, CHALLENGE, ORIGIN), ours.clone(), None),
            (said("webauthn.create", CHALLENGE, ORIGIN), ours.clone(), Some("something else")),
            (said(get, &CHALLENGE.replace('0', "1"), ORIGIN), ours.clone(), Some("something else")),
            (said(get, "", ORIGIN), ours.clone(), Some("something else")),
            (said(get, CHALLENGE, elsewhere), ours.clone(), Some("another website")),
            (said(get, CHALLENGE, "http://hub.example"), ours.clone(), Some("another website")),
            (said(get, CHALLENGE, "https://hub.example:8443"), ours.clone(), Some("another website")),
            (framed, ours.clone(), Some("another website")),
            (said(get, CHALLENGE, ORIGIN), device("evil.example", 5), Some("another website")),
            (said(get, CHALLENGE, ORIGIN), device("hub.example", 1), Some("who you are")),
            (said(get, CHALLENGE, ORIGIN), device("hub.example", 4), Some("who you are")),
            (said(get, CHALLENGE, ORIGIN), Bytes(ours.0[..32].to_vec()), Some("who you are")),
            (said(get, CHALLENGE, ORIGIN), Bytes(ours.0[..36].to_vec()), Some("who you are")),
            (said(get, CHALLENGE, ORIGIN), Bytes(vec![]), Some("another website")),
            (Bytes(b"{".to_vec()), ours, Some("something else")),
        ];
        for (client, auth, why) in cases {
            let signature = Bytes(stick.sign(&signed(&client, &auth)).as_ref().to_vec());
            let done = check(&Used { id: Bytes(vec![1]), client: client.clone(), auth, signature }, &key, CHALLENGE, ORIGIN);
            let client = String::from_utf8_lossy(&client.0);
            match why {
                None => done.unwrap(),
                Some(why) => assert!(done.as_ref().is_err_and(|e| e.is("wrong_passkey") && e.message.contains(why)), "{client}: {done:?}"),
            }
        }
    }

    #[test]
    fn a_key_of_no_known_kind_is_not_kept() {
        let made = |id: Vec<u8>, key: Vec<u8>| Made { id: Bytes(id), key: Bytes(key), client: said("webauthn.create", CHALLENGE, ORIGIN), auth: device("hub.example", 0x45) };
        let good = [KINDS[1].0, &[7; 32]].concat();
        check_new(&made(vec![1], good.clone()), CHALLENGE, ORIGIN).unwrap();
        for (id, key) in [(vec![1], vec![]), (vec![1], good[..43].to_vec()), (vec![1], [&good[..], &[0]].concat()), (vec![1], vec![0; 44]), (vec![], good.clone()), (vec![1; 1024], good)] {
            check_new(&made(id, key), CHALLENGE, ORIGIN).unwrap_err();
        }
        let e = check_new(&made(vec![1], vec![0; 44]), CHALLENGE, ORIGIN).unwrap_err();
        assert!(e.message.contains("none of P-256, Ed25519 and RSA with 2048 bits"), "{e:?}");
    }

    #[test]
    fn a_hub_is_known_by_its_name_alone() {
        for (origin, known) in [("https://hub.example", "hub.example"), ("https://hub.example:8443", "hub.example"), ("http://localhost:7420", "localhost")] {
            assert_eq!(name(origin), known);
        }
        for text in ["0", "0g", "é", "+1"] {
            serde_json::from_value::<Bytes>(text.into()).unwrap_err();
        }
        assert_eq!((hex("00fF"), hex("")), (Bytes(vec![0, 255]), Bytes(vec![])));
    }
}
