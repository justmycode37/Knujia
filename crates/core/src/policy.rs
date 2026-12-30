use crate::ids::TaskId;
use crate::objects::MAX_FILE;
use crate::paths::Pattern;
use crate::{Result, err, fail, words};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The rules of a project. Only people change them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Commands that must pass on the merged result before anything lands.
    pub checks: Vec<Check>,
    /// Approvals needed from agents other than the author.
    pub approvals: u32,
    pub reviewers: Reviewers,
    /// Reviewers can't see each other's verdicts until they have given their own.
    pub blind_reviews: bool,
    /// When two agents add things in the same place or change neighbouring lines, keep both. Only
    /// done if there are checks to catch a wrong guess.
    pub keep_both: bool,
    /// How many states of trunk are checked at the same time.
    pub parallel_checks: u32,
    /// How many agents the hub keeps at work by itself, as long as there is something to do. None: 0.
    pub agents: u32,
    /// An agent silent for this long loses its task to the pool. Its saved work is handed on.
    pub agent_timeout_min: u32,
    pub max_file_mb: u32,
    /// How to run the product, so that people and agents can try it at any point in time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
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
}

fn main_branch() -> String {
    "main".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    /// Starts it. It must listen on the port in the variable PORT.
    pub run: String,
    /// Once, before it is started for the first time in a directory, such as "npm ci".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<String>,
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
    /// It gets no network, except for this computer itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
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

words! {
    pub enum Reviewers {
        Any = "any",
        /// Only reviewers that run on a different model than the author count.
        OtherModel = "other_model",
    }
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            checks: vec![],
            approvals: 0,
            reviewers: Reviewers::Any,
            blind_reviews: true,
            keep_both: true,
            parallel_checks: 2,
            agents: 3,
            agent_timeout_min: 30,
            max_file_mb: 20,
            preview: None,
            mirror: None,
        }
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
            err!("bad_policy", "{e}").next("Checks look like this: [{\"name\": \"tests\", \"run\": \"cargo test\", \"timeout_s\": 600, \"paths\": [\"src\"]}].")
        })?;
        next.check()?;
        Ok(next)
    }

    fn check(&self) -> Result<()> {
        for (name, value, min, max) in [
            ("approvals", self.approvals, 0, 10),
            ("parallel_checks", self.parallel_checks, 1, 16),
            ("agents", self.agents, 0, 50),
            ("agent_timeout_min", self.agent_timeout_min, 1, 1440),
            ("max_file_mb", self.max_file_mb, 1, (MAX_FILE >> 20) as u32),
        ] {
            if !(min..=max).contains(&value) {
                fail!("bad_policy", "{name} must be from {min} to {max}.");
            }
        }
        for (i, check) in self.checks.iter().enumerate() {
            let name = &check.name;
            if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_alphanumeric() || " _.-".contains(c)) {
                fail!("bad_policy", "Each check needs a short name.");
            }
            if self.checks[..i].iter().any(|other| other.name == *name) {
                fail!("bad_policy", "Two checks are named \"{name}\".");
            }
            if check.run.trim().is_empty() {
                fail!("bad_policy", "Check \"{name}\" needs a command in \"run\".");
            }
            if !(1..=7200).contains(&check.timeout_s) {
                fail!("bad_policy", "Check \"{name}\": timeout_s must be from 1 to 7200.");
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
        let policy = set(json!({ "approvals": 2, "checks": [{ "name": "tests", "run": "true" }], "reviewers": "other_model" })).unwrap();
        assert_eq!((policy.approvals, policy.checks[0].timeout_s, policy.reviewers, policy.keep_both), (2, 600, Reviewers::OtherModel, true));
        let policy = set(json!({ "mirror": { "remote": "https://example.org/x.git" } })).unwrap();
        assert_eq!(policy.mirror.as_ref().unwrap().branch, "main");
        assert_eq!(policy.with(json!({ "mirror": null }).as_object().unwrap()).unwrap(), Policy::default());
    }

    #[test]
    fn wrong_settings_are_refused() {
        for patch in [
            json!({ "approval": 1 }), json!({ "approvals": 11 }), json!({ "approvals": "1" }), json!({ "reviewers": "me" }), json!({ "checks": [{ "name": "a" }] }),
            json!({ "checks": [{ "name": "a", "run": " " }] }), json!({ "checks": [{ "name": "a", "run": "b" }, { "name": "a", "run": "c" }] }),
            json!({ "checks": [{ "name": "a", "run": "b", "timeout_s": 0 }] }), json!({ "checks": [{ "name": "../a", "run": "b" }] }),
        ] {
            assert!(set(patch.clone()).unwrap_err().is("bad_policy"), "{patch}");
        }
    }
}
