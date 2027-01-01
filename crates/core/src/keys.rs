//! Keys that open something, such as an account that costs money. Trunk is no place for them: it
//! is mirrored, and everybody who gets the project gets it with everything it ever was.

use crate::diff::is_text;
use std::collections::HashSet;

/// Whose key it is, what it begins with, and how much follows at least.
const KEYS: &[(&str, &str, usize)] = &[
    ("Anthropic", "sk-ant-", 80),
    ("OpenAI", "sk-proj-", 40),
    ("OpenAI", "sk-svcacct-", 40),
    ("OpenRouter", "sk-or-v1-", 60),
    ("Stripe", "sk_live_", 24),
    ("Stripe", "rk_live_", 24),
    // With this one nobody can pay.
    ("Stripe", "sk_test_", usize::MAX),
    ("ElevenLabs", "sk_", 48),
    ("GitHub", "ghp_", 36),
    ("GitHub", "gho_", 36),
    ("GitHub", "ghs_", 36),
    ("GitHub", "github_pat_", 80),
    ("GitLab", "glpat-", 20),
    ("AWS", "AKIA", 16),
    ("Google", "AIza", 35),
    ("Hugging Face", "hf_", 34),
    ("npm", "npm_", 36),
    ("Slack", "xoxb-", 40),
    ("Slack", "xoxp-", 40),
    ("Supabase", "sb_secret_", 30),
    ("xAI", "xai-", 70),
];

pub struct Key<'a> {
    pub line: usize,
    pub whose: &'static str,
    pub text: &'a [u8],
}

/// The first key in a file that wasn't in it before.
pub fn added<'a>(path: &str, before: &[u8], text: &'a [u8]) -> Option<Key<'a>> {
    new(path, before, text).into_iter().next()
}

/// All of them.
pub fn new<'a>(path: &str, before: &[u8], text: &'a [u8]) -> Vec<Key<'a>> {
    let mut found = find(path, text);
    if !found.is_empty() {
        let known: HashSet<_> = find(path, before).into_iter().map(|key| key.text).collect();
        found.retain(|key| !known.contains(key.text));
    }
    found
}

/// All keys in a file, except those that say they are fake, in their line or in the file's name,
/// and those that nobody has drawn at random.
pub fn find<'a>(path: &str, text: &'a [u8]) -> Vec<Key<'a>> {
    let mut found = vec![];
    if !is_text(text) || says_fake(path.as_bytes()) {
        return found;
    }
    let mut lines = text.split(|c| *c == b'\n').enumerate().peekable();
    while let Some((at, line)) = lines.next() {
        let before = found.len();
        if line.trim_ascii_start().starts_with(b"-----BEGIN ") && line.trim_ascii_end().ends_with(b"PRIVATE KEY-----") {
            found.extend(lines.peek().filter(|(_, next)| next.len() >= 40 && is_random(next)).map(|(_, next)| Key { line: at + 1, whose: "a server or a person", text: next }));
        }
        for word in line.split(|c| !c.is_ascii_alphanumeric() && !b"_-".contains(c)) {
            if let Some((whose, begin, least)) = KEYS.iter().find(|(_, begin, _)| word.starts_with(begin.as_bytes()))
                && word.len() - begin.len() >= *least
                && is_random(&word[begin.len()..])
            {
                found.push(Key { line: at + 1, whose, text: word });
            }
        }
        if found.len() > before && says_fake(line) {
            found.truncate(before);
        }
    }
    found
}

fn says_fake(text: &[u8]) -> bool {
    text.windows(4).any(|w| w.eq_ignore_ascii_case(b"fake")) || text.windows(7).any(|w| w == b"EXAMPLE")
}

/// Not "xxxxxxxx", and not "abcdefgh1234".
pub(crate) fn is_random(key: &[u8]) -> bool {
    let mut seen = [false; 256];
    key.iter().for_each(|c| seen[*c as usize] = true);
    seen.iter().filter(|seen| **seen).count() >= 9 && !key.windows(5).any(|w| w.windows(2).all(|p| p[0].wrapping_add(1) == p[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drawn here, so that nobody takes this file for a leak.
    fn key(begin: &str, more: usize) -> String {
        let mut state = 7u64;
        let mut draw = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"[(state >> 59) as usize] as char
        };
        begin.to_string() + &(0..more).map(|_| draw()).collect::<String>()
    }

    fn found(path: &str, text: &str) -> Vec<(usize, &'static str)> {
        find(path, text.as_bytes()).iter().map(|k| (k.line, k.whose)).collect()
    }

    #[test]
    fn a_key_is_found_wherever_it_stands() {
        for (whose, begin, least) in KEYS.iter().filter(|k| k.2 < usize::MAX) {
            let key = key(begin, *least);
            for text in [format!("a\nconst k = \"{key}\";\n"), format!("\nK={key}"), format!("\nhttps://me:{key}@host/x"), format!("\r\nBearer {key}, and so on\r\n")] {
                assert_eq!(found("a.js", &text), [(2, *whose)], "{text}");
            }
        }
        let pem = format!("-----BEGIN {}PRIVATE KEY-----\n{}\n", "RSA ", key("MIIE", 60));
        assert_eq!(found("a.pem", &pem), [(1, "a server or a person")]);
        assert_eq!(found("fake.pem", &pem), []);
    }

    #[test]
    fn only_a_new_key_counts() {
        let (old, new) = (key("ghp_", 36), key("AKIA", 16));
        let before = format!("a = {old}\n");
        assert!(added("a", before.as_bytes(), format!("\n\nb = {old}\n").as_bytes()).is_none());
        let text = format!("{before}b = {new}\n");
        assert_eq!(added("a", before.as_bytes(), text.as_bytes()).map(|k| (k.line, k.whose)), Some((2, "AWS")));
        // It was said to be fake, and now it isn't any more.
        assert!(added("a", format!("{old} fake").as_bytes(), old.as_bytes()).is_some());
    }

    #[test]
    fn what_opens_nothing_is_no_key() {
        let real = key("sk_live_", 24);
        for text in [
            format!("{real} // fake"),
            format!("FAKE_KEY={real}"),
            key("sk_test_", 90),
            format!("AKIAIOSFODNN7{}", "EXAMPLE"),
            "sk_live_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".into(),
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789".into(),
            "const sk_live_key_of_the_shop = read();".into(),
            "-----BEGIN PRIVATE KEY-----\n...\n-----BEGIN PRIVATE KEY-----".into(),
        ] {
            assert_eq!(found("a.js", &text), [], "{text}");
        }
    }
}
