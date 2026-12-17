use std::{collections::BTreeMap, path::Path};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::{PkgError, Result};

/// `plugin.toml` at the root of a package.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// Package id to semver requirement. The package manager installs and orders these.
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    /// The process the core starts to get this package's tools and hooks.
    #[serde(default)]
    pub entry: Option<Entry>,
    /// The ES module the UI imports to get this package's interface.
    #[serde(default)]
    pub ui: Option<UiEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Program and arguments, run with the package directory as the working directory.
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiEntry {
    /// Path of the module inside the package, e.g. `ui/index.js`.
    pub module: String,
}

impl Manifest {
    pub fn from_toml(text: &str) -> Result<Self> {
        let manifest: Self =
            toml::from_str(text).map_err(|error| PkgError::Manifest(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub async fn read(dir: &Path) -> Result<Self> {
        let path = dir.join("plugin.toml");
        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|error| PkgError::Io {
                path: path.clone(),
                error: error.to_string(),
            })?;
        Self::from_toml(&text)
    }

    pub fn version(&self) -> Result<Version> {
        Version::parse(&self.version)
            .map_err(|error| PkgError::Manifest(format!("version `{}`: {error}", self.version)))
    }

    pub fn requirements(&self) -> Result<BTreeMap<String, VersionReq>> {
        self.dependencies
            .iter()
            .map(|(id, req)| {
                VersionReq::parse(req)
                    .map(|req| (id.clone(), req))
                    .map_err(|error| PkgError::Manifest(format!("dependency `{id}`: {error}")))
            })
            .collect()
    }

    pub fn validate(&self) -> Result<()> {
        if !valid_id(&self.id) {
            return Err(PkgError::Manifest(format!(
                "id `{}` must be 1-64 characters of a-z, 0-9, - and _",
                self.id
            )));
        }
        if self.name.trim().is_empty() {
            return Err(PkgError::Manifest("name cannot be empty".into()));
        }
        self.version()?;
        for id in self.dependencies.keys() {
            if !valid_id(id) {
                return Err(PkgError::Manifest(format!(
                    "dependency id `{id}` is invalid"
                )));
            }
            if id == &self.id {
                return Err(PkgError::Manifest(
                    "a package cannot depend on itself".into(),
                ));
            }
        }
        self.requirements()?;
        if let Some(entry) = &self.entry
            && entry.command.iter().all(|part| part.trim().is_empty())
        {
            return Err(PkgError::Manifest("entry.command cannot be empty".into()));
        }
        if let Some(ui) = &self.ui
            && !safe_relative(&ui.module)
        {
            return Err(PkgError::Manifest(format!(
                "ui.module `{}` must be a relative path inside the package",
                ui.module
            )));
        }
        Ok(())
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

fn safe_relative(path: &str) -> bool {
    let path = Path::new(path);
    !path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_manifest_and_rejects_bad_ones() {
        let manifest = Manifest::from_toml(
            r#"
            id = "hello"
            name = "Hello"
            version = "0.2.1"
            [dependencies]
            other = "^1.0"
            [entry]
            command = ["node", "server.js"]
            [ui]
            module = "ui/index.js"
            "#,
        )
        .unwrap();
        assert_eq!(manifest.version().unwrap(), Version::new(0, 2, 1));
        assert_eq!(
            manifest.requirements().unwrap()["other"],
            VersionReq::parse("^1.0").unwrap()
        );
        assert_eq!(manifest.entry.unwrap().command, ["node", "server.js"]);

        assert!(Manifest::from_toml("id = \"Hello\"\nname = \"x\"\nversion = \"1.0.0\"").is_err());
        assert!(Manifest::from_toml("id = \"x\"\nname = \"x\"\nversion = \"one\"").is_err());
        assert!(
            Manifest::from_toml(
                "id = \"x\"\nname = \"x\"\nversion = \"1.0.0\"\n[ui]\nmodule = \"../x.js\""
            )
            .is_err()
        );
        assert!(
            Manifest::from_toml(
                "id = \"x\"\nname = \"x\"\nversion = \"1.0.0\"\n[dependencies]\nx = \"1\""
            )
            .is_err()
        );
    }
}
