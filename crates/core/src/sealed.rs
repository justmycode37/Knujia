//! Files that only the people of a project can read, such as a `.env`. The hub, a mirror and whoever looks
//! at a public project get them sealed, and only computers of the project have the key.
//!
//! A sealed `.env` is still a text with one line for each name, so it is merged, compared and taken back
//! like every other file: `STRIPE_KEY=sealed:<which key>:<hex>`. Where it isn't certain what is
//! the name, the line is sealed as a whole. Other files with secrets are one sealed text.
//!
//! A line only gets another text when its value changes. So a new key of the project changes no file, two
//! agents who write the same get the same, and what a project has in the open stays readable.

use crate::diff::lines;
use crate::hash::{hex, unhex};
use crate::merge::is_marker;
use crate::objects::{FileRef, Kind, Source};
use crate::{Result, err, fail};
use ring::{aead, hkdf, hmac};
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// No file with secrets is larger. All of it is read again and again.
pub const MOST: usize = 256 << 10;
/// Nobody has written more than that by hand, and merging would take too long.
const MOST_LINES: usize = 5000;
/// Values are filled up to a multiple of this, so that their length says little.
const BLOCK: usize = 32;
const NONCE: usize = 12;
/// How long the name of a key is. It is a part of its hash, and nobody finds another key with the same.
const NAME: usize = 32;

const SEALED: &[u8] = b"sealed:";
/// What everybody else reads instead of a value, and instead of one that isn't the same as before.
const STAND_IN: &[u8] = b"sealed";
const ANEW: &[u8] = b"sealed anew";
/// What a comment is bound to, because no variable is called that. A line without a name is bound to nothing.
const COMMENT: &[u8] = b"#";
/// A whole file, so that nobody can put one into a `.env` as if it were a line.
const WHOLE: &[u8] = b"=";

/// The keys that a project has had, the newest last. It gets another one when somebody has to go.
#[derive(Default)]
pub struct Keys {
    here: Vec<Key>,
    /// What all of them are called, also those that this computer doesn't have.
    all: Vec<String>,
}

struct Key {
    name: String,
    seal: aead::LessSafeKey,
    mix: hmac::Key,
}

impl Key {
    fn new(secret: &[u8; 32]) -> Key {
        let root = hkdf::Salt::new(hkdf::HKDF_SHA256, b"knujia sealed files").extract(secret);
        let short = "both are as long as one hash";
        let mix = hmac::Key::from(root.expand(&[b"mix"], hmac::HMAC_SHA256).expect(short));
        let seal = aead::UnboundKey::from(root.expand(&[b"seal"], &aead::CHACHA20_POLY1305).expect(short));
        // Everything else that is mixed has a zero byte in it.
        Key { name: hex(&hmac::sign(&mix, b"name").as_ref()[..NAME / 2]), seal: aead::LessSafeKey::new(seal), mix }
    }

    /// Drawn from the value instead of at random (as in SIV), so it only comes again with the same value
    /// under the same name.
    fn nonce(&self, name: &[u8], value: &[u8]) -> [u8; NONCE] {
        let mut mix = hmac::Context::with_key(&self.mix);
        [name, &[0], value].into_iter().for_each(|part| mix.update(part));
        *mix.sign().as_ref().first_chunk().expect("it is longer")
    }

    fn seal(&self, name: &[u8], value: &[u8]) -> Vec<u8> {
        let mut data = [value, &[0x80]].concat();
        data.resize(data.len().next_multiple_of(BLOCK), 0);
        let nonce = self.nonce(name, &data);
        self.seal.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(name), &mut data).expect("it is much shorter than 256 GB");
        [SEALED, self.name.as_bytes(), b":", hex(&nonce).as_bytes(), hex(&data).as_bytes()].concat()
    }

    fn open(&self, name: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let bytes = unhex(sealed)?;
        let (nonce, data) = bytes.split_first_chunk::<NONCE>()?;
        let mut data = data.to_vec();
        let value = self.seal.open_in_place(aead::Nonce::assume_unique_for_key(*nonce), aead::Aad::from(name), &mut data).ok()?;
        let end = value.iter().rposition(|c| *c != 0).filter(|end| value[*end] == 0x80)?;
        (self.nonce(name, value) == *nonce).then(|| value[..end].to_vec())
    }
}

impl Keys {
    pub fn new(secrets: &[[u8; 32]]) -> Keys {
        Keys { here: secrets.iter().map(Key::new).collect(), all: vec![] }
    }

    /// As the project knows them. What is sealed with one of these and can't be opened is real, and waits for
    /// its key. What says that it is sealed with any other is nonsense.
    pub fn of(self, all: Vec<String>) -> Keys {
        Keys { all, ..self }
    }

    pub fn is_empty(&self) -> bool {
        self.here.is_empty()
    }

    /// What the key is called that everything new is sealed with.
    pub fn newest(&self) -> Option<&str> {
        self.here.last().map(|key| &*key.name)
    }

    /// What a file is in the project. What was in the same line `before` stays as it was there: sealed with an
    /// older key, or in the open. Everything else is sealed with the newest one, also in a file that was all
    /// in the open. `is_env` says that it has lines with names. So has one that was sealed line by line before.
    pub fn seal(&self, is_env: bool, data: &[u8], before: &[u8]) -> Result<Vec<u8>> {
        let Some(key) = self.here.last() else { fail!("no_key", "It doesn't have the project's key yet") };
        if data.len() > MOST {
            fail!("too_large", "It is larger than {} KB, which is too much for a file with secrets", MOST >> 10);
        }
        if self.open(before, b"").is_ok_and(|was| was == data) {
            return Ok(before.into());
        }
        let in_lines = is_env || !as_whole(before) && lines(before).into_iter().any(|line| Sealed::of(line).is_some());
        if !in_lines || lines(data).len() > MOST_LINES {
            return Ok(key.seal(WHOLE, data));
        }
        let (known, said) = (self.known(before), said(data));
        let text = rewrite(data, |name, value, out| {
            let hash = if name == COMMENT { COMMENT } else { b"" };
            let bare = value.strip_prefix(hash).unwrap_or(value);
            let known = known.get(&(name.into(), value.into()));
            // Whoever writes "sealed" means the value that was there.
            if is_open(name, value, &said) && (known.is_none() || !is_placeholder(value)) {
                out.extend_from_slice(value);
            } else if let Some(text) = known {
                out.extend_from_slice(text);
            } else if bare.starts_with(SEALED) && self.open_one(name, bare).is_ok() {
                out.extend_from_slice(value);
            } else {
                out.extend([hash, &key.seal(name, value)].concat());
            }
        });
        // With a single line, it would look like one that is sealed as a whole.
        Ok(if as_whole(&text) { key.seal(WHOLE, data) } else { text })
    }

    /// The text of each value that a file has, by its name. Whoever has written "sealed" instead of a value
    /// has only seen that, and means whatever it is.
    fn known(&self, text: &[u8]) -> HashMap<(Vec<u8>, Vec<u8>), Vec<u8>> {
        let (mut known, mut open) = (HashMap::new(), HashMap::<_, HashSet<_>>::new());
        if as_whole(text) {
            return known;
        }
        for line in lines(text) {
            if let Some(Sealed { name, token, .. }) = Sealed::of(line) {
                let text = [if name == COMMENT { COMMENT } else { b"" }, token].concat();
                let value = self.open_one(name, token).unwrap_or_else(|_| stand_in(name));
                known.extend([STAND_IN.into(), ANEW.into(), value].map(|value| ((name.to_vec(), value), text.clone())));
            }
        }
        parts(text).into_iter().for_each(|(name, value)| _ = open.entry(name.to_vec()).or_default().insert(value.to_vec()));
        for (name, values) in open {
            // Of several, somebody could be trying which one it is.
            if name.is_empty() || name == COMMENT || values.len() == 1 {
                known.extend(values.into_iter().filter(|value| Sealed::of(value).is_none()).map(|value| ((name.clone(), value.clone()), value)));
            }
        }
        known
    }

