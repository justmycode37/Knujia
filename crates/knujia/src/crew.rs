//! What the hub needs of this computer to bring in agents of its own.

use crate::guide::GUIDE;
use crate::programs::quoted;
use knujia_client::{Client, Who, folders};
use knujia_core::{Result, err};
use knujia_hub::crew::Host;
use serde_json::json;
use std::path::{Path, PathBuf};

pub struct Computer {
    pub home: PathBuf,
    /// The address of the hub.
    pub hub: String,
}

/// Where people keep the keys to other things.
const KEYS: [&str; 6] = [".ssh", ".aws", ".gnupg", ".netrc", ".config/gh", ".config/gcloud"];

fn me() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| "knujia".into())
}

impl Host for Computer {
    fn seat(&self, project: &str, program: &str, model: &str) -> Result<(String, PathBuf)> {
        let folder = folders(&self.home, &self.hub).into_iter().find(|(_, name)| name == project);
        let (folder, _) = folder.ok_or_else(|| err!("no_folder", "The project {project} has no folder on this computer.").status(409).next(format!("In an empty directory, run knujia init {project}.")))?;
        // Its program has no conversation yet. The directory will tell who it is.
        let session = Some(format!("{project}-{}", knujia_core::time::now()));
        let model = Some(model).filter(|model| !model.is_empty()).map(String::from);
        let client = Client::find(&folder, Who { model, client: Some(program.into()), session, name: None })?;
        client.call("keep", json!({}))?;
        let name = client.agent().ok_or_else(|| err!("internal", "The new agent has no name.").status(500))?;
        Ok((name.into(), client.dir().into()))
    }

    fn save(&self, dir: &Path) -> Result<()> {
        Client::find(dir, Who::default())?.call("keep", json!({})).map(drop)
    }

    fn knujia(&self) -> String {
        format!("KNUJIA_HOME={} {}", quoted(&self.home.to_string_lossy()), quoted(&me().to_string_lossy()))
    }

    fn bin(&self) -> PathBuf {
        me().parent().map_or_else(PathBuf::new, Path::to_path_buf)
    }

    fn guide(&self) -> &str {
        GUIDE
    }

    fn closed(&self) -> Vec<PathBuf> {
        let person = std::env::home_dir().unwrap_or_default();
        let ours = ["hub", "credentials.json"].map(|name| self.home.join(name));
        ours.into_iter().chain(KEYS.map(|name| person.join(name))).collect()
    }
}
