//! Finds the values of a `.env` in whatever is about to leave the computer, also if somebody has encoded
//! them: in a file, in what an agent says, in a screenshot's text.
//!
//! It looks for exactly these values, and doesn't guess what a secret looks like. Only those count that
//! look drawn at random: "localhost" is in every project.

use crate::keys::is_random;
use crate::sealed::{is_name, is_open, parts as names, said};
use std::collections::{HashMap, HashSet};

/// Shorter ones are found by chance.
const LEAST: usize = 12;
/// More of one file say nothing new about it.
const MOST: usize = 500;
/// Every sixth place of a text is compared with all places that a value can have there.
const STEP: usize = 6;

#[derive(Default)]
pub struct Leaks {
    /// What to look for, and what it is the value of.
    forms: Vec<(Vec<u8>, usize)>,
    values: Vec<Value>,
    windows: HashMap<[u8; STEP], Vec<(u32, u8)>>,
}

/// A value that has to stay here.
pub struct Value {
    /// Where it is written.
    pub path: String,
    /// `None` in a file without names, such as a key.
    pub name: Option<String>,
}

impl Leaks {
    /// Adds what is in a file of this computer: a `.env`, or a key, which is a file of lines without names.
    pub fn add(&mut self, path: &str, text: &[u8]) {
        let said = said(text);
        let (open, hidden): (Vec<_>, Vec<_>) = names(text).into_iter().partition(|(name, value)| is_open(name, value, &said));
        let open: HashSet<_> = open.into_iter().flat_map(|(_, value)| parts(value)).collect();
        let mut left = MOST;
        for (name, value) in hidden {
            let parts: Vec<_> = parts(value).filter(|part| !open.contains(part) && is_drawn(part)).take(left).collect();
            if parts.is_empty() {
                continue;
            }
            left -= parts.len();
            let name = is_name(name).then(|| String::from_utf8_lossy(name).into_owned());
            self.values.push(Value { path: path.into(), name });
            for form in parts.into_iter().flat_map(forms) {
                for at in 0..STEP {
                    let window = form[at..at + STEP].try_into().expect("every form is longer than two of them");
                    self.windows.entry(window).or_default().push((self.forms.len() as u32, at as u8));
                }
                self.forms.push((form, self.values.len() - 1));
            }
        }
    }

    /// The same text with names instead of values, for what nobody can be asked about.
    pub fn cover(&self, text: &[u8]) -> Vec<u8> {
        let mut found: Vec<_> = self.find(text).map(|(value, at, there)| (at, at + there.len(), value)).collect();
        found.sort_unstable_by_key(|(at, ..)| *at);
        let (mut out, mut done) = (vec![], 0);
        for (at, end, value) in found {
            if at >= done {
                out.extend([&text[done..at], b"[", value.name.as_deref().unwrap_or("secret").as_bytes(), b"]"].concat());
            }
            done = done.max(end);
        }
        out.extend_from_slice(&text[done..]);
        out
    }

    /// The values in a text, each with where it begins and what stands there.
    pub fn find<'a>(&'a self, text: &'a [u8]) -> impl Iterator<Item = (&'a Value, usize, &'a [u8])> {
        let windows = if self.windows.is_empty() { &[] } else { text.as_chunks::<STEP>().0 };
        windows.iter().enumerate().filter_map(|(n, window)| Some((n * STEP, self.windows.get(window)?))).flat_map(move |(at, places)| {
            places.iter().filter_map(move |(form, before)| {
                let (form, value) = &self.forms[*form as usize];
                let start = at.checked_sub(*before as usize)?;
                text[start..].starts_with(form).then(|| (&self.values[*value], start, &text[start..start + form.len()]))
            })
        })
    }
}

/// The parts of a value that are the same in JSON and in most addresses, such as the password in one. What
/// is in base64 has two more letters, and counts as a whole and between those.
fn parts(value: &[u8]) -> impl Iterator<Item = &[u8]> {
    let wholes = value.split(|c| !c.is_ascii_alphanumeric() && !b"_-+/".contains(c));
    wholes.flat_map(|whole| {
        let more = whole.iter().any(|c| b"+/".contains(c)).then(|| whole.split(|c| b"+/".contains(c)));
        [whole].into_iter().chain(more.into_iter().flatten())
    })
}

/// How a value may look in a text: as it is, in an address, and in base64, wherever it begins there. JSON
/// changes nothing that is in it.
fn forms(value: &[u8]) -> Vec<Vec<u8>> {
    let mut forms = vec![value.to_vec()];
    forms.extend((0..3).map(|shift| base64(value, shift)));
    let in_address = forms.iter().map(|form| form.iter().flat_map(|c| if b"+/".contains(c) { format!("%{c:02X}").into_bytes() } else { vec![*c] }).collect());
    let for_address = forms[1..].iter().map(|form| form.iter().map(|c| match c { b'+' => b'-', b'/' => b'_', c => *c }).collect());
    let more: Vec<Vec<u8>> = in_address.chain(for_address).collect();
    forms.extend(more);
    forms.sort_unstable();
    forms.dedup();
    forms
}

/// The letters that only depend on `value`, if `shift` bytes of something else stand before it.
fn base64(value: &[u8], shift: usize) -> Vec<u8> {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bit = |at: usize| value[at / 8 - shift] >> (7 - at % 8) & 1;
    let letters = (shift * 8).div_ceil(6)..(shift + value.len()) * 8 / 6;
    letters.map(|n| LETTERS[(n * 6..n * 6 + 6).fold(0, |all, at| all << 1 | bit(at)) as usize]).collect()
}