    /// What the file is on a computer of the project. A line that is damaged costs only itself, and no value that
    /// is `here` already: it keeps that one. Where it isn't certain which one that is, all of the file waits.
    pub fn open(&self, text: &[u8], here: &[u8]) -> Result<Vec<u8>> {
        if as_whole(text) {
            return self.open_one(WHOLE, text);
        }
        let here = LazyCell::new(|| {
            let mut all = HashMap::<_, Vec<_>>::new();
            parts(here).into_iter().for_each(|(name, value)| all.entry(name).or_default().push(value));
            all
        });
        let (mut out, mut has_key, mut lacks) = (vec![], false, None);
        for line in lines(text) {
            let Some(Sealed { start, name, token, end }) = Sealed::of(line) else {
                out.extend_from_slice(line);
                continue;
            };
            let key = read_token(token).map(|(key, _)| key);
            has_key |= key.is_some_and(|key| self.find(key).is_some());
            let value = match self.open_one(name, token) {
                Err(e) if e.is("no_key") && self.all.iter().any(|name| Some(name.as_bytes()) == key) => return Err(e),
                Err(e) => {
                    let value = match here.get(name).map(Vec::as_slice) {
                        None => stand_in(name),
                        Some(values) if values.contains(&&*stand_in(name)) => stand_in(name),
                        Some([value]) if is_name(name) => value.to_vec(),
                        _ => return Err(e),
                    };
                    lacks = lacks.or(Some(e).filter(|e| e.is("no_key")));
                    value
                }
                Ok(value) => value,
            };
            out.extend([start, &value, end].concat());
        }
        // Then it is more likely that this computer knows too little.
        lacks.filter(|_| !has_key).map_or(Ok(out), Err)
    }

    fn find(&self, name: &[u8]) -> Option<&Key> {
        self.here.iter().find(|key| key.name.as_bytes() == name)
    }

    fn open_one(&self, name: &[u8], token: &[u8]) -> Result<Vec<u8>> {
        let damaged = || err!("damaged", "It can't be opened: what the project has is damaged");
        let (key, sealed) = read_token(token).ok_or_else(damaged)?;
        let Some(key) = self.find(key) else {
            fail!("no_key", "This computer doesn't have the key yet that it is sealed with");
        };
        key.open(name, sealed).ok_or_else(damaged)
    }
}

/// What a computer reads where something is damaged.
fn stand_in(name: &[u8]) -> Vec<u8> {
    if name == COMMENT { b"# damaged".into() } else { STAND_IN.into() }
}

/// A line of a file with something sealed in it: what stands before that, and what comes after it.
struct Sealed<'a> {
    start: &'a [u8],
    name: &'a [u8],
    token: &'a [u8],
    end: &'a [u8],
}

impl Sealed<'_> {
    fn of(line: &[u8]) -> Option<Sealed<'_>> {
        let (text, end) = line.split_at(line.strip_suffix(b"\n").unwrap_or(line).len());
        if text.starts_with(SEALED) {
            return Some(Sealed { start: b"", name: b"", token: text, end });
        }
        // The value of a comment is all of it.
        if let Some(token) = text.strip_prefix(COMMENT).filter(|rest| rest.starts_with(SEALED)) {
            return Some(Sealed { start: b"", name: COMMENT, token, end });
        }
        let (name, token) = assignment(text).filter(|(_, value)| value.starts_with(SEALED))?;
        Some(Sealed { start: &text[..text.len() - token.len()], name, token, end })
    }
}

/// The names with their values of which whoever writes this file says that everybody may read them, in a comment
/// such as `# public: PORT=3000`. The value has to stand there as well: the comment may come from somebody who
/// waits for the next one. Of several for one name, somebody could be trying which one it is.
pub(crate) fn said(text: &[u8]) -> HashMap<&[u8], &[u8]> {
    said_of(&parts(text))
}

pub(crate) fn said_of<'a>(parts: &[(&'a [u8], &'a [u8])]) -> HashMap<&'a [u8], &'a [u8]> {
    let mut said = HashMap::<_, HashSet<_>>::new();
    for (name, value) in parts.iter().filter(|(name, _)| *name == COMMENT).filter_map(|(_, line)| public(line)) {
        said.entry(name).or_default().insert(value);
    }
    if said.is_empty() {
        return HashMap::new();
    }
    let real: HashSet<_> = parts
        .iter()
        .filter(|(name, _)| said.contains_key(name))
        .filter_map(|(name, value)| Some((*name, plain(value)?)))
        .filter(|(_, value)| !is_placeholder(value))
        .collect();
    said.into_iter().filter(|(_, values)| values.len() == 1).flat_map(|(name, values)| values.into_iter().map(move |value| (name, value))).filter(|pair| real.contains(pair)).collect()
}

/// What `# public: PORT=3000` says, wherever it stands: lines that are merged don't stay next to each other.
fn public(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let line = Some(line.trim_ascii_end()).filter(|line| !line.contains(&b'\r'))?;
    let said = line.trim_ascii_start().strip_prefix(COMMENT)?.trim_ascii_start().strip_prefix(b"public:")?;
    assignment(said).map(|(name, value)| (name, value.trim_ascii()))
}

/// Whether a value may stand there for everybody.
pub(crate) fn is_open(name: &[u8], value: &[u8], said: &HashMap<&[u8], &[u8]>) -> bool {
    let is_said = |(name, value): (&[u8], &[u8])| said.get(name) == Some(&value);
    match name {
        b"" => false,
        COMMENT => !said.is_empty() && public(value).is_some_and(is_said),
        name => {
            is_placeholder(value)
                || (is_in_browsers(name) && plain(value).is_some())
                || (!said.is_empty() && plain(value).is_some_and(|value| is_said((name, value))))
        }
    }
}

/// A value that is one text and nothing else. Behind a space, a `#` or a `;` somebody may have put an old key or
/// the next variable, and a quote that doesn't end takes in what somebody adds to the file later.
fn plain(value: &[u8]) -> Option<&[u8]> {
    let text = value.trim_ascii();
    let inside = b"\"'`".iter().find_map(|quote| text.strip_prefix(&[*quote])?.strip_suffix(&[*quote]));
    let is_bad = |c: &u8| b"\"'`\\".contains(c) || c.is_ascii_control() || inside.is_none() && b" #;".contains(c);
    (!value.contains(&b'\n') && !inside.unwrap_or(text).iter().any(is_bad)).then_some(text)
}

/// What frameworks build into the page that every visitor gets.
fn is_in_browsers(name: &[u8]) -> bool {
    [&b"NEXT_PUBLIC_"[..], b"VITE_", b"REACT_APP_", b"PUBLIC_", b"EXPO_PUBLIC_", b"NUXT_PUBLIC_", b"GATSBY_"].iter().any(|start| name.starts_with(start))
}

/// Whether a file may leave a computer: nothing can be read in it that couldn't be read `before`, except
/// what somebody says is for everybody.
pub fn is_sealed(text: &[u8], before: &[u8]) -> bool {
    fn bare<'a>((name, value): (&'a [u8], &'a [u8])) -> (&'a [u8], &'a [u8]) {
        (name, value.trim_ascii_end())
    }
    let (now, before): (_, HashSet<_>) = (parts(text), parts(before).into_iter().map(bare).collect());
    let said = said_of(&now);
    now.into_iter().all(|(name, value)| {
        let token = value.strip_prefix(if name == COMMENT { COMMENT } else { b"" }).unwrap_or(value);
        read_token(token).is_some() || is_open(name, value, &said) || before.contains(&bare((name, value)))
    })
}

/// What everybody may see of a sealed file: its names, and what stands in the open. Also which values
/// aren't what they were `before`.
pub fn names(text: &[u8], before: &[u8]) -> Vec<u8> {
    let was: HashMap<_, _> = lines(before).into_iter().filter_map(Sealed::of).map(|sealed| (sealed.name, sealed.token)).collect();
    with_instead(text, |sealed| if was.get(sealed.name).is_some_and(|was| *was != sealed.token) { ANEW } else { STAND_IN })
}

