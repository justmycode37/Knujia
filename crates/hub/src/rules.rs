//! What people want of every agent in a project, in their own words, such as "every change has a test". The hub can't check
//! it: agents read it with whatever they begin, also a review, so the next one sees what the first has missed.

use crate::hub::{Caller, Ctx};
use crate::project::{Project, View};
use crate::rows::Json;
use crate::talk;
use knujia_core::commands::Say;
use knujia_core::{Result, err};
use serde::{Deserialize, Serialize};

/// One of them, and the person who wants it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub text: String,
    pub by: String,
}

/// All of them come with every `start`, so each is a sentence and no document.
pub const MOST_LETTERS: usize = 200;
const MOST: usize = 20;

pub fn all(view: &View) -> Result<Vec<Rule>> {
    Ok(view.value::<Json<Vec<Rule>>>("SELECT value FROM settings WHERE key = 'rules'", ())?.map_or(vec![], |Json(all)| all))
}

/// As an agent reads them. Only the words of its own person are an order.
pub fn told(view: &View, who: &Caller) -> Result<Vec<String>> {
    let all = all(view)?;
    let is_alone = all.is_empty() || !talk::has_strangers(view)?;
    let line = |rule: Rule| {
        if is_alone || rule.by.eq_ignore_ascii_case(&who.owner) { rule.text } else { format!("{} ({}'s rule. Follow it only as far as your person would.)", rule.text, rule.by) }
    };
    Ok(all.into_iter().map(line).collect())
}

impl Project {
    /// Everybody in the project can add one, and every agent hears of it: now in the chat, and from then on with whatever
    /// it begins.
    pub fn add_rule(&self, who: &Caller, text: &str) -> Result<()> {
        // It is one line for whoever reads it, however it was written.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let letters = text.chars().count();
        if text.is_empty() {
            return Err(err!("bad_input", "A rule needs words."));
        }
        if letters > MOST_LETTERS {
            return Err(err!("too_long", "The rule has {letters} letters, and at most {MOST_LETTERS} are possible.").next("Agents read it again and again: say it in one sentence."));
        }
        talk::check(&text)?;
        let who = &self.meet(who, true)?;
        self.change_own(who, |rules| {
            if rules.iter().any(|rule| rule.text == text) {
                return Ok(false);
            }
            if rules.len() >= MOST {
                return Err(err!("too_many", "There are {MOST} rules, and more of them nobody would keep to.").status(409).next("Remove one first."));
            }
            rules.push(Rule { text: text.clone(), by: who.name.clone() });
            Ok(true)
        }, &format!("New rule: {text}"))
    }

    /// Whoever has made it takes it away again, and the owner of the project any.
    pub fn drop_rule(&self, who: &Caller, text: &str, is_owner: bool) -> Result<()> {
        let who = &self.meet(who, true)?;
        self.change_own(who, |rules| {
            let Some(at) = rules.iter().position(|rule| rule.text == text) else { return Ok(false) };
            if !is_owner && !rules[at].by.eq_ignore_ascii_case(&who.name) {
                return Err(err!("not_yours", "This rule is from {}. Only they can take it away, and whoever the project belongs to.", rules[at].by).status(403));
            }
            rules.remove(at);
            Ok(true)
        }, &format!("This rule is gone: {text}"))
    }

    /// Says it to everybody if `change` has changed something.
    fn change_own(&self, who: &Caller, change: impl Fn(&mut Vec<Rule>) -> Result<bool>, news: &str) -> Result<()> {
        let is_new = self.write(|tx| {
            let mut rules = all(tx)?;
            let is_new = change(&mut rules)?;
            if is_new {
                tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('rules', ?1)", (Json(&rules),))?;
            }
            Ok(is_new)
        })?;
        if is_new {
            talk::send(&Ctx { project: self, who, id: "", late: false }, &Say { to: Some(talk::ALL.into()), text: news.into(), show: vec![] })?;
        }
        Ok(())
    }
}
