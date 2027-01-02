//! Which models agents run on. Their programs tell it, or they do.

use crate::rows::Agent;

/// Whether two agents run on different models. Whoever hasn't named one counts as their program, and if
/// nobody can tell, they don't differ.
pub fn differ(a: &Agent, b: &Agent) -> bool {
    let is_known = |of: fn(&Agent) -> &String| !of(a).is_empty() && !of(b).is_empty();
    if is_known(|agent| &agent.model) { !is_same(&a.model, &b.model) } else { is_known(|agent| &agent.program) && a.program != b.program }
}

/// One model has many names: "claude-opus-5-6[1m]" is what somebody else calls opus, and
/// "gemini-4-neon-high" is gemini-4-neon that thinks for longer. So they are the same if one name
/// says nothing but what the other says too, apart from numbers.
fn is_same(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (ours, theirs) = (words(&a), words(&b));
    if ours.is_empty() || theirs.is_empty() {
        return a == b;
    }
    ours.iter().all(|word| theirs.contains(word)) || theirs.iter().all(|word| ours.contains(word))
}

/// What says which one it is.
fn words(name: &str) -> Vec<&str> {
    const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
    // Nobody's name is that long, and somebody else has written it.
    name.split(|c: char| !c.is_alphanumeric()).filter(|w| w.starts_with(char::is_alphabetic) && !EFFORTS.contains(w)).take(20).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_the_same_by_all_of_its_names() {
        for (a, b) in [("claude-opus-5-6[1m]", "opus"), ("claude-opus-5-6", "Claude Opus 5.5"), ("gemini-4-neon-high", "gemini-4-neon-low"), ("gpt-6.3-astra", "openai/gpt-6.3-astra"), ("5.6", "5.6")] {
            assert!(is_same(a, b) && is_same(b, a), "{a} is {b}");
        }
        for (a, b) in [("claude-opus-5-6", "claude-sonnet-5-6"), ("gemini-4-pro", "gpt-6-pro"), ("o3", "o4-mini"), ("5.6", "opus"), ("5.6", "5.7")] {
            assert!(!is_same(a, b) && !is_same(b, a), "{a} isn't {b}");
        }
    }
}
