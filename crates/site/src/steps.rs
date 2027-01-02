//! What Kiwi can do: lead to the page where the person does it. The model only names a step, in a last line of its answer
//! such as `[step bring github.com/pat/shop]`. What stands on the card, and where it leads, is from here, so nothing that
//! the model says can do anything, nor pretend to be something else.

use crate::bring::is_plain;
use maud::{Html, html};

const BEGIN: &str = "[step ";

/// What people read of an answer, and the step that it names. While the answer is still coming, its last line may be the
/// beginning of one.
pub fn apart(said: &str) -> (&str, Option<&str>) {
    let end = said.trim_end();
    let at = end.rfind('\n').map_or(0, |at| at + 1);
    let line = end[at..].trim_start();
    if line.is_empty() || !(line.starts_with(BEGIN) || BEGIN.starts_with(line)) {
        return (said, None);
    }
    let step = line.strip_prefix(BEGIN).and_then(|rest| rest.strip_suffix(']')).map(str::trim);
    (end[..at].trim_end(), step)
}

/// One button, and one sentence on what comes then. `None` for what isn't a step.
pub fn card(step: &str, is_far: bool) -> Option<Html> {
    const BRING: &str = "You see first what will happen, and nothing does before you say yes. GitHub stays as it is.";
    let (name, about) = step.split_once(' ').unwrap_or((step, ""));
    let to = |address: &str, button: &str, then: &str| html! { aside class="step" { p { (then) } a class="primary" href=(address) { (button) } } };
    Some(match name {
        "bring" if is_plain(about.trim()) => to(&format!("/new/github?link={}", about.trim()), "Bring it over", BRING),
        "bring" => to("/new/github", "Bring one from GitHub", BRING),
        "new" => to("/new", "New project", "It only needs a name."),
        "agents" if is_far => to("/in", "Connect a computer", "You get one line to type there, and its agents know Knujia."),
        "agents" => html! { aside class="step" { p { "Type this in the project’s folder, and the agents on this computer know Knujia there." } p { code { "~/.knujia/bin/knujia connect" } } } },
        // On one's own hub there is nobody to invite.
        "invite" if is_far => to("/projects", "Choose the project", "At the top of its page Team is “Invite a friend”, which makes a link for one person."),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_never_read_as_words_not_even_half_of_it() {
        let whole = "Gladly.\n\n[step bring github.com/pat/shop]";
        for end in (0..=whole.len()).filter(|end| *end > 9) {
            assert_eq!(apart(&whole[..end]).0, "Gladly.", "{end}");
        }
        assert_eq!(apart(&format!("{whole}\n")), ("Gladly.", Some("bring github.com/pat/shop")));
        assert_eq!(apart("[step new]"), ("", Some("new")));
        for words in ["", "Hello", "It says [step new] there.", "[1] is a number", "a\n[steps are nice"] {
            assert_eq!(apart(words), (words, None));
        }
    }

    #[test]
    fn whatever_the_model_says_leads_only_to_pages_of_ours() {
        for step in ["bring github.com/pat/shop", "bring javascript:alert(1)//", "bring https://evil.example/a\" onclick=\"x", "bring <b>", "new", "agents", "invite", "bring"] {
            for is_far in [true, false] {
                let card = card(step, is_far).map(maud::Html::into_string).unwrap_or_default();
                let addresses: Vec<&str> = card.split("href=\"").skip(1).map(|rest| rest.split('"').next().unwrap()).collect();
                assert!(addresses.iter().all(|to| to.starts_with("/new") || ["/in", "/projects"].contains(to)) && !card.contains("onclick") && !card.contains("<b>"), "{card}");
            }
        }
        assert!(card("delete everything", false).is_none() && card("invite", false).is_none() && card("", true).is_none());
    }
}
