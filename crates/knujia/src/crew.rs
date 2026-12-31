//! What the hub needs of this computer to bring in agents of its own.

use knujia::guide::GUIDE;
use knujia::programs::{quoted, settings};
use knujia_client::{Client, Who, camp, folders};
use knujia_core::{Result, err};
use knujia_hub::crew::{Host, Walls};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Computer {
    pub home: PathBuf,
    /// The address of the hub.
    pub hub: String,
    pub keys: Keys,
}

/// What the person signs programs in with, by the name of its variable.
pub type Keys = BTreeMap<String, String>;

fn me() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| "knujia".into())
}

impl Host for Computer {
    fn seat(&self, project: &str, program: &str, model: &str) -> Result<(String, PathBuf)> {
        let folder = folders(&self.home).into_iter().find(|(_, config)| config.hub == self.hub && config.project == project);
        let (folder, config) = folder.ok_or_else(|| err!("no_folder", "The project {project} has no folder on this computer.").status(409).next(format!("In an empty directory, run knujia init {project}.")))?;
        // Its program has no conversation yet. The directory will tell who it is.
        let session = Some(format!("{project}-{}", knujia_core::time::now()));
        let model = Some(model).filter(|model| !model.is_empty()).map(String::from);
        let client = Client::find(&camp(&self.home, &folder, &config)?, Who { model, client: Some(program.into()), session, name: None })?;
        client.joins_crew()?;
        client.call("keep", json!({}))?;
        let name = client.agent().ok_or_else(|| err!("internal", "The new agent has no name.").status(500))?;
        Ok((name.into(), client.dir().into()))
    }

    fn save(&self, dir: &Path) -> Result<()> {
        Client::find(dir, Who::default())?.call("keep", json!({})).map(drop)
    }

    fn settings(&self, program: &str) -> Vec<String> {
        settings(program, format!("KNUJIA_HOME={} {}", quoted(&self.home.to_string_lossy()), quoted(&me().to_string_lossy())))
    }

    fn bin(&self) -> PathBuf {
        me().parent().map_or_else(PathBuf::new, Path::to_path_buf)
    }

    fn key(&self, name: &str) -> Option<&str> {
        self.keys.get(name).map(String::as_str)
    }

    fn guide(&self) -> &str {
        GUIDE
    }

    fn person(&self) -> PathBuf {
        // Without a home there is nothing that would have to be closed.
        std::env::home_dir().and_then(|home| home.canonicalize().ok()).unwrap_or_else(|| "/nowhere".into())
    }

    fn lobby(&self) -> PathBuf {
        self.home.join("hub/lobby")
    }

    fn walls(&self, dir: &Path) -> Walls {
        // <project>/.knujia/agents/<name>: the others have tokens of their own.
        let project = dir.ancestors().nth(2).filter(|above| above.ends_with(".knujia")).map(Path::to_path_buf);
        // Says to whoever is in there which hub and project it belongs to, and so has to come from outside.
        let config = project.iter().map(|project| project.join("config.json"));
        let open = [self.home.join("bin"), me()].into_iter().chain(config).collect();
        let closed = [self.person(), self.home.clone()].into_iter().chain(project.clone()).collect();
        Walls { closed, open, own: vec![dir.into()], ..Walls::default() }
    }
}
