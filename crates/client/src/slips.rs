//! Little things that wait for the next request, each in a file of its own. So many processes can
//! add some at the same time, and one that dies in between leaves nothing broken.

use crate::connection::new_id;
use knujia_core::Result;
use std::path::PathBuf;

pub struct Slips(PathBuf);

/// More than a request should carry. The rest goes with the next one.
const MOST: usize = 200;

impl Slips {
    pub fn new(dir: PathBuf) -> Slips {
        Slips(dir)
    }

    pub fn add(&self, name: &str, data: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.0)?;
        // Whoever reads this must not find half of it.
        let new = self.0.join(format!(".{}", new_id()));
        std::fs::write(&new, data)?;
        Ok(std::fs::rename(new, self.0.join(name))?)
    }

    pub fn names(&self) -> Vec<String> {
        let list = std::fs::read_dir(&self.0).into_iter().flatten().flatten();
        list.filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| !name.starts_with('.')).take(MOST).collect()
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
