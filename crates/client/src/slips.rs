//! Little things that wait for the next request, each in a file of its own. So many processes can
//! add some at the same time, and one that dies in between leaves nothing broken.

use crate::connection::is_id;
use knujia_core::Result;
use knujia_folder::Own;
use std::path::{Path, PathBuf};

pub struct Slips {
    root: PathBuf,
    /// Where they are in there.
    name: &'static str,
}

/// More than a request should carry. The rest goes with the next one.
const MOST: usize = 200;

impl Slips {
    pub fn new(root: &Path, name: &'static str) -> Slips {
        Slips { root: root.into(), name }
    }

    pub fn add(&self, name: &str, data: &[u8]) -> Result<()> {
        Ok(Own::make(&self.root, self.name.as_ref())?.write(name, data)?)
    }

    fn own(&self) -> Option<Own> {
        Own::open(&self.root, self.name.as_ref()).ok()
    }

    /// Only those that we have written. An agent can put anything there, and what is named here
    /// gets deleted.
    pub fn names(&self) -> Vec<String> {
        let all = self.own().and_then(|own| own.names().ok()).unwrap_or_default();
        all.into_iter().filter(|name| is_id(name)).take(MOST).collect()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.own()?.read(name).ok()
    }

    /// Whoever got them has got them.
    pub fn remove(&self, names: &[String]) {
        if let Some(own) = self.own() {
            names.iter().for_each(|name| own.remove(name));
        }
    }
}