/// Letters and digits change all the time in what a program has drawn, and not in "gpt-4o-mini-2024-07-18".
fn is_drawn(part: &[u8]) -> bool {
    let kind = |c: &u8| (c.is_ascii_digit(), c.is_ascii_uppercase());
    let kinds: Vec<_> = part.iter().filter(|c| c.is_ascii_alphanumeric()).map(kind).collect();
    // Every token of this kind begins with the same.
    let is_head = part.starts_with(b"eyJ");
    part.len() >= LEAST && !is_head && is_random(part) && kinds.windows(2).filter(|two| two[0] != two[1]).count() * 5 >= kinds.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drawn here, so that nobody takes this file for a leak.
    fn draw(seed: u64, size: usize) -> String {
        let mut state = seed;
        let mut letter = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHijklmnopqrSTUVWXyz012345678+/ABCDEFGHijklmnopqrSTUVWXyz901"[(state >> 58) as usize] as char
        };
        (0..size).map(|_| letter()).collect()
    }

    fn found(env: &str, text: &[u8]) -> Vec<String> {
        let mut leaks = Leaks::default();
        leaks.add(".env", env.as_bytes());
        let mut names: Vec<_> = leaks.find(text).map(|(value, ..)| value.name.clone().unwrap_or_default()).collect();
        names.dedup();
        names
    }

    fn plain_base64(text: &[u8]) -> String {
        let mut out = String::from_utf8(base64(text, 0)).unwrap();
        out.truncate(text.len() * 8 / 6);
        out
    }

    #[test]
    fn a_value_is_found_in_every_disguise() {
        for seed in 1..200 {
            let value = draw(seed, 20 + seed as usize % 45);
            let env = format!("A=1\nKEY=\"{value}\"\n");
            if !is_drawn(value.as_bytes()) {
                continue;
            }
            let before = "x".repeat(seed as usize % 17);
            let in_address = value.replace('+', "%2B").replace('/', "%2F");
            let encoded = plain_base64(format!("{before}{value} and more").as_bytes());
            for text in [
                format!("{before}{value}"),
                format!("{before} https://a.b/?key={in_address}&x"),
                serde_json::json!({ "text": format!("{before}\n\"{value}\"") }).to_string(),
                encoded.clone(),
                encoded.replace('+', "-").replace('/', "_"),
                encoded.replace('+', "%2B").replace('/', "%2F"),
            ] {
                assert_eq!(found(&env, text.as_bytes()), ["KEY"], "seed {seed}: {text}");
            }
            assert_eq!(found(&env, &value.as_bytes()[1..]).len(), value.split(['+', '/']).skip(1).filter(|part| is_drawn(part.as_bytes())).count().min(1), "seed {seed}");
        }
    }

    #[test]
    fn a_part_of_an_address_is_found_and_the_rest_is_not() {
        let password = draw(3, 24).replace(['+', '/'], "a");
        let env = format!("DB=postgres://postgres:{password}@db.example.com:5432/app\n");
        assert_eq!(found(&env, format!("password: {password}\n").as_bytes()), ["DB"]);
        assert_eq!(found(&env, b"postgres://postgres:hunter2@db.example.com:5432/app"), [""; 0]);
    }

    #[test]
    fn what_anybody_would_write_is_no_leak() {
        let public = draw(5, 40).replace(['+', '/'], "b");
        for value in ["gpt-4o-mini-2024-07-18", "claude-haiku-4-5-20251001", "http://localhost:3000/api/callback", "production-database-name", "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9", "123456789012345678", "--max-old-space-size=4096"] {
            assert_eq!(found(&format!("A={value}\n"), value.as_bytes()), [""; 0], "{value}");
        }
        for env in [format!("NEXT_PUBLIC_A={public}\n"), format!("# public: A={public}\nA={public}\n"), format!("A={public}\nVITE_A={public}\n")] {
            assert_eq!(found(&env, public.as_bytes()), [""; 0], "{env}");
        }
        assert_eq!(found(&format!("# public: A\nA={public}\n"), public.as_bytes()), ["A"]);
    }

    #[test]
    fn a_key_without_names_is_found_too() {
        let line = draw(9, 64);
        let mut leaks = Leaks::default();
        leaks.add("id_rsa", format!("-----BEGIN\n{line}\n{}\n", draw(10, 64)).as_bytes());
        let text = format!("const k = `{line}`;");
        let (value, at, there) = leaks.find(text.as_bytes()).next().unwrap();
        assert_eq!((&*value.path, value.name.is_none(), at, there), ("id_rsa", true, 11, line.as_bytes()));
    }

    #[test]
    fn what_a_check_has_printed_gets_the_name_instead() {
        let (key, line) = (draw(21, 40), draw(22, 64));
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("KEY={key}\n").as_bytes());
        leaks.add("a.pem", format!("-----BEGIN\n{line}\n").as_bytes());
        let said = |key: &str, line: &str| serde_json::json!({ "output": format!("no \"{key}\",\n{key}{line}") }).to_string();
        assert_eq!(String::from_utf8(leaks.cover(said(&key, &line).as_bytes())).unwrap(), said("[KEY]", "[secret]"));
    }

    #[test]
    fn hostile_files_stay_cheap() {
        let mut leaks = Leaks::default();
        let env: String = (1..4000).map(|n| format!("A{n}={}\n", draw(n, 40))).collect();
        leaks.add(".env", env.as_bytes());
        assert!(leaks.values.len() <= MOST);
        assert_eq!(leaks.find(&vec![b'x'; 1 << 20]).count(), 0);
    }
}