/// The same as a `.env.example`, for whoever has only the code. `None` if the file has no names.
pub fn example(text: &[u8]) -> Option<Vec<u8>> {
    lines(text).into_iter().any(|line| assignment(line).is_some()).then(|| with_instead(text, |_| b""))
}

fn with_instead(text: &[u8], value: impl Fn(&Sealed) -> &'static [u8]) -> Vec<u8> {
    let named = lines(text).into_iter().filter_map(|line| match Sealed::of(line) {
        None => Some(line.to_vec()),
        Some(sealed) => (sealed.name != COMMENT).then(|| [sealed.start, value(&sealed), b"\n"].concat()),
    });
    named.collect::<Vec<_>>().concat()
}

/// A file as whoever may see the project sees it.
pub fn shown(source: &dyn Source, file: FileRef) -> Result<Arc<[u8]>> {
    let text = source.blob(file.hash)?;
    Ok(if file.kind == Kind::Sealed { names(&text, b"").into() } else { text })
}

/// Only what stands in the open, for where nobody has the key. `None` if that is nothing.
pub fn in_the_open(text: &[u8]) -> Option<Vec<u8>> {
    let open: Vec<&[u8]> = lines(text).into_iter().filter(|line| Sealed::of(line).is_none()).collect();
    open.iter().any(|line| assignment(line).is_some_and(|(_, value)| !is_placeholder(value))).then(|| open.concat())
}

/// The names that have a value in one sealed file and none in the other. One that is there twice has none
/// if one of them is empty, because most programs take the last.
pub fn only_in(text: &[u8], other: &[u8]) -> Vec<String> {
    let real = |text| {
        let mut names = BTreeMap::new();
        for (name, value) in lines(text).into_iter().filter_map(assignment) {
            *names.entry(name).or_insert(true) &= !is_placeholder(value);
        }
        names.into_iter().filter_map(|(name, is_real)| is_real.then_some(name)).collect::<BTreeSet<_>>()
    };
    real(text).difference(&real(other)).map(|name| String::from_utf8_lossy(name).into_owned()).collect()
}

/// The names whose values nobody could read `before`, and now everybody can.
pub fn opened(text: &[u8], before: &[u8]) -> Vec<String> {
    let hidden: HashSet<_> = lines(before).into_iter().filter_map(|line| Some(Sealed::of(line)?.name)).collect();
    let open = lines(text).into_iter().filter_map(assignment).filter(|(name, value)| hidden.contains(name) && !value.starts_with(SEALED) && !is_placeholder(value));
    open.map(|(name, _)| String::from_utf8_lossy(name).into_owned()).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Merges sealed files by name. `None` if both sides have changed the same one, or it can't be told.
pub fn merge(base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>> {
    // What looks like a name in the middle of a value is none. And one that is new may not have ended yet.
    let is_torn = |text: &[u8]| parts(text).iter().any(|(_, value)| value.contains(&b'\n'));
    if [base, yours, trunk].into_iter().any(|text| is_torn(text) || as_whole(text)) {
        return None;
    }
    let (base, yours, theirs) = (named_lines(base)?, named_lines(yours)?, named_lines(trunk)?);
    // Those without a name belong together, such as the lines of a key. So only one side may touch them.
    let nameless = match [&base, &yours, &theirs].map(|side| nameless(side)) {
        [base, yours, theirs] if yours == base || yours == theirs => theirs,
        [base, yours, theirs] if theirs == base => yours,
        _ => return None,
    };
    let [in_base, in_yours, in_trunk] = [&base, &yours, &theirs].map(|side| side.iter().copied().collect::<HashMap<_, _>>());
    // What is new comes behind what it comes behind on this side, with an empty line if it has one there.
    let mut new: HashMap<_, Vec<&[u8]>> = HashMap::new();
    let (mut behind, mut gap) = (EMPTY, false);
    for (name, line) in &yours {
        if *name == EMPTY {
            gap = true;
            continue;
        }
        match in_base.get(name) {
            _ if in_trunk.contains_key(name) => behind = *name,
            None => new.entry(behind).or_default().extend(gap.then_some(&b""[..]).into_iter().chain([*line])),
            Some(before) if before == line => {}
            Some(_) => return None,
        }
        gap = false;
    }
    let mut out = new.remove(&EMPTY).unwrap_or_default();
    for (name, line) in &theirs {
        let (before, here) = (in_base.get(name), in_yours.get(name));
        if *name == EMPTY || here == before || here == Some(line) {
            out.push(line);
        } else if before == Some(line) {
            out.extend(here);
        } else {
            return None;
        }
        out.extend(new.remove(name).unwrap_or_default());
    }
    let mut text = out.join(&b'\n');
    if !text.is_empty() && (trunk.is_empty() || trunk.ends_with(b"\n")) {
        text.push(b'\n');
    }
    (!is_torn(&text) && named_lines(&text).is_some_and(|lines| self::nameless(&lines) == nameless)).then_some(text)
}

/// A line without its end, under its name, and the how manyth with that name it is. A comment or a line without a
/// name is its own.
type Line<'a> = ((&'a [u8], usize), &'a [u8]);
const EMPTY: (&[u8], usize) = (b"", 0);

fn named_lines(text: &[u8]) -> Option<Vec<Line<'_>>> {
    let mut seen: HashMap<&[u8], usize> = HashMap::new();
    let all = lines(text).into_iter().map(|line| {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if line.trim_ascii().is_empty() {
            return Some((EMPTY, line));
        }
        let name = assignment(line).filter(|_| !is_comment(line)).map_or(line, |(name, _)| name);
        let again = seen.entry(name).and_modify(|again| *again += 1).or_default();
        (!is_marker(line)).then_some(((name, *again), line))
    }).collect::<Option<Vec<_>>>()?;
    (all.len() <= MOST_LINES).then_some(all)
}

fn nameless<'a>(lines: &[Line<'a>]) -> Vec<&'a [u8]> {
    lines.iter().filter(|((name, _), line)| name == line && !line.is_empty() && !is_comment(line)).map(|(_, line)| *line).collect()
}

fn is_comment(line: &[u8]) -> bool {
    line.trim_ascii_start().starts_with(COMMENT)
}

/// Whether a file has no lines of its own, and all of it is one sealed text.
pub fn as_whole(text: &[u8]) -> bool {
    text.starts_with(SEALED) && !text.contains(&b'\n')
}

