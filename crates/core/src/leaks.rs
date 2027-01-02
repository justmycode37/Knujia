//! Finds the values of a `.env` in whatever is about to leave the computer, also if somebody has encoded
//! them: in a file, in what an agent says, in a screenshot's text.
//!
//! It looks for exactly these values, and doesn't guess what a secret looks like. Only those count that
//! look drawn at random: "localhost" is in every project.

use crate::hash::Hash;
use crate::keys::is_random;
use crate::sealed::{is_name, is_open, parts as names, said_of};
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
    /// Files and secret parts already indexed, so repeated worktrees do no redundant work.
    seen_files: HashSet<Hash>,
    seen_parts: HashSet<Vec<u8>>,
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
        if text.is_empty() || !self.seen_files.insert(Hash::of(text)) {
            return;
        }
        let all = names(text);
        let said = said_of(&all);
        let mut open = HashSet::new();
        let mut hidden = Vec::with_capacity(all.len());
        for (name, value) in all {
            if is_open(name, value, &said) {
                open.extend(parts(value).filter(|part| part.len() >= LEAST));
            } else {
                hidden.push((name, value));
            }
        }
        let mut left = MOST;
        for (name, value) in hidden {
            let mut value_idx = None;
            for part in parts(value) {
                if left == 0 {
                    break;
                }
                if part.len() < LEAST || (!open.is_empty() && open.contains(part)) {
                    continue;
                }
                if self.seen_parts.contains(part) {
                    left -= 1;
                    continue;
                }
                if !is_drawn(part) {
                    continue;
                }
                left -= 1;
                let value_idx = *value_idx.get_or_insert_with(|| {
                    let name = is_name(name).then(|| String::from_utf8_lossy(name).into_owned());
                    self.values.push(Value { path: path.into(), name });
                    self.values.len() - 1
                });
                self.seen_parts.insert(part.to_vec());
                for form in forms(part) {
                    for at in 0..STEP {
                        let window = form[at..at + STEP].try_into().expect("every form is longer than two of them");
                        self.windows.entry(window).or_default().push((self.forms.len() as u32, at as u8));
                    }
                    self.forms.push((form, value_idx));
                }
            }
            if left == 0 {
                break;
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
    let mut forms = Vec::with_capacity(11);
    forms.push(value.to_vec());
    for shift in 0..3 {
        forms.push(base64(value, shift));
    }
    let base_count = forms.len();
    for i in 0..base_count {
        if has_plus_or_slash(&forms[i]) {
            let mut escaped = Vec::with_capacity(forms[i].len() + 8);
            for &c in &forms[i] {
                match c {
                    b'+' => escaped.extend_from_slice(b"%2B"),
                    b'/' => escaped.extend_from_slice(b"%2F"),
                    c => escaped.push(c),
                }
            }
            forms.push(escaped);
        }
    }
    for i in 1..base_count {
        if has_plus_or_slash(&forms[i]) {
            let url_safe = forms[i]
                .iter()
                .map(|&c| match c {
                    b'+' => b'-',
                    b'/' => b'_',
                    c => c,
                })
                .collect();
            forms.push(url_safe);
        }
    }
    forms.sort_unstable();
    forms.dedup();
    forms
}

fn has_plus_or_slash(bytes: &[u8]) -> bool {
    bytes.iter().any(|&c| c == b'+' || c == b'/')
}

/// The letters that only depend on `value`, if `shift` bytes of something else stand before it.
fn base64(value: &[u8], shift: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + value.len() / 3 + 2);
    encode_base64(value, shift, &mut out);
    out
}

