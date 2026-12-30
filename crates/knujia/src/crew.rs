//! What the hub needs of this computer to bring in agents of its own.

use crate::guide::GUIDE;
use crate::programs::quoted;
use knujia_client::{Client, Who, folders};
use knujia_core::{Result, err};
use knujia_hub::crew::{Host, Walls};
use serde_json::json;
use std::path::{Path, PathBuf};

pub struct Computer {
    pub home: PathBuf,
    /// The address of the hub.
    pub hub: String,
}

/// Where people keep the keys to other things, and where their browsers are signed in.
const KEYS: &[&str] = &[
    ".ssh", ".aws", ".gnupg", ".netrc", ".git-credentials", ".npmrc", ".pypirc", ".azure", ".kube", ".docker", ".config/gh", ".config/gcloud", ".config/op", ".password-store",
    "Library/Keychains", "Library/Cookies", "Library/Safari", "Library/Containers/com.apple.Safari", "Library/Application Support/Google/Chrome", "Library/Application Support/Firefox",
    "Library/Application Support/BraveSoftware", "Library/Application Support/Microsoft Edge", "Library/Application Support/Arc", "Library/Application Support/Chromium",
    "Library/Application Support/Vivaldi", ".local/share/keyrings", ".mozilla", ".config/google-chrome", ".config/chromium", ".config/BraveSoftware", ".config/microsoft-edge", "snap/firefox",
];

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

    fn walls(&self, dir: &Path) -> Walls {
        let person = std::env::home_dir().unwrap_or_default();
        let mut closed: Vec<PathBuf> = KEYS.iter().map(|name| person.join(name)).filter(|path| path.exists()).collect();
        closed.push(self.home.clone());
        // <project>/.knujia/agents/<name>: the others have tokens of their own.
        closed.extend(dir.ancestors().nth(2).filter(|above| above.ends_with(".knujia")).map(Path::to_path_buf));
        Walls { closed, open: vec![self.home.join("bin"), me()], own: vec![dir.into()], ..Walls::default() }
    }
}
