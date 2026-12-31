//! Why a program ended, from what it printed. All of them print JSON, one object a line, and each
//! has its own words for the same few things that can go wrong.

use knujia_core::time::{Millis, now};
use serde_json::Value;

/// What a program has told about itself.
#[derive(Clone, Debug, Default)]
pub struct Said {
    /// What it calls the conversation.
    pub session: Option<String>,
    /// When its account can go on, if it is used up.
    resets: Option<Millis>,
    /// What it says went wrong.
    trouble: Option<String>,
    /// The last that isn't JSON, which is how a program complains that didn't even begin.
    rest: String,
    /// It has printed something since the last look.
    pub printed: bool,
}

/// Why a program isn't running any more.
#[derive(Clone, Debug, PartialEq)]
pub enum Ending {
    Fine,
    /// The conversation is full, or gone. It takes a new one.
    Forgot,
    /// The account is used up, until then if it said so.
    UsedUp(Option<Millis>),
    SignedOut,
    /// What it was let in with was refused, or its model, and it can be started with another.
    Refused,
    /// It can't use the model that it was started with. In its own words.
    NoModel(String),
    /// No connection, or its maker has a bad moment.
    Unreachable,
    /// Anything else, with its own words.
    Broken(String),
}

impl Said {
    pub fn hear(&mut self, line: &str) {
        self.printed = true;
        let Ok(Value::Object(said)) = serde_json::from_str(line) else {
            self.rest.push_str(line);
            let start = self.rest.len().saturating_sub(4000);
            self.rest = self.rest.split_off(self.rest.ceil_char_boundary(start));
            return;
        };
        let text = |key: &str| said.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
        if let Some(session) = text("session_id").or_else(|| text("thread_id")).or_else(|| text("conversation_id")) {
            self.session = Some(session.into());
        }
        let kind = text("type").unwrap_or_default();
        let limit = said.get("rate_limit_info").unwrap_or(&Value::Null);
        if limit["status"] == "rejected" {
            self.resets = limit["resetsAt"].as_i64().map(|seconds| seconds * 1000);
        }
        let failed = said.get("is_error") == Some(&Value::Bool(true)) || ["turn.failed", "error"].contains(&kind) || text("status").is_some_and(|status| status.eq_ignore_ascii_case("error"));
        if failed {
            let words = ["result", "message", "error", "errors", "response"].iter().filter_map(|key| said.get(*key));
            let plain = |words: &Value| words["message"].as_str().or(words.as_str()).map_or_else(|| words.to_string(), String::from);
            self.trouble = Some(words.map(plain).collect::<Vec<_>>().join(" "));
        } else if ["result", "turn.completed"].contains(&kind) {
            // It got over it.
            self.trouble = None;
        }
    }

    pub fn ending(&self, went_well: bool) -> Ending {
        let trouble = match &self.trouble {
            Some(trouble) => trouble,
            None if went_well => return Ending::Fine,
            None => &self.rest,
        };
        let lower = trouble.to_lowercase();
        let says = |words: &[&str]| words.iter().any(|word| lower.contains(word));
        // First, because some of them also say that signing in again may help.
        if says(&["selected model", "model is not supported", "not supported with the '", "not available with the claude", "not a recognized model", "model_not_found", "do not have access to it", "reasoning.effort", "reasoning_effort"]) {
            Ending::NoModel(knujia_core::reply::short(trouble.trim(), 1000))
        } else if says(&["no conversation found", "no rollout found", "conversation not found", "prompt is too long", "context window", "context length"]) {
            Ending::Forgot
        } else if says(&["hit your", "usage limit", "rate limit", "rate_limit", "quota", "resource_exhausted", "credit balance", "out of credits"]) {
            Ending::UsedUp(self.resets.or_else(|| time_in(&lower)).filter(|at| *at > now()))
        } else if says(&["/login", "codex login", "not logged in", "not signed in", "not currently signed in", "authentication", "unauthorized", "token has expired", "invalid api key", "failed to authenticate", "sign in again"]) {
            Ending::SignedOut
        } else if says(&["overloaded", "connection", "connect to", "network", "timed out", "timeout", "disconnected", "unreachable", "enotfound", "econn", "internal server error", "bad gateway", "unavailable"]) {
            Ending::Unreachable
        } else {
            Ending::Broken(knujia_core::reply::short(trouble.trim(), 1000))
        }
    }
}

