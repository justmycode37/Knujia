//! What travels between a hub and the computers of the people in a project, which run its checks.
//!
//! The hub says what a computer should be running, and the computer says what it is running. Both do so
//! again and again, so nothing depends on a message that got lost, or on a hub that never ended.

use crate::Hash;
use crate::ids::ChangeId;
use crate::policy::Check;
use serde::{Deserialize, Serialize};

/// Checks to run on a snapshot, one after the other, up to the first one that fails.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// Random, so that no later hub has the same one again.
    pub id: u64,
    pub tree: Hash,
    pub checks: Vec<Check>,
}

/// What a computer says for as long as it looks after a project. The answer comes when it has something
/// to do.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Here {
    /// A random number that it keeps.
    pub computer: String,
    /// "Mac" or "Linux".
    pub system: String,
    /// How many snapshots it can work on at the same time.
    pub places: usize,
    /// What it is at right now.
    pub jobs: Vec<Job>,
    /// The newest change on trunk that it has heard of.
    pub trunk: ChangeId,
}

/// What it should do now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Work {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub begin: Vec<Job>,
    /// Nobody needs these any more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<u64>,
    /// The newest change, and the snapshots that have been trunk since the one it knew, the newest
    /// first. What is installed and built for them is worth keeping.
    pub trunk: ChangeId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landed: Vec<Hash>,
}

/// How a job goes on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct News {
    pub computer: String,
    pub job: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<Trouble>,
    /// Nothing more comes of it.
    pub is_over: bool,
}

/// What a check has said about a snapshot.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Found {
    pub tree: Hash,
    pub name: String,
    pub run: String,
    pub passed: bool,
    pub seconds: f64,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// What it measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<f64>,
    /// How many tests its runner says it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<i64>,
}

/// Why a computer can find out nothing right now. It is about the computer, and never about any work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    Disk,
    Memory,
    Other,
}
