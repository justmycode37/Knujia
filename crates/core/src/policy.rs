use crate::ids::TaskId;
use crate::paths::Pattern;
use crate::{Result, err, fail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The rules of a project. Only people change them. Whatever a hub can find out by itself is none:
/// how long an agent may be silent, how many checks this computer can run at once, how the product
/// is started, and that a reviewer with another model sees more.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Commands that must pass on the merged result before anything lands.
    pub checks: Vec<Check>,
    /// Approvals needed from agents other than the author.
    pub approvals: u32,
    /// How many agents the hub keeps at work by itself, as long as there is something to do. None: 0.
    pub agents: u32,
    /// A Git repository that always has the newest trunk, such as one on GitHub.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirror: Option<Remote>,
}

/// What people push to this branch comes back as work to land.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    /// An address or a path, for the Git of whoever runs the hub.
    pub remote: String,
    #[serde(default = "main_branch")]
    pub branch: String,
    /// In whose name everything goes there, as in "Pat <pat@example.org>". Some services deploy only
    /// what comes from somebody they know. Changed later, it counts for what lands from then on.
    #[serde(rename = "as", default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

/// Whether Git can take this for a name and an address.
fn is_person(text: &str) -> bool {
    let is_plain = |part: &str| !part.trim().is_empty() && !part.contains(|c: char| c.is_control() || "<>".contains(c));
    text.strip_suffix('>').and_then(|text| text.split_once(" <")).is_some_and(|(name, address)| is_plain(name) && is_plain(address))
}

fn main_branch() -> String {
    "main".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    pub run: String,
    #[serde(default = "ten_minutes")]
    pub timeout_s: u32,
    /// Only needed when something in here changed. Empty means always.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The check also measures something: the last number it prints counts, and it must not get worse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
}

/// "Every command under 5 ms" is `{ "unit": "ms", "goal": 5 }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measure {
    pub unit: String,
    pub goal: f64,
    /// More is better, as with speed or coverage. By default less is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The person's wish that this number is about. Its stairs show every measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wish: Option<TaskId>,
}

fn ten_minutes() -> u32 {
    600
}

impl Check {
    pub fn new(name: &str, run: &str) -> Check {
        Check { name: name.into(), run: run.into(), timeout_s: ten_minutes(), paths: vec![], measure: None }
    }
}

impl Default for Policy {
    fn default() -> Policy {
        Policy { checks: vec![], approvals: 0, agents: 3, mirror: None }
    }
}

impl Policy {
    /// The policy with some settings changed.
    pub fn with(&self, patch: &Map<String, Value>) -> Result<Policy> {
        let mut all = serde_json::to_value(self)?;
        for (key, value) in patch {
            all[key] = value.clone();
        }
        let next: Policy = serde_json::from_value(all).map_err(|e| {
            let error = err!("bad_input", "{e}.");
            if patch.contains_key("checks") { error.next("Checks look like this: [{\"name\": \"tests\", \"run\": \"cargo test\", \"timeout_s\": 600, \"paths\": [\"src\"]}].") } else { error }
        })?;
        next.check()?;
        Ok(next)
    }

    fn check(&self) -> Result<()> {
        for (name, value, max) in [("approvals", self.approvals, 10), ("agents", self.agents, 50)] {
            if value > max {
                fail!("bad_input", "{name} must be from 0 to {max}.");
            }
        }
        if let Some(person) = self.mirror.as_ref().and_then(|mirror| mirror.person.as_ref()).filter(|person| !is_person(person)) {
            fail!("bad_input", "\"{person}\" is no name for a commit. It looks like this: Pat <pat@example.org>.");
        }
        for (i, check) in self.checks.iter().enumerate() {
            let name = &check.name;
            if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_alphanumeric() || " _.-".contains(c)) {
                fail!("bad_input", "Each check needs a short name.");
            }
            if self.checks[..i].iter().any(|other| other.name == *name) {
                fail!("bad_input", "Two checks are named \"{name}\".");
            }
            if check.run.trim().is_empty() {
                fail!("bad_input", "Check \"{name}\" needs a command in \"run\".");
            }
            if !(1..=7200).contains(&check.timeout_s) {
                fail!("bad_input", "Check \"{name}\": timeout_s must be from 1 to 7200.");
            }
            check.paths.iter().try_for_each(|p| Pattern::new(p).map(drop))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set(patch: Value) -> Result<Policy> {
        Policy::default().with(patch.as_object().unwrap())
    }

    #[test]
    fn settings_change_one_by_one() {
        let policy = set(json!({ "approvals": 2, "checks": [{ "name": "tests", "run": "true" }] })).unwrap();
        assert_eq!((policy.approvals, policy.checks[0].timeout_s), (2, 600));
        let policy = set(json!({ "mirror": { "remote": "https://example.org/x.git" } })).unwrap();
        assert_eq!(policy.mirror.as_ref().unwrap().branch, "main");
        for (person, is_right) in [("Pat <pat@example.org>", true), ("Pat", false), ("<a@b>", false), ("P <a@b>\nfrom x <>", false), ("P <>", false)] {
            assert_eq!(set(json!({ "mirror": { "remote": "x", "as": person } })).is_ok(), is_right, "{person}");
        }
        assert_eq!(policy.with(json!({ "mirror": null }).as_object().unwrap()).unwrap(), Policy::default());
    }

    #[test]
    fn wrong_settings_are_refused() {
        for patch in [
            json!({ "approval": 1 }), json!({ "approvals": 11 }), json!({ "approvals": "1" }), json!({ "checks": [{ "name": "a" }] }),
            json!({ "checks": [{ "name": "a", "run": " " }] }), json!({ "checks": [{ "name": "a", "run": "b" }, { "name": "a", "run": "c" }] }),
            json!({ "checks": [{ "name": "a", "run": "b", "timeout_s": 0 }] }), json!({ "checks": [{ "name": "../a", "run": "b" }] }),
        ] {
            assert!(set(patch.clone()).unwrap_err().is("bad_input"), "{patch}");
        }
    }
}
