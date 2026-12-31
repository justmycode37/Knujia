//! Little things that wait for the next request, each in a file of its own. So many processes can
//! add some at the same time, and one that dies in between leaves nothing broken.

use crate::connection::{is_id, new_id};
use knujia_core::{Result, fail};
use std::path::PathBuf;

pub struct Slips(PathBuf);

/// More than a request should carry. The rest goes with the next one.
const MOST: usize = 200;

impl Slips {
    pub fn new(dir: PathBuf) -> Slips {
        Slips(dir)
    }

    pub fn add(&self, name: &str, data: &[u8]) -> Result<()> {
        if self.is_link() {
            fail!("damaged", "{} is a link.", self.0.display());
        }
        std::fs::create_dir_all(&self.0)?;
        // Whoever reads this must not find half of it.
        let new = self.0.join(format!(".{}", new_id()));
        std::fs::write(&new, data)?;
        Ok(std::fs::rename(new, self.0.join(name))?)
    }

    fn is_link(&self) -> bool {
        self.0.symlink_metadata().is_ok_and(|meta| meta.is_symlink())
    }

    /// Only those that we have written. An agent can put anything there, also a link to a directory
    /// with files of others, and what is named here gets deleted.
    pub fn names(&self) -> Vec<String> {
        if self.is_link() {
            return vec![];
        }
        let list = std::fs::read_dir(&self.0).into_iter().flatten().flatten();
        list.filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| is_id(name)).take(MOST).collect()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(name)).ok()
    }

    /// Whoever got them has got them.
    pub fn remove(&self, names: &[String]) {
        for name in names {
            _ = std::fs::remove_file(self.0.join(name));
        }
    }
}