/// The next time that the clock shows what a text such as "resets 3am" or "try again at 3:05 pm"
/// says. If it means another day, the program is asked in vain once a day, which costs nothing.
fn time_in(text: &str) -> Option<Millis> {
    let words: Vec<&str> = text.split_whitespace().map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric())).collect();
    let (hour, minute) = words.iter().enumerate().find_map(|(i, word)| {
        let (time, half) = match word.strip_suffix("am").map(|time| (time, "am")).or_else(|| word.strip_suffix("pm").map(|time| (time, "pm"))) {
            Some((time, half)) if !time.is_empty() => (time, half),
            _ => (*word, *words.get(i + 1).filter(|half| ["am", "pm"].contains(half))?),
        };
        let (hour, minute) = time.split_once(':').unwrap_or((time, "0"));
        let (hour, minute): (i32, i32) = (hour.parse().ok()?, minute.parse().ok()?);
        ((1..=12).contains(&hour) && (0..60).contains(&minute)).then_some((hour % 12 + if half == "pm" { 12 } else { 0 }, minute))
    })?;
    let clock = now() / 1000;
    // SAFETY: a struct of numbers for which zeros are fine. Both calls only use what they are given.
    let today = unsafe {
        let mut at: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&clock, &mut at).is_null() {
            return None;
        }
        (at.tm_hour, at.tm_min, at.tm_sec) = (hour, minute, 0);
        at.tm_isdst = -1;
        libc::mktime(&mut at)
    };
    Some(if today > clock { today } else { today + 86_400 } * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ending(lines: &[&str], went_well: bool) -> Ending {
        let mut said = Said::default();
        lines.iter().for_each(|line| said.hear(line));
        said.ending(went_well)
    }

    #[test]
    fn every_program_is_understood() {
        let soon = now() / 1000 + 5000;
        let limit = format!(r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{soon}}}}}"#);
        assert_eq!(ending(&[&limit, r#"{"type":"result","is_error":true,"result":"You've hit your session limit · resets 3am (Europe/Berlin)"}"#], false), Ending::UsedUp(Some(soon * 1000)));
        assert!(matches!(ending(&[r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Try again at 3:05 PM."}}"#], false), Ending::UsedUp(Some(_))));
        for (line, expected) in [
            (r#"{"status":"ERROR","error":"RESOURCE_EXHAUSTED: quota"}"#, Ending::UsedUp(None)),
            (r#"{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}"#, Ending::SignedOut),
            (r#"{"type":"result","is_error":true,"result":"Failed to authenticate. API Error: 401 OAuth access token has expired."}"#, Ending::SignedOut),
            (r#"{"type":"turn.failed","error":{"message":"Your access token could not be refreshed. Please log out and sign in again."}}"#, Ending::SignedOut),
            ("Not logged in. Run `codex login` or set CODEX_API_KEY.", Ending::SignedOut),
            ("No conversation found with session ID: abc", Ending::Forgot),
            (r#"{"type":"result","is_error":true,"result":"Prompt is too long"}"#, Ending::Forgot),
            (r#"{"type":"error","message":"stream disconnected before completion"}"#, Ending::Unreachable),
            (r#"{"type":"result","is_error":true,"result":"API Error: 529 Overloaded"}"#, Ending::Unreachable),
            ("Segmentation fault", Ending::Broken("Segmentation fault".into())),
        ] {
            assert_eq!(ending(&[line], false), expected, "{line}");
        }
    }

    #[test]
    fn a_model_that_a_program_does_not_know_is_not_its_end() {
        for line in [
            r#"{"type":"result","is_error":true,"result":"There's an issue with the selected model (claude-nope-9). It may not exist or you may not have access to it. Run --model to pick a different model."}"#,
            r#"{"type":"result","is_error":true,"result":"Claude Opus is not available with the Claude Pro plan. If you have updated your plan, run /logout and /login."}"#,
            r#"{"type":"turn.failed","error":{"message":"{\"detail\":\"The 'gpt-nope' model is not supported when using Codex with a ChatGPT account.\"}"}}"#,
            r#"{"type":"turn.failed","error":{"message":"Unsupported value: 'ultra' is not supported with the 'gpt-6-luna' model."}}"#,
        ] {
            assert!(matches!(ending(&[line], false), Ending::NoModel(_)), "{line}");
        }
    }

    #[test]
    fn what_an_agent_writes_about_is_not_its_own_trouble() {
        assert_eq!(ending(&[r#"{"type":"result","is_error":false,"result":"The page now says when you've hit your usage limit."}"#], true), Ending::Fine);
        assert_eq!(ending(&[r#"{"type":"error","message":"Reconnecting... stream disconnected"}"#, r#"{"type":"turn.completed"}"#], true), Ending::Fine);
    }

    #[test]
    fn a_conversation_has_a_name() {
        for key in ["session_id", "thread_id", "conversation_id"] {
            let mut said = Said::default();
            said.hear(&format!(r#"{{"type":"x","{key}":"abc"}}"#));
            said.hear("[1]");
            assert_eq!(said.session.as_deref(), Some("abc"));
        }
    }

    #[test]
    fn a_time_of_day_is_the_next_one() {
        for text in ["resets 3am (europe/berlin)", "try again at 11:59 pm.", "or try again at jan 3rd, 2027 12:30 am"] {
            let at = time_in(text).unwrap();
            assert!(at > now() && at <= now() + 90_000_000, "{text}");
        }
        for text in ["", "i am 5", "99pm", "3:75 am", "later"] {
            assert_eq!(time_in(text), None, "{text}");
        }
    }
}