fn encode_base64(value: &[u8], shift: usize, out: &mut Vec<u8>) {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let rest = match shift {
        0 => value,
        1 => {
            let Some((&[a, b], rest)) = value.split_first_chunk::<2>() else { return };
            out.push(LETTERS[(((a & 0x0f) << 2) | (b >> 6)) as usize]);
            out.push(LETTERS[(b & 0x3f) as usize]);
            rest
        }
        2 => {
            let Some((&a, rest)) = value.split_first() else { return };
            out.push(LETTERS[(a & 0x3f) as usize]);
            rest
        }
        _ => return,
    };
    let (chunks, rem) = rest.as_chunks::<3>();
    for &[a, b, c] in chunks {
        out.extend_from_slice(&[
            LETTERS[(a >> 2) as usize],
            LETTERS[(((a & 0x03) << 4) | (b >> 4)) as usize],
            LETTERS[(((b & 0x0f) << 2) | (c >> 6)) as usize],
            LETTERS[(c & 0x3f) as usize],
        ]);
    }
    match *rem {
        [a] => out.push(LETTERS[(a >> 2) as usize]),
        [a, b] => out.extend_from_slice(&[
            LETTERS[(a >> 2) as usize],
            LETTERS[(((a & 0x03) << 4) | (b >> 4)) as usize],
        ]),
        _ => {}
    }
}