/// Which key it was sealed with, and the rest.
fn read_token(token: &[u8]) -> Option<(&[u8], &[u8])> {
    let (key, rest) = token.strip_prefix(SEALED)?.split_at_checked(NAME)?;
    let (sealed, is_hex) = (rest.strip_prefix(b":")?, |text: &[u8]| text.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    let size = (sealed.len() / 2).checked_sub(NONCE + aead::MAX_TAG_LEN)?;
    (sealed.len().is_multiple_of(2) && size > 0 && size.is_multiple_of(BLOCK) && is_hex(key) && is_hex(sealed)).then_some((key, sealed))
}

enum Piece<'a> {
    Plain(&'a [u8]),
    Part(&'a [u8], &'a [u8]),
}

/// Walks a text once, yielding unchanged slices and each value, comment, or uncertain line without copying.
fn visit<'a>(text: &'a [u8], mut each: impl FnMut(Piece<'a>)) {
    let mut rest = text;
    // The last line of a key looks like a name without a value, also with the quote that ends it.
    let mut had_name = true;
    let is_end = |first: &[u8]| matches!(first.trim_ascii(), b"" | b"'" | b"\"" | b"`");
    // Some readers find a name behind a carriage return.
    let is_marker = |line: &[u8]| is_marker(line) && !line.trim_ascii_end().iter().any(|c| c.is_ascii_control() || *c == b'=' && !line.starts_with(b"="));
    while !rest.is_empty() {
        let line = &rest[..end_of_line(rest)];
        let mut took = line.len();
        if line.trim_ascii().is_empty() || is_marker(line) {
            each(Piece::Plain(line));
        } else if is_comment(line) {
            each(Piece::Part(COMMENT, line));
        } else if let Some((name, first)) = assignment(line).filter(|(_, first)| had_name || !is_end(first)) {
            had_name = true;
            let begin = line.len() - first.len();
            took = begin + size_of_value(&rest[begin..]);
            each(Piece::Plain(&line[..begin]));
            each(Piece::Part(name, &rest[begin..took]));
        } else {
            had_name = false;
            took = size_of_value(rest);
            each(Piece::Part(b"", &rest[..took]));
        }
        rest = &rest[took..];
        if let Some(after) = rest.strip_prefix(b"\n") {
            each(Piece::Plain(b"\n"));
            rest = after;
        }
    }
}

/// Copies a text, and `value` writes something else for each value, for each comment, and for each line where
/// it isn't certain what is a name, because everybody can read those.
fn rewrite<'a>(text: &'a [u8], mut value: impl FnMut(&'a [u8], &'a [u8], &mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    visit(text, |piece| match piece {
        Piece::Plain(plain) => out.extend_from_slice(plain),
        Piece::Part(name, text) => value(name, text, &mut out),
    });
    out
}

/// The names in a text with their values, as `rewrite` finds them, without copying the text.
pub(crate) fn parts(text: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut parts = vec![];
    visit(text, |piece| {
        if let Piece::Part(name, value) = piece {
            parts.push((name, value));
        }
    });
    parts
}

fn end_of_line(text: &[u8]) -> usize {
    text.iter().position(|c| *c == b'\n').unwrap_or(text.len())
}

/// The name in a line such as `export NAME = value`, and what comes after the equals sign.
fn assignment(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let (name, value) = line.split_at(line.iter().position(|c| *c == b'=')?);
    let (name, value) = (name.trim_ascii(), &value[1..]);
    let name = name.strip_prefix(b"export").filter(|rest| rest.starts_with(b" ") || rest.starts_with(b"\t")).map_or(name, <[u8]>::trim_ascii_start);
    // The last line of a key looks like a name without a value, and nobody may read that.
    let has = |kind: fn(&u8) -> bool| name.iter().any(kind);
    let is_drawn = has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase) || name.len() >= 12 && has(u8::is_ascii_digit) && !name.contains(&b'_');
    let is_end = match value.trim_ascii() {
        b"" => is_drawn,
        value => value.iter().all(|c| *c == b'='),
    };
    (is_name(name) && !is_end).then_some((name, value))
}

pub(crate) fn is_name(text: &[u8]) -> bool {
    text.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') && text.iter().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(c))
}

/// How long a value is. One that is all in quotes may go on in the next line. Where it isn't certain that it
/// ends, all that follows belongs to it: behind a quote that stays open, a `<<`, or a backslash.
fn size_of_value(text: &[u8]) -> usize {
    let line = end_of_line(text);
    let start = text.iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
    let mut at = start;
    while at < line {
        match text[at] {
            b'#' if at > 0 && text[at - 1].is_ascii_whitespace() => break,
            b'<' if text[at..].starts_with(b"<<") => return text.len(),
            b'\\' => at += 2,
            b'"' | b'\'' | b'`' => {
                let Some(close) = end_of_quote(text, at) else { return text.len() };
                if close > line {
                    let end = close + end_of_line(&text[close..]);
                    let after = text[close + 1..end].trim_ascii();
                    // The end of one value and the beginning of another look the same.
                    return if at == start && (after.is_empty() || after.starts_with(COMMENT)) { end } else { text.len() };
                }
                at = close + 1;
            }
            _ => at += 1,
        }
    }
    if text[..line].trim_ascii_end().ends_with(b"\\") { text.len() } else { line }
}

/// Where the quote ends that begins at `start`. Between single ones, readers don't agree on what a backslash does.
fn end_of_quote(text: &[u8], start: usize) -> Option<usize> {
    let (quote, mut at) = (text[start], start + 1);
    loop {
        match *text.get(at)? {
            c if c == quote => return (quote != b'\'' || text[at - 1] != b'\\').then_some(at),
            b'\\' if quote != b'\'' => at += 2,
            _ => at += 1,
        }
    }
}