/// Letters and digits change all the time in what a program has drawn, and not in "gpt-4o-mini-2024-07-18".
fn is_drawn(part: &[u8]) -> bool {
    // Every token of this kind begins with the same.
    if part.len() < LEAST || part.starts_with(b"eyJ") || !is_random(part) {
        return false;
    }
    let (mut count, mut changes, mut prev) = (0usize, 0usize, None);
    for &c in part {
        if c.is_ascii_alphanumeric() {
            let kind = (c.is_ascii_digit(), c.is_ascii_uppercase());
            if prev.is_some_and(|last| last != kind) {
                changes += 1;
            }
            prev = Some(kind);
            count += 1;
        }
    }
    changes.saturating_mul(5) >= count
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

    fn ref_base64(value: &[u8], shift: usize) -> Vec<u8> {
        const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bit = |at: usize| value[at / 8 - shift] >> (7 - at % 8) & 1;
        let letters = (shift * 8).div_ceil(6)..(shift + value.len()) * 8 / 6;
        letters.map(|n| LETTERS[(n * 6..n * 6 + 6).fold(0, |all, at| all << 1 | bit(at)) as usize]).collect()
    }

    fn ref_forms(value: &[u8]) -> Vec<Vec<u8>> {
        let mut forms = vec![value.to_vec()];
        forms.extend((0..3).map(|shift| ref_base64(value, shift)));
        let in_address = forms
            .iter()
            .map(|form| form.iter().flat_map(|c| if b"+/".contains(c) { format!("%{c:02X}").into_bytes() } else { vec![*c] }).collect());
        let for_address = forms[1..].iter().map(|form| form.iter().map(|c| match c { b'+' => b'-', b'/' => b'_', c => *c }).collect());
        let more: Vec<Vec<u8>> = in_address.chain(for_address).collect();
        forms.extend(more);
        forms.sort_unstable();
        forms.dedup();
        forms
    }

    fn ref_is_drawn(part: &[u8]) -> bool {
        let kind = |c: &u8| (c.is_ascii_digit(), c.is_ascii_uppercase());
        let kinds: Vec<_> = part.iter().filter(|c| c.is_ascii_alphanumeric()).map(kind).collect();
        let is_head = part.starts_with(b"eyJ");
        part.len() >= LEAST && !is_head && is_random(part) && kinds.windows(2).filter(|two| two[0] != two[1]).count() * 5 >= kinds.len()
    }

    fn sample_env(secrets: usize, seed_offset: u64) -> (String, Vec<(String, String)>) {
        let mut env = String::from(
            "# Application configuration\nPORT=3000\nNODE_ENV=production\nNEXT_PUBLIC_APP_URL=https://app.example.com\nVITE_VERSION=1.4.2\nEMPTY=\nPLACEHOLDER=your-api-key-here\n",
        );
        let mut added = Vec::with_capacity(secrets);
        let mut seed = 100 + seed_offset;
        while added.len() < secrets {
            seed += 1;
            let len = 28 + (seed as usize % 37);
            let secret = draw(seed, len);
            if !is_drawn(secret.as_bytes()) {
                continue;
            }
            let idx = added.len();
            let name = format!("SECRET_{idx}");
            match idx % 4 {
                0 => env.push_str(&format!("{name}={secret}\n")),
                1 => env.push_str(&format!("{name}=\"{secret}\"\n")),
                2 => {
                    let clean = secret.replace(['+', '/'], "a");
                    if !is_drawn(clean.as_bytes()) {
                        continue;
                    }
                    env.push_str(&format!("{name}=postgres://app:{clean}@db.example.com:5432/prod\n"));
                    added.push((name, clean));
                    continue;
                }
                _ => env.push_str(&format!("export {name}={secret}\n")),
            }
            added.push((name, secret));
        }
        (env, added)
    }

    fn realistic_buffer(size: usize) -> Vec<u8> {
        let mut buf = Vec::with_capacity(size + 256);
        let mut line = 0usize;
        while buf.len() < size {
            match line % 4 {
                0 => buf.extend_from_slice(
                    format!("{{\"ts\":\"2027-01-02T09:00:{:02}Z\",\"level\":\"info\",\"req\":{line},\"route\":\"/api/v1/projects/knujia/changes\",\"ms\":{}}}\n", line % 60, (line * 17) % 250)
                        .as_bytes(),
                ),
                1 => buf.extend_from_slice(
                    format!("fn process_item_{line}(input: &[u8], limit: usize) -> usize {{ input.iter().take(limit).filter(|b| **b != b'\\n').count() }}\n").as_bytes(),
                ),
                2 => buf.extend_from_slice(
                    format!("export const record_{line} = {{ id: \"item-{line}\", status: \"ready\", retries: {}, checksum: \"{:016x}\" }};\n", line % 5, line.wrapping_mul(0x9E37_79B9_7F4A_7C15))
                        .as_bytes(),
                ),
                _ => buf.extend_from_slice(
                    format!("    // step {line}: verified workspace snapshot without unexpected modifications across {0} entries\n", (line * 13) % 997).as_bytes(),
                ),
            }
            line += 1;
        }
        buf.truncate(size);
        buf
    }

    #[test]
    fn empty_leaks_finds_nothing_and_leaves_text_unchanged() {
        let leaks = Leaks::default();
        for text in [&b""[..], b"a", b"12345", b"123456", b"12345678901", b"123456789012", b"hello world with some longer content"] {
            assert_eq!(leaks.find(text).count(), 0);
            assert_eq!(leaks.cover(text), text);
        }
    }

    #[test]
    fn every_reference_form_and_alignment_is_found_and_covered() {
        for seed in 1..120u64 {
            let len = LEAST + (seed as usize % 53);
            let secret = draw(seed + 500, len);
            if !ref_is_drawn(secret.as_bytes()) {
                continue;
            }
            assert_eq!(is_drawn(secret.as_bytes()), ref_is_drawn(secret.as_bytes()), "seed {seed}");
            let mut leaks = Leaks::default();
            leaks.add(".env", format!("K_{seed}={secret}\n").as_bytes());
            for form in ref_forms(secret.as_bytes()) {
                for pad in 0..STEP {
                    let mut text = vec![b'~'; pad];
                    text.extend_from_slice(&form);
                    text.extend_from_slice(b"~~~");
                    let hit = leaks.find(&text).find(|(_, at, there)| *at == pad && *there == form.as_slice());
                    assert!(hit.is_some(), "seed {seed} pad {pad} missed form {:?}", String::from_utf8_lossy(&form));
                    let covered = leaks.cover(&text);
                    assert!(!covered.windows(form.len()).any(|w| w == form.as_slice()), "seed {seed} pad {pad} did not cover form");
                    assert!(covered.windows(format!("[K_{seed}]").len()).any(|w| w == format!("[K_{seed}]").as_bytes()), "seed {seed}");
                }
            }
        }
    }

    #[test]
    fn base64_and_forms_match_reference_for_all_lengths_and_shifts() {
        let mut state = 0x1234_5678_9abc_def0u64;
        for len in 0..=64 {
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (state >> 56) as u8
                })
                .collect();
            for shift in 0..3 {
                assert_eq!(base64(&bytes, shift), ref_base64(&bytes, shift), "len {len} shift {shift}");
            }
            if len >= LEAST {
                assert_eq!(forms(&bytes), ref_forms(&bytes), "forms len {len}");
            }
        }
        for fixed in [vec![0u8; 32], vec![0xffu8; 32], vec![b'+'; 20], vec![b'/'; 20], b"a+b/c+d/e+f/g+h/".to_vec()] {
            for shift in 0..3 {
                assert_eq!(base64(&fixed, shift), ref_base64(&fixed, shift));
            }
            assert_eq!(forms(&fixed), ref_forms(&fixed));
        }
    }

    #[test]
    fn is_drawn_matches_reference_across_random_and_edge_inputs() {
        let edges: &[&[u8]] = &[
            b"",
            b"aB1cD2eF3gH",
            b"aB1cD2eF3gH4",
            b"eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            b"123456789012345678",
            b"abcdefghijklmnop",
            b"ABCDEFGHIJKLMNOP",
            b"+++++++++++++++",
            b"a1_b2-c3+d4/e5F6G7",
            b"\xff\xfe\x00aB1cD2eF3gH4iJ5",
        ];
        for &edge in edges {
            assert_eq!(is_drawn(edge), ref_is_drawn(edge), "{edge:?}");
        }
        let mut state = 42u64;
        for seed in 0..500u64 {
            let len = seed as usize % 64;
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (state >> 56) as u8
                })
                .collect();
            assert_eq!(is_drawn(&bytes), ref_is_drawn(&bytes), "seed {seed}");
        }
    }

    #[test]
    fn multiple_secrets_sharing_a_six_byte_window_are_all_found() {
        let prefix = "Ab1Cd2";
        let mut env = String::new();
        let mut secrets = Vec::new();
        for i in 0..12u64 {
            let suffix = draw(800 + i, 24).replace(['+', '/'], "x");
            let secret = format!("{prefix}{suffix}");
            assert!(is_drawn(secret.as_bytes()), "seed {i}");
            env.push_str(&format!("S{i}={secret}\n"));
            secrets.push((format!("S{i}"), secret));
        }
        let mut leaks = Leaks::default();
        leaks.add(".env", env.as_bytes());
        for (name, secret) in &secrets {
            for pad in 0..STEP {
                let text = format!("{}{secret}!", ".".repeat(pad));
                let found: Vec<_> = leaks.find(text.as_bytes()).map(|(v, at, s)| (v.name.as_deref(), at, s)).collect();
                assert!(found.contains(&(Some(name.as_str()), pad, secret.as_bytes())), "missed {name} at pad {pad}: {found:?}");
            }
        }
        // Only the shared 6-byte window without the full secret must not trigger a match.
        let decoy = format!("before {prefix}000000000000000000000000 after");
        assert_eq!(leaks.find(decoy.as_bytes()).count(), 0);
    }

    fn draw_plain(mut seed: u64, size: usize) -> String {
        loop {
            let s = draw(seed, size).replace(['+', '/'], "x");
            if is_drawn(s.as_bytes()) {
                return s;
            }
            seed += 1;
        }
    }

    #[test]
    fn overlapping_matches_are_all_reported_and_covered_completely() {
        let p1 = draw_plain(901, 18);
        let p2 = draw_plain(950, 18);
        let composite = format!("{p1}+{p2}");
        let extended = format!("{p1}Zz9Yy8Xx7Ww6");
        assert!(is_drawn(p1.as_bytes()) && is_drawn(p2.as_bytes()) && is_drawn(composite.as_bytes()) && is_drawn(extended.as_bytes()));
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("COMP={composite}\nEXT={extended}\n").as_bytes());
        let text = format!("a={composite} b={extended} c={p1}{p2}");
        let found: Vec<_> = leaks.find(text.as_bytes()).map(|(_, at, s)| (at, s.to_vec())).collect();
        for expected in [composite.as_bytes(), p1.as_bytes(), p2.as_bytes(), extended.as_bytes()] {
            assert!(found.iter().any(|(_, s)| s.as_slice() == expected), "missed {:?}", String::from_utf8_lossy(expected));
        }
        let covered = leaks.cover(text.as_bytes());
        for expected in [composite.as_bytes(), p1.as_bytes(), p2.as_bytes(), extended.as_bytes()] {
            assert!(!covered.windows(expected.len()).any(|w| w == expected), "left uncovered {:?}", String::from_utf8_lossy(expected));
        }
    }

    #[test]
    fn duplicate_env_across_worktrees_keeps_the_first_value_and_finds_new_ones() {
        let s1 = draw(1001, 32).replace(['+', '/'], "a");
        let s2 = draw(1002, 32).replace(['+', '/'], "b");
        let s3 = draw(1003, 32).replace(['+', '/'], "c");
        let env1 = format!("KEY1={s1}\n# public: PUB={s3}\nPUB={s3}\n");
        let env2 = format!("KEY1={s1}\nKEY2={s2}\nPRIV={s3}\n");
        let mut leaks = Leaks::default();
        leaks.add(".env", env1.as_bytes());
        for i in 0..10 {
            leaks.add(&format!("/worktree-{i}/.env"), env1.as_bytes());
        }
        leaks.add("/other/.env", env2.as_bytes());

        // s1 keeps the first Value (from own `.env`), never overwritten by other worktrees.
        let t1 = format!("hit {s1}");
        let (v1, _, there1) = leaks.find(t1.as_bytes()).next().unwrap();
        assert_eq!((v1.path.as_str(), v1.name.as_deref(), there1), (".env", Some("KEY1"), s1.as_bytes()));
        // s2 (new in /other/.env) is found under /other/.env.
        let t2 = format!("hit {s2}");
        let (v2, _, there2) = leaks.find(t2.as_bytes()).next().unwrap();
        assert_eq!((v2.path.as_str(), v2.name.as_deref(), there2), ("/other/.env", Some("KEY2"), s2.as_bytes()));
        // s3 was public in env1, but hidden in env2 -> MUST STILL BE CAUGHT!
        let t3 = format!("hit {s3}");
        let (v3, _, there3) = leaks.find(t3.as_bytes()).next().unwrap();
        assert_eq!((v3.path.as_str(), v3.name.as_deref(), there3), ("/other/.env", Some("PRIV"), s3.as_bytes()));
        // Covering all three produces the expected redactions.
        let covered = String::from_utf8(leaks.cover(format!("{s1} {s2} {s3}").as_bytes())).unwrap();
        assert_eq!(covered, "[KEY1] [KEY2] [PRIV]");
    }

    #[test]
    fn non_utf8_binary_data_is_scanned_without_panicking() {
        let secret = draw(1101, 28).replace(['+', '/'], "q");
        assert!(is_drawn(secret.as_bytes()));
        let mut env = b"\xff\xfeBIN=\x80\x81\nREAL=".to_vec();
        env.extend_from_slice(secret.as_bytes());
        env.extend_from_slice(b"\n\x00\xff\xfe\x80\n");
        let mut leaks = Leaks::default();
        leaks.add(".env", &env);

        for pad in 0..STEP {
            let mut bin: Vec<u8> = (0u8..=255).collect();
            bin.extend(std::iter::repeat_n(0xFFu8, pad));
            let expected_at = bin.len();
            bin.extend_from_slice(secret.as_bytes());
            // Secret at the very end of the binary slice (no trailing bytes).
            let hit = leaks.find(&bin).find(|(_, at, s)| *at == expected_at && *s == secret.as_bytes());
            assert!(hit.is_some(), "missed secret at end with pad {pad}");
            let covered = leaks.cover(&bin);
            assert!(!covered.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
        // Binary buffer without secrets.
        let noise: Vec<u8> = (0..4096).map(|i| (i * 37) as u8).collect();
        assert_eq!(leaks.find(&noise).count(), 0);
    }

    #[test]
    fn hostile_duplicate_and_wide_lines_respect_most_cap() {
        let s = draw(1201, 36).replace(['+', '/'], "z");
        let repeated: String = (0..4000).map(|i| format!("K{i}={s}\n")).collect();
        let mut leaks = Leaks::default();
        leaks.add(".env", repeated.as_bytes());
        assert!(leaks.values.len() <= MOST);
        assert!(leaks.find(s.as_bytes()).next().is_some());

        // Single line with 1,000 '+'-separated drawn parts must also respect MOST.
        let wide: String = (0..1000).map(|i| draw(1300 + i, 18).replace(['+', '/'], "k")).collect::<Vec<_>>().join("+");
        let mut leaks = Leaks::default();
        leaks.add(".env", format!("WIDE={wide}\n").as_bytes());
        assert!(leaks.values.len() <= MOST);
        let first_part = wide.split('+').next().unwrap();
        assert!(leaks.find(first_part.as_bytes()).next().is_some());
    }

    #[test]
    #[ignore]
    fn bench_leaks() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn measure(runs: usize, mut f: impl FnMut()) -> (Duration, Vec<Duration>) {
            f(); // warmup
            let mut times = Vec::with_capacity(runs);
            for _ in 0..runs {
                let t0 = Instant::now();
                f();
                times.push(t0.elapsed());
            }
            let mut sorted = times.clone();
            sorted.sort();
            (sorted[runs / 2], times)
        }

        let (env50, secrets50) = sample_env(50, 0);
        let (env500, secrets500) = sample_env(500, 1000);
        let worktree_paths: Vec<String> = (0..50).map(|i| if i == 0 { ".env".into() } else { format!("/worktrees/agent-{i}/.env") }).collect();

        // 1a. Leaks::add: 50-secret .env across 50 worktrees
        let (med_add_50x50, runs_add_50x50) = measure(5, || {
            let mut leaks = Leaks::default();
            for path in &worktree_paths {
                leaks.add(black_box(path), black_box(env50.as_bytes()));
            }
            black_box(&leaks);
        });

        // 1b. Leaks::add: single 500-secret .env
        let (med_add_500, runs_add_500) = measure(5, || {
            let mut leaks = Leaks::default();
            leaks.add(black_box(".env"), black_box(env500.as_bytes()));
            black_box(&leaks);
        });

        // Build Leaks instances for find/cover benchmarks.
        let mut leaks50 = Leaks::default();
        for path in &worktree_paths {
            leaks50.add(path, env50.as_bytes());
        }
        let mut leaks500 = Leaks::default();
        leaks500.add(".env", env500.as_bytes());

        // 2. 16 MB realistic buffer (0 leaks, and 1 leak near end)
        let size_16m = 16 * 1024 * 1024;
        let buf_clean = realistic_buffer(size_16m);
        let mut buf_end_50 = buf_clean.clone();
        let needle50 = secrets50.last().unwrap().1.as_bytes();
        let pos50 = size_16m - 200;
        buf_end_50[pos50..pos50 + needle50.len()].copy_from_slice(needle50);
        let mut buf_end_500 = buf_clean.clone();
        let needle500 = secrets500.iter().rev().find(|(_, s)| leaks500.find(s.as_bytes()).next().is_some()).unwrap().1.as_bytes();
        let pos500 = size_16m - 200;
        buf_end_500[pos500..pos500 + needle500.len()].copy_from_slice(needle500);

        assert_eq!(leaks50.find(&buf_clean).count(), 0);
        assert!(leaks50.find(&buf_end_50).next().is_some());
        assert_eq!(leaks500.find(&buf_clean).count(), 0);
        assert!(leaks500.find(&buf_end_500).next().is_some());

        let (med_find_50_clean, runs_find_50_clean) = measure(5, || {
            let count = leaks50.find(black_box(&buf_clean)).count();
            assert_eq!(black_box(count), 0);
        });
        let (med_find_50_end, runs_find_50_end) = measure(5, || {
            let hit = leaks50.find(black_box(&buf_end_50)).next();
            assert!(black_box(hit).is_some());
        });
        let (med_find_500_clean, runs_find_500_clean) = measure(5, || {
            let count = leaks500.find(black_box(&buf_clean)).count();
            assert_eq!(black_box(count), 0);
        });
        let (med_find_500_end, runs_find_500_end) = measure(5, || {
            let hit = leaks500.find(black_box(&buf_end_500)).next();
            assert!(black_box(hit).is_some());
        });

        // 3. Leaks::cover: 1 MB check output containing 20 leaked secrets
        let size_1m = 1024 * 1024;
        let mut buf_cover = realistic_buffer(size_1m);
        let stride = size_1m / 21;
        for (i, (_, secret)) in secrets50.iter().take(20).enumerate() {
            let form = match i % 3 {
                0 => secret.as_bytes().to_vec(),
                1 => secret.replace('+', "%2B").replace('/', "%2F").into_bytes(),
                _ => ref_base64(secret.as_bytes(), 0),
            };
            let at = (i + 1) * stride;
            buf_cover[at..at + form.len()].copy_from_slice(&form);
        }
        let check_covered = leaks50.cover(&buf_cover);
        for (_, secret) in secrets50.iter().take(20) {
            assert!(!check_covered.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
        let (med_cover, runs_cover) = measure(5, || {
            let out = leaks50.cover(black_box(&buf_cover));
            black_box(out);
        });

        let mb = |bytes: usize, d: Duration| (bytes as f64 / (1024.0 * 1024.0)) / d.as_secs_f64();
        let ms = |d: Duration| d.as_secs_f64() * 1_000.0;
        let fmt_runs = |runs: &[Duration]| runs.iter().map(|d| format!("{:.3}ms", ms(*d))).collect::<Vec<_>>().join(", ");

        println!("\n=== Leaks Benchmark (median of 5, --release) ===");
        println!("add  50x50-secret .env : {:8.3} ms  [{}]", ms(med_add_50x50), fmt_runs(&runs_add_50x50));
        println!("add  1x500-secret .env : {:8.3} ms  [{}]", ms(med_add_500), fmt_runs(&runs_add_500));
        println!("find 16MB 0-leak (50w) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_50_clean), mb(size_16m, med_find_50_clean), fmt_runs(&runs_find_50_clean));
        println!("find 16MB 1-leak (50w) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_50_end), mb(size_16m, med_find_50_end), fmt_runs(&runs_find_50_end));
        println!("find 16MB 0-leak (500) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_500_clean), mb(size_16m, med_find_500_clean), fmt_runs(&runs_find_500_clean));
        println!("find 16MB 1-leak (500) : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_find_500_end), mb(size_16m, med_find_500_end), fmt_runs(&runs_find_500_end));
        println!("cover 1MB 20-leaks     : {:8.3} ms  ({:8.1} MB/s)  [{}]", ms(med_cover), mb(size_1m, med_cover), fmt_runs(&runs_cover));
    }
}