/// Whether this obviously stands where a value should be. Everybody may see that, so in doubt it doesn't.
pub fn is_placeholder(value: &[u8]) -> bool {
    const WORDS: [&[u8]; 20] = [b"your", b"api", b"key", b"token", b"secret", b"password", b"id", b"url", b"here", b"client", b"access", b"project", b"user", b"name", b"value", b"host", b"database", b"app", b"the", b"goes"];
    let value = value.trim_ascii();
    let bare = b"\"'`".iter().find_map(|quote| value.strip_prefix(&[*quote])?.strip_suffix(&[*quote])).unwrap_or(value);
    let is_known = |text: &[u8]| text.split(|c| b" _-".contains(c)).all(|word| WORDS.iter().any(|known| word.eq_ignore_ascii_case(known)));
    bare.is_empty()
        || bare.eq_ignore_ascii_case(STAND_IN)
        || bare.eq_ignore_ascii_case(ANEW)
        || bare.len() > 2 && bare.iter().all(|c| matches!(c, b'x' | b'X' | b'.' | b'*'))
        || bare.strip_prefix(b"<").and_then(|rest| rest.strip_suffix(b">")).is_some_and(is_known)
        || bare.len() > 4 && bare[..4].eq_ignore_ascii_case(b"your") && is_known(bare)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::random;
    use crate::merge::{FileMerge, Options, merge_file};
    use crate::objects::{Draft, MemoryStore};

    fn keys(which: &[u8]) -> Keys {
        Keys::new(&which.iter().map(|n| [*n; 32]).collect::<Vec<_>>())
    }

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    fn seal(plain: &str) -> Vec<u8> {
        keys(&[1]).seal(true, plain.as_bytes(), b"").unwrap()
    }

    /// One line of a sealed file with the last digit changed.
    fn damage(sealed: &[u8], start: &str) -> String {
        let sealed = text(sealed.to_vec());
        let line = sealed.lines().find(|line| line.starts_with(start)).unwrap();
        sealed.replace(line, &format!("{}{}", &line[..line.len() - 1], if line.ends_with('0') { "1" } else { "0" }))
    }

    /// Whatever changes here can't open what lies in people's projects.
    #[test]
    fn what_was_sealed_long_ago_opens() {
        for (is_env, plain, sealed) in [
            (true, "# from Ben\nSTRIPE_KEY=sk_live_1\nPORT=\n", concat!(
                "#sealed:c3aa92acb4d33aec11a6378479cea02b:6132d463ac1e0de49d3ccd1e727edd5afeae6f3603738413638a9382fdb4ffafab74794276f511cfd52c343a1772b1df8c4cc0a8918f512b8abd077b\n",
                "STRIPE_KEY=sealed:c3aa92acb4d33aec11a6378479cea02b:a949051ae4836a0969ad6283ec20dd152d0a2e66d61096f59128754c23d59fa73b52ba8adde762174bd7753fa5b883b569841434841f2581e5281f13\nPORT=\n",
            )),
            // One that is longer than a block, and lines that nobody can take for names.
            (true, "URL=\"postgres://ben:hunter2@db.example.com:5432/app\"\nhunter2\nhunter2==\n", concat!(
                "URL=sealed:c3aa92acb4d33aec11a6378479cea02b:46a827973d6df3ad4797bf473fb8e6d68f704cacac6d7f05a1ed1417d3a0ccef78de02fe147d099679e5499d3f5dce6ba8628d8e0d2cccea08f256e722f777231867b9e26195b643ed0ed4deffd7cdb54cd0114db48f6656a3b6a0e2\n",
                "sealed:c3aa92acb4d33aec11a6378479cea02b:6e9c018d3ea17a766339512423f02f53c1d4097ec08d22ef21b3be95f4347c4b257d870191a99d765069bd9facb5e39f173197d3cdb54ea06732fecb\n",
                "sealed:c3aa92acb4d33aec11a6378479cea02b:e313111efb0e8fdfa5a58c191de6b4438f8ddb90bf5d8d06e65ad9fc25d3cbc8b95e83b82ae6771f723bcf187da235f98f60d0e76f043cbf5e916990\n",
            )),
            (false, "-----BEGIN PRIVATE KEY-----\nabc\n", "sealed:c3aa92acb4d33aec11a6378479cea02b:ce6292c9b9c9057e9278d28d6822f0a2731f9a79b08d7946a2fc5c52b39a9d1dcbc33191076bef39524cc0aa5725a3cbf55bac09fa0205785258d88cba04a12763dd4631451067283fcee3922f627fbd779fe96b58ace37916dac0d9"),
        ] {
            assert_eq!(text(keys(&[1]).seal(is_env, plain.as_bytes(), b"").unwrap()), sealed);
            assert_eq!(text(keys(&[2, 1]).open(sealed.as_bytes(), b"").unwrap()), plain);
        }
    }

    #[test]
    fn a_sealed_env_shows_its_names_and_nothing_else() {
        let plain = concat!(
            "# old: hunter2\n\nexport STRIPE_KEY = hunter2\r\n  DB_URL=\"postgres://a:hunter2@b\" # hunter2\nMULTI='-----BEGIN\nhunter2==\nhunter2=\n-----END'\n",
            "EMPTY=\nWAS= # hunter2's\nnew.name-x=your-key-here\nQUOTED=\"\"\nODD=\"a\\\"hunter2\"b\nIT=it's hunter2\nLAST=hunter2",
        );
        let sealed = seal(plain);
        assert!(!text(sealed.clone()).contains("hunter2") && !text(sealed.clone()).contains("BEGIN"));
        assert_eq!(
            text(names(&sealed, b"")),
            "\nexport STRIPE_KEY =sealed\n  DB_URL=sealed\nMULTI=sealed\nEMPTY=\nWAS=sealed\nnew.name-x=your-key-here\nQUOTED=\"\"\nODD=sealed\nIT=sealed\n"
        );
        assert!(is_sealed(&sealed, b"") && !is_sealed(plain.as_bytes(), b"") && in_the_open(&sealed).is_none());
        assert_eq!(text(keys(&[1]).open(&sealed, b"").unwrap()), plain);
    }

    #[test]
    fn what_could_be_something_else_than_a_name_cannot_be_read() {
        for (plain, seen) in [
            ("KEY=MIIEvg\nabcdef\ndGVzdA==\n", "KEY=sealed\nsealed\nsealed\n"), ("dGVzdDE=\nJBSWY3DPEHPK3PXP====\nk7f3q9x2m5p8=\n", "sealed\nsealed\nsealed\n"),
            ("A=\"b\nC=d\n", "A=sealed\n"), ("A='b\nc' d\nE=f\n", "A=sealed\n"), ("A=b\\\nc=d\n", "A=sealed\n"), ("{\n\"a\": \"b\"\n}", "sealed\nsealed\nsealed\n"), ("A=1\nA=2\n", "A=sealed\nA=sealed\n"),
            ("KEY=MIIEvg\nabcdef\nabcd1234=\n\nA=\nB=1\nA=\n", "KEY=sealed\nsealed\nsealed\n\nsealed\nB=sealed\nA=\n"), ("<<<<<<< a\rA=b\n", "sealed\n"), ("KEY: 'MII\nx1bq='\n", "sealed\n"),
            ("VITE_A=\"b\nc\"\nVITE_B=c\n", "VITE_A=sealed\nVITE_B=c\n"), ("# public: A=\"b\nA=\"b\nc\"\n", "A=sealed\n"), ("VITE_A=b\rC=d\n", "VITE_A=sealed\n"),
            ("A=# public: B=c\nB=c\n", "A=sealed\nB=sealed\n"), ("A=\"\n# public: B=c\n\"\nB=c\n", "A=sealed\nB=sealed\n"),
            // Something may still belong to the value.
            ("A=$'b\nc=1\n'\n", "A=sealed\n"), ("A=x\"b\nc=1\"\n", "A=sealed\n"), ("A='b\\'\nc=1'\n", "A=sealed\n"), ("A=\"b\"\"c\nd=1\"\n", "A=sealed\n"), ("A=b#'\nc=1'\n", "A=sealed\n"),
            ("A=<<END\nc=1\nEND\n", "A=sealed\n"), ("A<<END\nc=1\nEND\n", "sealed\n"), ("{\"a\": \"b\nc=1\"}\n", "sealed\n"),
            // And here it ends.
            ("A=\"b\"'c'\nD=\"<<\"\nE=f # it's\nG=\\\"h\n", "A=sealed\nD=sealed\nE=sealed\nG=sealed\n"),
            ("\u{feff}A=b\n", "sealed\n"), ("1A=b\n", "sealed\n"), ("A B=c\n", "sealed\n"), ("=x\n", "sealed\n"), ("\0\u{1}\n", "sealed\n"), ("sealed:12345678:00\n", "sealed\n"), ("HOSTS=*\nROOT=.\n", "HOSTS=sealed\nROOT=sealed\n"),
        ] {
            let sealed = seal(plain);
            assert!(is_sealed(&sealed, b"") && !is_sealed(plain.as_bytes(), b""), "{plain:?}");
            assert_eq!(text(names(&sealed, b"")), seen);
            assert_eq!(text(keys(&[1]).open(&sealed, b"").unwrap()), plain);
        }
        let whole = keys(&[1]).seal(false, b"A=1\n", b"").unwrap();
        assert_eq!((as_whole(&whole), names(&whole, b""), keys(&[1]).open(&whole, b"").unwrap()), (true, b"sealed\n".to_vec(), b"A=1\n".to_vec()));
        // Nobody can put one into another, also if it has a single line without a name.
        for alone in [whole, seal("hunter2")] {
            assert!(as_whole(&alone) && keys(&[1]).open(&alone, b"").is_ok());
            assert_eq!(text(keys(&[1]).open(&[&alone[..], b"\nA=1\n"].concat(), b"").unwrap()), "sealed\nA=1\n");
        }
        assert!(keys(&[1]).open(seal("hunter2\n").trim_ascii_end(), b"").is_err_and(|e| e.is("damaged")));
        // Some readers find a name in here.
        assert!(!is_sealed(b"<<<<<<< yours: a\rA=hunter2\n", b"") && is_sealed(b"<<<<<<< yours: a b\n", b""));
    }

    #[test]
    fn a_line_only_changes_when_its_value_does() {
        let before = seal("A=1\nB=2\n# c\n");
        let now = keys(&[1, 2]).seal(true, b"B=2\nA=3\n# c\n", &before).unwrap();
        let of = |text: &[u8], name: &str| String::from_utf8_lossy(text).lines().find(|line| line.starts_with(name)).unwrap().to_owned();
        assert!(of(&now, "B") == of(&before, "B") && of(&now, "#") == of(&before, "#") && of(&now, "A") != of(&before, "A"));
        assert_eq!(keys(&[1, 2]).open(&now, b"").unwrap(), b"B=2\nA=3\n# c\n");
        // Whoever only has the old key waits for the new one.
        let all = keys(&[1, 2]).here.into_iter().map(|key| key.name).collect();
        assert!(keys(&[1]).of(all).open(&now, b"").is_err_and(|e| e.is("no_key")));
        let whole = keys(&[1]).seal(false, b"x", b"").unwrap();
        assert_eq!(keys(&[1, 2]).seal(false, b"x", &whole).unwrap(), whole);
    }

    #[test]
    fn who_has_only_seen_that_a_value_is_sealed_does_not_replace_it() {
        let before = seal("A=1\nB=2\n");
        let token = text(before.clone()).lines().next().unwrap().to_owned();
        for data in ["A=sealed\nC=3\n".to_string(), format!("{token}\nC=3\n")] {
            assert_eq!(keys(&[1]).open(&keys(&[1]).seal(true, data.as_bytes(), &before).unwrap(), b"").unwrap(), b"A=1\nC=3\n");
        }
    }

    #[test]
    fn a_damaged_value_costs_only_itself() {
        let sealed = text(seal("A=1\nB=2\n# c\n"));
        let damaged = damage(sealed.as_bytes(), "B");
        let opened = keys(&[1]).open(damaged.as_bytes(), b"").unwrap();
        assert_eq!(text(opened.clone()), "A=1\nB=sealed\n# c\n");
        // And nobody makes it worse.
        assert_eq!(text(keys(&[1]).seal(true, &opened, damaged.as_bytes()).unwrap()), damaged);
        let more = text(keys(&[1]).seal(true, &[&opened[..], b"C=3\n"].concat(), damaged.as_bytes()).unwrap());
        assert!(more.starts_with(&damaged) && more.contains("\nC="), "{more}");
        // Neither do keys that nobody has, wherever they stand.
        let nonsense = format!("sealed:{}:{}", "0".repeat(NAME), "0".repeat(120));
        let text_with = format!("{sealed}X={nonsense}\n{nonsense}\n#{nonsense}\n");
        assert!(is_sealed(text_with.as_bytes(), b""));
        let opened = text(keys(&[1]).open(text_with.as_bytes(), b"").unwrap());
        assert_eq!(opened, "A=1\nB=2\n# c\nX=sealed\nsealed\n# damaged\n");
        let more = text(keys(&[1]).seal(true, format!("{opened}C=3\n").as_bytes(), text_with.as_bytes()).unwrap());
        assert!(more.starts_with(&text_with), "{more}");
        for all in [format!("X={nonsense}\nA=\n"), nonsense] {
            assert!(keys(&[1]).open(all.as_bytes(), b"").is_err_and(|e| e.is("no_key")));
        }
    }

    /// What a program runs with is never replaced by the word that stands for it.
    #[test]
    fn what_is_here_stays_where_a_line_is_damaged() {
        let (plain, here) = ("A=1\nB=2\n# c\nd\n", "B=old \r\nA=3\n# mine\ne\n");
        let (sealed, nonsense) = (seal(plain), format!("B=sealed:{}:{}", "0".repeat(NAME), "0".repeat(120)));
        let (b, sealed_b) = (damage(&sealed, "B"), text(sealed.clone()));
        let other_key = sealed_b.replace(sealed_b.lines().nth(1).unwrap(), &nonsense);
        for bad in [b.clone(), other_key] {
            assert_eq!(text(keys(&[1]).open(bad.as_bytes(), here.as_bytes()).unwrap()), "A=1\nB=old \r\n# c\nd\n");
            assert_eq!(text(keys(&[1]).open(bad.as_bytes(), b"A=3\n").unwrap()), "A=1\nB=sealed\n# c\nd\n");
            // Nobody can tell which one it is.
            assert!(keys(&[1]).open(bad.as_bytes(), b"B=1\nB=2\n").is_err());
        }
        // With the next edit everybody has one again.
        let healed = keys(&[1]).seal(true, b"A=1\nB=old\n# c\nd\n", b.as_bytes()).unwrap();
        assert_eq!(text(keys(&[1]).open(&healed, b"").unwrap()), "A=1\nB=old\n# c\nd\n");
        // Those have no name to find them by.
        for (start, stand_in) in [("#", "# damaged"), ("sealed", "sealed")] {
            let bad = damage(&sealed, start);
            assert!(keys(&[1]).open(bad.as_bytes(), here.as_bytes()).is_err_and(|e| e.is("damaged")));
            for here in ["", "A=3\n", &format!("x\n# y\n{stand_in}\n")] {
                assert!(text(keys(&[1]).open(bad.as_bytes(), here.as_bytes()).unwrap()).contains(stand_in));
            }
        }
    }

    #[test]
    fn what_a_project_has_in_the_open_stays_there_and_what_is_new_does_not() {
        let open = b"# for all\nPORT=3000\nURL=\"http://\nx\"\n";
        let sealed = keys(&[1]).seal(true, b"# for all\nPORT=3000\nURL=\"http://\nx\"\nKEY=hunter2\n", open).unwrap();
        assert!(text(sealed.clone()).starts_with("# for all\nPORT=3000\nURL=\"http://\nx\"\nKEY=sealed:"));
        assert!(is_sealed(&sealed, open) && !is_sealed(&sealed, b"") && !is_sealed(b"PORT=3001\n", open));
        assert_eq!(merge(open, &sealed, open), None);
        assert_eq!(in_the_open(&sealed).unwrap(), open);
        assert!(text(keys(&[1]).seal(true, b"PORT=3001\n", open).unwrap()).starts_with("PORT=sealed:"));
        assert!(is_sealed(&keys(&[1]).seal(true, b"export PORT=3000\n", open).unwrap(), open));
        // What an older version left open for a comment with only the name in it: nobody loses it, or has to do something.
        let old = b"# public: PORT\nPORT=3000\n";
        let sealed = keys(&[1]).seal(true, b"# public: PORT\nPORT=3000\nKEY=hunter2\n", old).unwrap();
        assert!(text(sealed.clone()).starts_with("# public: PORT\nPORT=3000\nKEY=sealed:") && is_sealed(&sealed, old));
        // Whoever has the hub could try them all like this.
        let guesses: String = (0..100).map(|n| format!("PIN={n}\n=======\n")).collect();
        assert!(text(keys(&[1]).seal(true, b"PIN=42\n", guesses.as_bytes()).unwrap()).starts_with("PIN=sealed:"));
    }

    #[test]
    fn only_who_writes_a_value_says_that_everybody_may_read_it() {
        let of = |data: &str, before: &[u8]| text(names(&keys(&[1]).seal(true, data.as_bytes(), before).unwrap(), b""));
        let open = "# public: PORT=3000\nPORT=3000\n#public:MOTTO = \"a b\"\nexport MOTTO = \"a b\"\nVITE_URL=x.org\nKEY=1\n";
        let seen = open.replace("KEY=1", "KEY=sealed");
        assert_eq!(of(open, b""), seen);
        assert!(is_sealed(&seal(open), b""));
        // Also if it was sealed before.
        for before in [b"PORT=3000\n".to_vec(), seal("PORT=3000\nKEY=1\n"), seal("# public: PORT=3000\nPORT=1\n"), keys(&[1]).seal(false, b"{}", b"").unwrap()] {
            assert_eq!(of(open, &before), seen);
        }
        // Somebody may have said it to get the next value, and this is the next one.
        let asks = ["# public: KEY\n", "# public: KEY=\n", "# public: KEY=paste it here\n", "# public: KEY=*\n", "# public: KEY=x\n# public: KEY=hunter2\n", "# public: KEY=sealed\n"];
        for (ask, was) in asks.iter().flat_map(|ask| ["", "KEY=\n", "KEY=sealed\n", "KEY=paste it here\n"].map(|was| (ask, was))) {
            for before in [format!("{ask}{was}").into_bytes(), seal(&format!("{ask}{was}")), vec![]] {
                let now = keys(&[1]).seal(true, format!("{ask}KEY=hunter2\n").as_bytes(), &before).unwrap();
                assert!(!in_the_open(&now).is_some_and(|open| parts(&open).contains(&(b"KEY", b"hunter2"))), "{ask:?} {was:?}");
                assert!(!is_sealed(format!("{ask}KEY=hunter2\n").as_bytes(), &before));
            }
        }
        // Who only sees the word doesn't open what it stands for.
        let before = seal("KEY=hunter2\nVITE_A=b c\n");
        let now = keys(&[1]).seal(true, b"# public: KEY=sealed\nKEY=sealed\nVITE_A=sealed\n", &before).unwrap();
        assert_eq!(text(keys(&[1]).open(&now, b"").unwrap()), "# public: KEY=sealed\nKEY=hunter2\nVITE_A=b c\n");
        assert_eq!(names(&seal("# public: hunter2 !\n"), b""), b"");
    }

    #[test]
    fn nothing_hides_behind_a_value_that_is_open() {
        for name in ["VITE_A", "# public: A={}\nA"] {
            for (value, is_open) in [
                ("https://x.org/?a=1&b=2", true), ("\"a b # ; c\"", true), ("'x'", true), (" x ", true), ("x\r", true), ("ä", true),
                ("https://x # old: hunter2", false), ("1; KEY=hunter2", false), ("1;KEY=hunter2", false), ("x#hunter2", false), ("x KEY=hunter2", false), ("x\tKEY=hunter2", false), ("\"x\" KEY=hunter2", false),
                ("\"x\"KEY=\"hunter2\"", false), ("\"x\\\"KEY=hunter2", false), ("x'hunter2", false), ("x\rKEY=hunter2", false), ("x\\", false), ("\"", false),
            ] {
                let plain = format!("{}={value}\n", name.replace("{}", value.trim()));
                let sealed = seal(&plain);
                assert_eq!(sealed == plain.as_bytes(), is_open, "{plain:?}");
                assert!(is_sealed(&sealed, b"") && is_sealed(plain.as_bytes(), b"") == is_open, "{plain:?}");
                assert!(is_open || !text(sealed).contains("hunter2"), "{plain:?}");
            }
        }
    }

    /// Files as people and programs leave them, put together at random.
    fn some_env(next: &mut impl FnMut(usize) -> usize) -> Vec<u8> {
        const PIECES: [&[u8]; 36] = [
            b"A", b"B_2", b"=", b"=", b"=", b"\n", b"\n", b"\n", b"\r\n", b"\"", b"'", b"\\", b"#", b" ", b"export ", b"x", b"long value 0123456789 0123456789", b"your-key-here", b"sealed", b"sealed:", b"\xff\0", b"\t",
            b"<<<<<<< yours: a\n", b"=======\n", b"A=1\n", b"# b\n", b"# public: A=1\n", b"VITE_C=", b"A=\"1\nB_2=2\"\n", b"B_2=\"", b"abcd1234=\n", b"\r", b"C=\n", b"<<", b";", b"VITE_C=1\n",
        ];
        (0..next(30)).flat_map(|_| PIECES[next(PIECES.len())]).copied().collect()
    }

    #[test]
    fn opening_gives_back_every_byte() {
        for seed in 0..1000 {
            let mut next = random(seed);
            let mut before = vec![];
            for is_env in [true, true, false, true] {
                let plain = some_env(&mut next);
                let sealed = keys(&[1, 2]).seal(is_env, &plain, &before).unwrap();
                assert!(is_sealed(&sealed, &before), "seed {seed}: {:?} {:?} {:?}", String::from_utf8_lossy(&plain), text(sealed), text(before));
                let opened = keys(&[1, 2, 3]).open(&sealed, b"").unwrap();
                // That stands for the value that was there.
                if !opened.windows(6).any(|part| part == STAND_IN) && !plain.windows(6).any(|part| part == STAND_IN) {
                    assert_eq!(String::from_utf8_lossy(&opened), String::from_utf8_lossy(&plain), "seed {seed}");
                }
                assert_eq!(keys(&[1, 2, 3]).seal(is_env, &opened, &sealed).unwrap(), sealed, "seed {seed}");
                before = sealed;
            }
        }
    }

    #[test]
    fn a_sealed_value_only_opens_with_its_key_under_its_name() {
        let sealed = text(seal("A=secret 1\nB=secret 2\n# c\n"));
        for other in [keys(&[2]), keys(&[])] {
            assert!(other.open(sealed.as_bytes(), b"").is_err_and(|e| e.is("no_key")));
        }
        assert!(keys(&[]).seal(true, b"", b"").is_err_and(|e| e.is("no_key")));
        let token = |name: &str| sealed.lines().find_map(|line| line.strip_prefix(name)).unwrap();
        for bad in [
            format!("A={}\n", token("B=")), format!("A={}\n", token("#")), format!("{}\n", token("A=")), format!("#{}\n", token("A=")),
            format!("A={}00\n", token("A=")), format!("A={}\n", &token("A=")[..100]), "A=sealed:\n".into(), format!("A={}0\n", token("A=")),
        ] {
            let opened = keys(&[1]).open(bad.as_bytes(), b"");
            assert!(opened.as_ref().is_err_and(|e| e.is("damaged")) || ["A=sealed\n", "sealed\n", "# damaged\n"].contains(&&*text(opened.unwrap())), "{bad}");
        }
    }

    #[test]
    fn the_same_value_looks_different_under_another_name_and_its_length_says_little() {
        let sealed = text(seal(&format!("A=1\nB=1\nC={}\n", "y".repeat(31))));
        let tokens: BTreeSet<&str> = sealed.lines().map(|line| &line[2..]).collect();
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens.iter().map(|token| token.len()).collect::<BTreeSet<_>>().len(), 1);
    }

    #[test]
    fn placeholders_open_nothing() {
        for value in ["", " \"\" ", "your-key-here", "'YOUR_API_KEY'", "<your key>", "<api-key>", "your password", "xxxx", "XXX", "...", "sealed", "****"] {
            assert!(is_placeholder(value.as_bytes()), "{value}");
        }
        for value in ["changeme", "password", "test", "0", "false", "your-mom-2020-key", "yours", "your", "yourmonkey", "yoursecrettoken", "your-monkey-key", "<correct horse battery>", "<hunter2>", "<>", "sk_test_x", "<a1>", "3000", "*", ".", "x"] {
            assert!(!is_placeholder(value.as_bytes()), "{value}");
        }
    }

    #[test]
    fn who_loses_a_value_is_known_without_the_key() {
        let before = seal("A=1\nB=2\nC=3\nD=\n");
        assert_eq!(only_in(&before, &seal("C=4\nB=your-key-here\n")), ["A", "B"]);
        assert_eq!(only_in(&before, &before), [""; 0]);
        assert_eq!(only_in(&before, b""), ["A", "B", "C"]);
        // Most programs take the last one.
        assert_eq!(only_in(&before, &[&before[..], b"A=\n"].concat()), ["A"]);
    }

    fn merged(base: &str, yours: &str, trunk: &str) -> Option<String> {
        merge(&seal(base), &seal(yours), &seal(trunk)).map(|sealed| text(keys(&[1]).open(&sealed, b"").unwrap()))
    }

    #[test]
    fn two_who_add_a_key_each_both_have_it() {
        assert_eq!(merged("A=1\n", "A=1\nY=2\n", "A=1\nT=3\n").unwrap(), "A=1\nY=2\nT=3\n");
        assert_eq!(merged("A=1", "A=1\n\n# mine\nY=2", "A=9").unwrap(), "A=9\n\n# mine\nY=2");
        assert_eq!(merged("", "Y=2\n", "T=3\n").unwrap(), "Y=2\nT=3\n");
        assert_eq!(merged("A=1\nB=2\nC=3\n", "A=1\nC=4\n", "A=5\nB=2\nC=3\n").unwrap(), "A=5\nC=4\n");
        assert_eq!(merged("# -\nA=1\n# -\n", "# -\nA=2\n# -\n", "# -\nA=1\n# -\nB=1\n").unwrap(), "# -\nA=2\n# -\nB=1\n");
        // What is odd in a file that was there before is in nobody's way.
        for odd in ["A=1\nA=2\n", "\u{feff}A=1\n", "A: 1\n", "-----BEGIN\nabc=\nabc=\n-----END\n", "  # A=1\n"] {
            assert_eq!(merged(odd, &format!("{odd}Y=2\n"), &format!("{odd}T=3\n")).unwrap(), format!("{odd}Y=2\nT=3\n"));
            assert_eq!(merged("", odd, "T=3\n").unwrap(), format!("{odd}T=3\n"));
        }
        assert_eq!(merged("A=1\nA=2\n", "A=1\nA=3\n", "A=2\nA=2\n").unwrap(), "A=2\nA=3\n");
        assert_eq!(merged("A: 1\n", "A: 2\n", "T=3\nA: 1\n").unwrap(), "A: 2\nT=3\n");
        // Half of one key and half of another is none.
        let key = |text: &str| format!("-----BEGIN\n{text}\n-----END\n");
        for (base, yours, trunk) in [("".into(), key("a"), key("b")), (key("a"), key("b"), key("c")), (key("a"), [key("b"), key("a")].concat(), format!("{}B=1\n", key("a"))), ("A: 1\n".into(), "A: 2\n".into(), "A: 3\n".into())] {
            let merged = merged(&base, &yours, &trunk);
            assert!(merged.as_ref().is_none_or(|merged| merged.contains(&yours)), "{merged:?}");
        }
        for (base, yours, trunk) in [("A=1\n", "A=2\n", "A=3\n"), ("", "A=2\n", "A=3\n"), ("A=1\n", "", "A=3\n"), ("A=1\n", "A=2\n", ""), ("A=1\nA=2\n", "A=1\nA=3\n", "A=1\nA=4\n"), ("A=1\n", "{", "A=1\nB=1\n")] {
            assert_eq!(merged(base, yours, trunk), None, "{base:?} {yours:?} {trunk:?}");
        }
    }

    #[test]
    fn a_clean_merge_has_what_each_side_has_done() {
        for seed in 0..1000 {
            let mut next = random(seed);
            let base: HashMap<usize, usize> = (0..6).map(|name| (name, next(150))).filter(|(_, value)| *value < 100).collect();
            let mut side = || {
                let mut side = base.clone();
                for _ in 0..next(4) {
                    let name = next(9);
                    if next(3) == 0 { side.remove(&name) } else { side.insert(name, next(100)) };
                }
                side
            };
            let (yours, trunk) = (side(), side());
            let mut plain = |side: &HashMap<usize, usize>| {
                let mut lines: Vec<_> = side.iter().map(|(name, value)| format!("N{name}={value}\n{}", if next(4) == 0 { "\n# x\n" } else { "" })).collect();
                lines.sort_by_key(|_| next(100));
                lines.concat()
            };
            let result = merged(&plain(&base), &plain(&yours), &plain(&trunk));
            let clash = (0..9).any(|name| {
                let [b, y, t] = [&base, &yours, &trunk].map(|side| side.get(&name));
                y != t && y != b && t != b
            });
            assert_eq!(result.is_none(), clash, "seed {seed}");
            let Some(result) = result else { continue };
            for name in 0..9 {
                let [b, y, t] = [&base, &yours, &trunk].map(|side| side.get(&name));
                let wanted = if y == b { t } else { y };
                let has: Vec<&str> = result.lines().filter_map(|line| line.strip_prefix(&format!("N{name}="))).collect();
                assert_eq!(has, wanted.iter().map(|value| value.to_string()).collect::<Vec<_>>(), "seed {seed}: N{name} in {result}");
            }
        }
    }

    #[test]
    fn a_merge_never_puts_anything_into_a_value() {
        assert_eq!(merge(b"M=\"\nA=1\nB=2\"", b"M=\"\nA=1\nC=5\nB=2\"", b"M=\"\nA=1\nB=2\nD=3\""), None);
        assert_eq!(merge(b"A=1\n", b"A=1\nVITE_B=\"2", b"A=1\nC=3\n"), None);
        const LINES: [&str; 17] = ["A: 1\n", "x\n", "y\n", "A=1\n", "B=2\n", "C=3\n", "VITE_D=4\n", "VITE_E=5\n", "\n", "# f\n", "M=\"\nA=1\n\"\n", "VITE_A=\"x\nB=2\n\"\n", "VITE_G=\"\n", "VITE_H=x\\\n", "VITE_G=\"", "VITE_H=x\\", "B=4"];
        let mut merged = 0;
        for seed in 0..1000 {
            let mut next = random(seed);
            let mut base: Vec<&str> = (0..next(4)).map(|_| LINES[next(LINES.len())]).collect();
            let mut side = || {
                let mut plain = base.clone();
                (0..next(3)).for_each(|_| plain.insert(next(plain.len() + 1), LINES[next(LINES.len())]));
                keys(&[1]).seal(true, plain.concat().as_bytes(), base.concat().as_bytes()).unwrap()
            };
            let (yours, trunk) = (side(), side());
            let base = std::mem::take(&mut base).concat().into_bytes();
            let Some(result) = merge(&base, &yours, &trunk) else { continue };
            let known: HashSet<_> = [&yours, &trunk].into_iter().flat_map(|side| parts(side)).collect();
            assert!(parts(&result).iter().all(|part| known.contains(part)), "seed {seed}: {}", String::from_utf8_lossy(&result));
            merged += 1;
        }
        assert!(merged > 100, "{merged}");
    }

    #[test]
    fn who_has_to_settle_two_values_finds_both_and_the_hub_only_tells_the_name() {
        let mut store = MemoryStore::default();
        let mut draft = Draft::new(&store);
        let mut put = |kind, text: Vec<u8>| FileRef { kind, hash: draft.put_blob(text) };
        let base = put(Kind::File, b"PORT=1\nA=\n".to_vec());
        let whole = put(Kind::Sealed, seal("{}"));
        let [yours, trunk, more] = ["PORT=1\nA=hunter2\nB=1\n", "PORT=1\nA=hunter3\n", "PORT=1\nA=\nC=3\n"].map(|plain| put(Kind::Sealed, keys(&[1]).seal(true, plain.as_bytes(), b"PORT=1\n").unwrap()));
        let new = draft.new;
        store.keep(new);
        let merge = |yours, trunk| merge_file(&store, ".env", Some(base), yours, trunk, &Options::default()).unwrap();
        let FileMerge::Text(Kind::Sealed, both) = merge(yours, trunk) else { panic!() };
        let opened = text(keys(&[1]).open(&both.text, b"").unwrap());
        assert!(is_sealed(&both.text, b"PORT=1\n") && ["A=hunter2\nB=1\n", "=======\n", "A=hunter3\n"].iter().all(|part| opened.contains(part)), "{opened}");
        assert_eq!((both.regions.len(), &*both.regions[0].trunk), (1, "A=sealed\n"));
        assert!(keys(&[1, 2]).seal(true, opened.as_bytes(), &both.text).unwrap() == both.text);
        assert!(matches!(merge(yours, whole), FileMerge::Binary));
        assert!(matches!(merge(base, more), FileMerge::Same(file) if file == more));
        let FileMerge::Text(Kind::Sealed, clean) = merge(more, trunk) else { panic!() };
        assert_eq!((clean.regions.len(), text(keys(&[1]).open(&clean.text, b"").unwrap())), (0, "PORT=1\nA=hunter3\nC=3\n".into()));
    }

    #[test]
    fn hostile_files_stay_cheap() {
        let many: String = (0..20_000).map(|n| format!("N{n}=1\n")).collect();
        assert_eq!(merge(many.as_bytes(), many.as_bytes(), many.as_bytes()), None);
        for text in ["A=\"".repeat(40_000), "A='b\n".repeat(30_000), "=".repeat(200_000), "#\n".repeat(80_000), "sealed:".repeat(20_000)] {
            let text = text.as_bytes();
            _ = (rewrite(text, |_, _, _| {}), keys(&[1]).known(text), names(text, b""), is_sealed(text, text), in_the_open(text), only_in(text, b""), merge(b"", text, b""));
        }
        assert!(keys(&[1]).seal(true, &vec![b'x'; MOST + 1], b"").is_err_and(|e| e.is("too_large")));
    }
}
