use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::{
    Index, IndexVersion, Manifest, PkgError, Registry, Result,
    archive::{extract_tar_gz, sha256_hex},
    index::{fetch_bytes, index_location, resolve_url},
    manifest::valid_id,
    resolve::{Resolution, resolve},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Registry { registry: String, archive: String },
    Local { path: PathBuf },
    Link { path: PathBuf },
}

/// One installed package, as recorded in `lock.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub source: Source,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Lock {
    #[serde(default)]
    packages: BTreeMap<String, Installed>,
    /// What the user asked for, by id and requirement. Everything else is a dependency.
    #[serde(default)]
    explicit: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    registries: Vec<Registry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct InstallReport {
    pub installed: Vec<Installed>,
    pub removed: Vec<String>,
    pub unchanged: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    pub id: String,
    pub description: String,
    pub latest: String,
    pub installed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageInfo {
    pub id: String,
    pub installed: Option<Installed>,
    pub available: Vec<AvailableVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AvailableVersion {
    pub version: String,
    pub registry: String,
    pub dependencies: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub id: String,
    pub kind: ChangeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Installed,
    Updated,
    Removed,
    Enabled,
    Disabled,
    /// The files of the package changed (a linked package, or one edited in place).
    Changed,
}

struct State {
    config: Config,
    lock: Lock,
    lock_raw: Vec<u8>,
    indexes: BTreeMap<String, Index>,
    fingerprints: BTreeMap<String, Fingerprint>,
}

#[derive(Clone)]
struct Fingerprint {
    hash: String,
    package: Installed,
}

enum Spec {
    Registry { id: String, req: VersionReq },
    LocalDir(PathBuf),
    LocalArchive(PathBuf),
}

/// A package to install from the disk, read and unpacked before the lock is taken.
enum Local {
    Dir(PathBuf),
    Archive {
        file: PathBuf,
        staging: PathBuf,
        sha: String,
    },
}

/// Installs, removes and tracks plugin packages under one root directory:
/// `config.json`, `lock.json`, `index/` (registry caches), `packages/<id>/<version>/`, `links/<id>`.
pub struct PackageManager {
    root: PathBuf,
    state: Mutex<State>,
}

impl PackageManager {
    pub async fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for dir in ["index", "packages", "links"] {
            let path = root.join(dir);
            tokio::fs::create_dir_all(&path)
                .await
                .map_err(|error| PkgError::Io {
                    path,
                    error: error.to_string(),
                })?;
        }
        let config: Config = read_json(&root.join("config.json"))
            .await?
            .unwrap_or_default();
        let lock_raw = read_bytes(&root.join("lock.json"))
            .await?
            .unwrap_or_default();
        let lock: Lock = if lock_raw.is_empty() {
            Lock::default()
        } else {
            serde_json::from_slice(&lock_raw)
                .map_err(|error| PkgError::Parse(format!("lock.json: {error}")))?
        };
        let mut indexes = BTreeMap::new();
        for registry in &config.registries {
            if let Some(raw) = read_bytes(&index_cache_path(&root, &registry.name)).await? {
                indexes.insert(registry.name.clone(), Index::parse(&raw)?);
            }
        }
        let manager = Self {
            root,
            state: Mutex::new(State {
                config,
                lock,
                lock_raw,
                indexes,
                fingerprints: BTreeMap::new(),
            }),
        };
        manager.state.lock().await.fingerprints = manager.fingerprints().await?;
        Ok(manager)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn registries(&self) -> Vec<Registry> {
        self.state.lock().await.config.registries.clone()
    }

    pub async fn add_registry(&self, name: &str, url: &str) -> Result<()> {
        if !valid_id(name) {
            return Err(PkgError::Registry(format!(
                "registry name `{name}` is invalid"
            )));
        }
        let index = Index::fetch(url).await?;
        let mut state = self.state.lock().await;
        state
            .config
            .registries
            .retain(|registry| registry.name != name);
        state.config.registries.push(Registry {
            name: name.to_owned(),
            url: url.to_owned(),
        });
        write_json(&self.root.join("config.json"), &state.config).await?;
        write_bytes(
            &index_cache_path(&self.root, name),
            &serde_json::to_vec_pretty(&index).unwrap_or_default(),
        )
        .await?;
        state.indexes.insert(name.to_owned(), index);
        Ok(())
    }

    pub async fn remove_registry(&self, name: &str) -> Result<()> {
        let mut state = self.state.lock().await;
        state
            .config
            .registries
            .retain(|registry| registry.name != name);
        state.indexes.remove(name);
        write_json(&self.root.join("config.json"), &state.config).await?;
        let _ = tokio::fs::remove_file(index_cache_path(&self.root, name)).await;
        Ok(())
    }

    /// Fetch every registry's index again.
    pub async fn refresh_indexes(&self) -> Result<()> {
        let registries = self.registries().await;
        let mut fetched = Vec::new();
        let mut errors = Vec::new();
        for registry in registries {
            match Index::fetch(&registry.url).await {
                Ok(index) => fetched.push((registry, index)),
                Err(error) => errors.push(format!("{}: {error}", registry.name)),
            }
        }
        if fetched.is_empty() && !errors.is_empty() {
            return Err(PkgError::Registry(errors.join("; ")));
        }
        let mut state = self.state.lock().await;
        for (registry, index) in fetched {
            write_bytes(
                &index_cache_path(&self.root, &registry.name),
                &serde_json::to_vec_pretty(&index).unwrap_or_default(),
            )
            .await?;
            state.indexes.insert(registry.name, index);
        }
        Ok(())
    }

    pub async fn list(&self) -> Vec<Installed> {
        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        state.lock.packages.values().cloned().collect()
    }

    pub async fn get(&self, id: &str) -> Option<Installed> {
        self.list()
            .await
            .into_iter()
            .find(|package| package.id == id)
    }

    /// The directory a package's files are in.
    pub async fn package_dir(&self, id: &str) -> Option<PathBuf> {
        let state = self.state.lock().await;
        state
            .lock
            .packages
            .get(id)
            .map(|package| self.dir_of(package))
    }

    pub async fn manifest(&self, id: &str) -> Result<Manifest> {
        let dir = self
            .package_dir(id)
            .await
            .ok_or_else(|| PkgError::NotInstalled(id.to_owned()))?;
        Manifest::read(&dir).await
    }

    /// Install packages. A spec is `id`, `id@requirement`, `path:./dir`, `file:./pkg.tar.gz`, or a
    /// path that contains a `/`. Dependencies come from the registries, including those of a package
    /// installed from a directory or an archive.
    pub async fn install(&self, specs: &[String], cwd: &Path) -> Result<InstallReport> {
        let specs = specs
            .iter()
            .map(|spec| parse_spec(spec, cwd))
            .collect::<Result<Vec<_>>>()?;
        let from_registry = specs
            .iter()
            .any(|spec| matches!(spec, Spec::Registry { .. }));
        if from_registry && self.registries().await.is_empty() {
            return Err(PkgError::Registry(
                "no registry is configured; add one first".into(),
            ));
        }

        // What the local specs hold is read before anything is locked: whether they have dependencies
        // decides whether the registries are needed.
        let mut locals: Vec<(Local, Manifest)> = Vec::new();
        let mut needs_index = from_registry;
        for spec in &specs {
            match spec {
                Spec::Registry { .. } => {}
                Spec::LocalDir(dir) => {
                    let manifest = Manifest::read(dir).await?;
                    needs_index |= !manifest.dependencies.is_empty();
                    locals.push((Local::Dir(dir.clone()), manifest));
                }
                Spec::LocalArchive(file) => {
                    let bytes = read_bytes(file).await?.ok_or_else(|| PkgError::Io {
                        path: file.clone(),
                        error: "file not found".into(),
                    })?;
                    let staging = self.root.join("packages").join(format!(
                        ".unpack-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|elapsed| elapsed.as_nanos())
                            .unwrap_or_default()
                    ));
                    remove_dir(&staging).await?;
                    let sha = extract_tar_gz(&bytes, &staging)?;
                    let manifest = match Manifest::read(&staging).await {
                        Ok(manifest) => manifest,
                        Err(error) => {
                            remove_dir(&staging).await?;
                            return Err(error);
                        }
                    };
                    needs_index |= !manifest.dependencies.is_empty();
                    locals.push((
                        Local::Archive {
                            file: file.clone(),
                            staging,
                            sha,
                        },
                        manifest,
                    ));
                }
            }
        }
        if needs_index {
            self.refresh_indexes().await?;
        }

        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        let mut lock = state.lock.clone();
        let mut report = InstallReport::default();
        for spec in specs {
            if let Spec::Registry { id, req } = spec {
                lock.explicit.insert(id, req.to_string());
            }
        }
        for (local, manifest) in locals {
            let version = manifest.version()?;
            let dest = self.store_dir(&manifest.id, &version);
            remove_dir(&dest).await?;
            let (source, sha) = match local {
                Local::Dir(dir) => {
                    copy_dir(&dir, &dest).await?;
                    (
                        Source::Local {
                            path: absolute(&dir),
                        },
                        None,
                    )
                }
                Local::Archive { file, staging, sha } => {
                    tokio::fs::rename(&staging, &dest)
                        .await
                        .map_err(|error| PkgError::Io {
                            path: dest.clone(),
                            error: error.to_string(),
                        })?;
                    (
                        Source::Local {
                            path: absolute(&file),
                        },
                        Some(sha),
                    )
                }
            };
            let package = installed_from(&manifest, source, sha);
            self.replace_installed(&mut lock, package, &mut report)
                .await?;
            lock.explicit.insert(manifest.id, "*".into());
        }
        // A package from a directory or an archive brings its dependencies with it.
        if from_registry || missing_dependencies(&lock) {
            self.install_resolved(&mut lock, &state.config, &state.indexes, &mut report)
                .await?;
        }
        state.lock = lock;
        write_lock(&self.root, &mut state).await?;
        Ok(report)
    }

    /// Move every explicit package to the newest version its requirement allows, and drop what is
    /// no longer needed. With ids, only those are re-resolved.
    pub async fn update(&self, ids: &[String]) -> Result<InstallReport> {
        self.refresh_indexes().await?;
        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        let mut lock = state.lock.clone();
        for id in ids {
            if !lock.explicit.contains_key(id) {
                return Err(PkgError::NotInstalled(id.clone()));
            }
        }
        let mut report = InstallReport::default();
        self.install_resolved(&mut lock, &state.config, &state.indexes, &mut report)
            .await?;
        let orphans = orphans(&lock);
        for id in orphans {
            self.remove_installed(&mut lock, &id, &mut report).await?;
        }
        state.lock = lock;
        write_lock(&self.root, &mut state).await?;
        Ok(report)
    }

    /// Remove a package and every package that was only installed for it.
    pub async fn remove(&self, id: &str) -> Result<Vec<String>> {
        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        let mut lock = state.lock.clone();
        if !lock.packages.contains_key(id) {
            return Err(PkgError::NotInstalled(id.to_owned()));
        }
        lock.explicit.remove(id);
        let mut report = InstallReport::default();
        for id in orphans(&lock) {
            self.remove_installed(&mut lock, &id, &mut report).await?;
        }
        state.lock = lock;
        write_lock(&self.root, &mut state).await?;
        Ok(report.removed)
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        let package = state
            .lock
            .packages
            .get_mut(id)
            .ok_or_else(|| PkgError::NotInstalled(id.to_owned()))?;
        package.enabled = enabled;
        write_lock(&self.root, &mut state).await
    }

    /// Use a directory as a package without copying it: edits to it are picked up by `poll_changes`.
    pub async fn link(&self, path: &Path) -> Result<Installed> {
        let path = absolute(path);
        let manifest = Manifest::read(&path).await?;
        let package = installed_from(&manifest, Source::Link { path: path.clone() }, None);
        let needs_dependencies = !manifest.dependencies.is_empty();
        if needs_dependencies {
            self.refresh_indexes().await?;
        }
        let mut state = self.state.lock().await;
        let _ = reload_lock(&self.root, &mut state).await;
        let mut lock = state.lock.clone();
        let mut report = InstallReport::default();
        if needs_dependencies {
            // Nothing is linked unless its dependencies can be resolved.
            let mut candidate = lock.clone();
            candidate
                .packages
                .insert(package.id.clone(), package.clone());
            candidate.explicit.insert(package.id.clone(), "*".into());
            self.resolution(&candidate, &state.indexes)?;
        }
        let link = self.root.join("links").join(&manifest.id);
        let _ = tokio::fs::remove_file(&link).await;
        if let Some(parent) = link.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| PkgError::Io {
                    path: parent.to_path_buf(),
                    error: error.to_string(),
                })?;
        }
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&path, &link);
        // Creating a link on Windows needs the privilege to do so (Developer Mode or an elevated shell).
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&path, &link);
        made.map_err(|error| PkgError::Io {
            path: link.clone(),
            error: error.to_string(),
        })?;
        self.replace_installed(&mut lock, package.clone(), &mut report)
            .await?;
        lock.explicit.insert(manifest.id, "*".into());
        if needs_dependencies {
            self.install_resolved(&mut lock, &state.config, &state.indexes, &mut report)
                .await?;
        }
        state.lock = lock;
        write_lock(&self.root, &mut state).await?;
        Ok(package)
    }

    pub async fn search(&self, query: &str) -> Vec<SearchHit> {
        let state = self.state.lock().await;
        let query = query.to_lowercase();
        let mut hits: BTreeMap<String, SearchHit> = BTreeMap::new();
        for index in state.indexes.values() {
            for (id, package) in &index.packages {
                let matches = query.is_empty()
                    || id.to_lowercase().contains(&query)
                    || package.description.to_lowercase().contains(&query);
                if !matches {
                    continue;
                }
                let latest = index
                    .versions(id)
                    .last()
                    .map(|(version, _)| version.to_string())
                    .unwrap_or_default();
                hits.entry(id.clone()).or_insert(SearchHit {
                    id: id.clone(),
                    description: package.description.clone(),
                    latest,
                    installed: state
                        .lock
                        .packages
                        .get(id)
                        .map(|package| package.version.clone()),
                });
            }
        }
        hits.into_values().collect()
    }

    pub async fn info(&self, id: &str) -> PackageInfo {
        let state = self.state.lock().await;
        let mut available = Vec::new();
        for (name, index) in &state.indexes {
            for (version, entry) in index.versions(id) {
                available.push(AvailableVersion {
                    version: version.to_string(),
                    registry: name.clone(),
                    dependencies: entry.dependencies.clone(),
                });
            }
        }
        available.sort_by(|a, b| a.version.cmp(&b.version));
        PackageInfo {
            id: id.to_owned(),
            installed: state.lock.packages.get(id).cloned(),
            available,
        }
    }

    /// Check every installed package against what is on disk.
    pub async fn verify(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for package in self.list().await {
            let dir = self.dir_of(&package);
            match Manifest::read(&dir).await {
                Ok(manifest) => {
                    if manifest.id != package.id || manifest.version != package.version {
                        problems.push(format!(
                            "{}: on disk is {} {}, lock says {} {}",
                            package.id, manifest.id, manifest.version, package.id, package.version
                        ));
                    }
                }
                Err(error) => problems.push(format!("{}: {error}", package.id)),
            }
            for dependency in package.dependencies.keys() {
                if !self.get(dependency).await.is_some() {
                    problems.push(format!(
                        "{}: dependency `{dependency}` is not installed",
                        package.id
                    ));
                }
            }
        }
        problems
    }

    /// What changed since the last call: packages installed, removed, enabled, disabled or edited,
    /// by this process or by another one (the `nori pkg` command, an editor).
    pub async fn poll_changes(&self) -> Result<Vec<Change>> {
        let mut state = self.state.lock().await;
        let reloaded = reload_lock(&self.root, &mut state).await?;
        let previous = state.fingerprints.clone();
        let mut changes = Vec::new();
        let packages: Vec<Installed> = state.lock.packages.values().cloned().collect();
        for package in packages {
            let id = package.id.clone();
            let fingerprint = fingerprint(&self.dir_of(&package), &package).await?;
            match previous.get(&id) {
                None => changes.push(Change {
                    id: id.clone(),
                    kind: ChangeKind::Installed,
                }),
                Some(old) if old.hash == fingerprint => {}
                Some(old) => changes.push(Change {
                    id: id.clone(),
                    kind: classify(&old.package, &package),
                }),
            }
            state.fingerprints.insert(
                id.clone(),
                Fingerprint {
                    hash: fingerprint,
                    package,
                },
            );
        }
        for id in previous.keys() {
            if !state.lock.packages.contains_key(id) {
                changes.push(Change {
                    id: id.clone(),
                    kind: ChangeKind::Removed,
                });
                state.fingerprints.remove(id);
            }
        }
        let _ = reloaded;
        Ok(changes)
    }

    fn store_dir(&self, id: &str, version: &Version) -> PathBuf {
        self.root
            .join("packages")
            .join(id)
            .join(version.to_string())
    }

    fn dir_of(&self, package: &Installed) -> PathBuf {
        match &package.source {
            Source::Link { .. } => self.root.join("links").join(&package.id),
            _ => self.store_dir(
                &package.id,
                &Version::parse(&package.version).unwrap_or(Version::new(0, 0, 0)),
            ),
        }
    }

    async fn install_resolved(
        &self,
        lock: &mut Lock,
        config: &Config,
        indexes: &BTreeMap<String, Index>,
        report: &mut InstallReport,
    ) -> Result<()> {
        let resolved = self.resolution(lock, indexes)?;
        for (id, version) in resolved.versions {
            let current = lock.packages.get(&id);
            if let Some(current) = current
                && (!matches!(current.source, Source::Registry { .. })
                    || current.version == version.to_string())
            {
                report.unchanged.push(id);
                continue;
            }
            let (registry, entry) = config
                .registries
                .iter()
                .find_map(|registry| {
                    indexes
                        .get(&registry.name)?
                        .versions(&id)
                        .into_iter()
                        .find(|(candidate, _)| candidate == &version)
                        .map(|(_, entry)| (registry.clone(), entry.clone()))
                })
                .ok_or_else(|| {
                    PkgError::Registry(format!("no registry provides {id} {version}"))
                })?;
            let url = resolve_url(&index_location(&registry.url), &entry.archive);
            let bytes = fetch_bytes(&url).await?;
            let sha = sha256_hex(&bytes);
            if let Some(expected) = &entry.sha256
                && expected != &sha
            {
                return Err(PkgError::Archive(format!(
                    "{id} {version}: sha256 mismatch (expected {expected}, got {sha})"
                )));
            }
            let dest = self.store_dir(&id, &version);
            remove_dir(&dest).await?;
            extract_tar_gz(&bytes, &dest)?;
            let manifest = Manifest::read(&dest).await?;
            manifest.validate()?;
            if manifest.id != id || manifest.version()?.to_string() != version.to_string() {
                return Err(PkgError::Archive(format!(
                    "{id} {version}: the archive holds {} {}",
                    manifest.id, manifest.version
                )));
            }
            let package = installed_from(
                &manifest,
                Source::Registry {
                    registry: registry.name,
                    archive: url,
                },
                Some(sha),
            );
            self.replace_installed(lock, package, report).await?;
        }
        Ok(())
    }

    /// The version of every package the lock asks for, directly or through dependencies. A package
    /// installed from a directory or a link is pinned: it is the version that is used, and only its
    /// dependencies come from the registries.
    fn resolution(&self, lock: &Lock, indexes: &BTreeMap<String, Index>) -> Result<Resolution> {
        let explicit = lock
            .explicit
            .iter()
            .map(|(id, req)| {
                VersionReq::parse(req)
                    .map(|req| (id.clone(), req))
                    .map_err(|error| PkgError::Parse(format!("requirement for `{id}`: {error}")))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut merged = Index::default();
        for index in indexes.values().cloned() {
            merged.merge(index);
        }
        let mut explicit = explicit;
        for package in lock.packages.values() {
            if matches!(package.source, Source::Registry { .. }) {
                continue;
            }
            let versions = &mut merged
                .packages
                .entry(package.id.clone())
                .or_default()
                .versions;
            versions.clear();
            versions.insert(
                package.version.clone(),
                IndexVersion {
                    archive: String::new(),
                    sha256: None,
                    dependencies: package.dependencies.clone(),
                    size: None,
                },
            );
            explicit.insert(
                package.id.clone(),
                VersionReq::parse(&format!("={}", package.version)).map_err(|error| {
                    PkgError::Parse(format!(
                        "version `{}` of `{}`: {error}",
                        package.version, package.id
                    ))
                })?,
            );
        }
        resolve(&explicit, &merged).map_err(PkgError::Resolve)
    }

    async fn replace_installed(
        &self,
        lock: &mut Lock,
        package: Installed,
        report: &mut InstallReport,
    ) -> Result<()> {
        if let Some(old) = lock.packages.get(&package.id)
            && old.version != package.version
            && !matches!(old.source, Source::Link { .. })
        {
            remove_dir(&self.store_dir(
                &old.id,
                &Version::parse(&old.version).unwrap_or(Version::new(0, 0, 0)),
            ))
            .await?;
        }
        lock.packages.insert(package.id.clone(), package.clone());
        report.installed.push(package);
        Ok(())
    }

    async fn remove_installed(
        &self,
        lock: &mut Lock,
        id: &str,
        report: &mut InstallReport,
    ) -> Result<()> {
        let Some(package) = lock.packages.remove(id) else {
            return Ok(());
        };
        match &package.source {
            Source::Link { .. } => {
                let _ = tokio::fs::remove_file(self.root.join("links").join(id)).await;
            }
            _ => {
                let dir = self.store_dir(
                    id,
                    &Version::parse(&package.version).unwrap_or(Version::new(0, 0, 0)),
                );
                remove_dir(&dir).await?;
                if let Some(parent) = dir.parent() {
                    // Removes the package's directory when this was its last version.
                    let _ = tokio::fs::remove_dir(parent).await;
                }
            }
        }
        report.removed.push(id.to_owned());
        Ok(())
    }

    async fn fingerprints(&self) -> Result<BTreeMap<String, Fingerprint>> {
        let packages: Vec<Installed> = self
            .state
            .lock()
            .await
            .lock
            .packages
            .values()
            .cloned()
            .collect();
        let mut fingerprints = BTreeMap::new();
        for package in packages {
            let fingerprint = fingerprint(&self.dir_of(&package), &package).await?;
            fingerprints.insert(
                package.id.clone(),
                Fingerprint {
                    hash: fingerprint,
                    package,
                },
            );
        }
        Ok(fingerprints)
    }
}

/// Installed packages that no explicit package needs, directly or through others.
fn orphans(lock: &Lock) -> Vec<String> {
    let mut needed: BTreeSet<String> = BTreeSet::new();
    let mut queue: Vec<String> = lock.explicit.keys().cloned().collect();
    while let Some(id) = queue.pop() {
        if !needed.insert(id.clone()) {
            continue;
        }
        if let Some(package) = lock.packages.get(&id) {
            queue.extend(package.dependencies.keys().cloned());
        }
    }
    lock.packages
        .keys()
        .filter(|id| !needed.contains(*id))
        .cloned()
        .collect()
}

/// Whether some installed package needs a package that is not installed.
fn missing_dependencies(lock: &Lock) -> bool {
    lock.packages.values().any(|package| {
        package
            .dependencies
            .keys()
            .any(|id| !lock.packages.contains_key(id))
    })
}

fn installed_from(manifest: &Manifest, source: Source, sha256: Option<String>) -> Installed {
    Installed {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        source,
        sha256,
        dependencies: manifest.dependencies.clone(),
        enabled: true,
    }
}

fn classify(old: &Installed, new: &Installed) -> ChangeKind {
    if old.version != new.version || old.source != new.source {
        return ChangeKind::Updated;
    }
    if old.enabled != new.enabled {
        return if new.enabled {
            ChangeKind::Enabled
        } else {
            ChangeKind::Disabled
        };
    }
    ChangeKind::Changed
}

async fn fingerprint(dir: &Path, package: &Installed) -> Result<String> {
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .follow_links(true)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .take(20_000)
    {
        let metadata = entry.metadata().ok();
        let modified = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos())
            .unwrap_or(0);
        entries.push(format!(
            "{}:{}:{modified}",
            entry.path().display(),
            metadata.map(|metadata| metadata.len()).unwrap_or(0)
        ));
    }
    entries.sort();
    Ok(sha256_hex(
        format!(
            "{}\n{}",
            serde_json::to_string(package).unwrap_or_default(),
            entries.join("\n")
        )
        .as_bytes(),
    ))
}

fn parse_spec(spec: &str, cwd: &Path) -> Result<Spec> {
    if let Some(path) = spec.strip_prefix("path:") {
        return Ok(Spec::LocalDir(cwd.join(path)));
    }
    if let Some(path) = spec.strip_prefix("file:") {
        return Ok(Spec::LocalArchive(cwd.join(path)));
    }
    if spec.contains('/') || spec.starts_with('.') {
        return Ok(Spec::LocalDir(cwd.join(spec)));
    }
    let (id, req) = spec.split_once('@').unwrap_or((spec, "*"));
    if !valid_id(id) {
        return Err(PkgError::Parse(format!("`{id}` is not a package id")));
    }
    let req =
        VersionReq::parse(req).map_err(|error| PkgError::Parse(format!("`{spec}`: {error}")))?;
    Ok(Spec::Registry {
        id: id.to_owned(),
        req,
    })
}

fn index_cache_path(root: &Path, name: &str) -> PathBuf {
    root.join("index").join(format!("{name}.json"))
}

fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

async fn reload_lock(root: &Path, state: &mut State) -> Result<bool> {
    let raw = read_bytes(&root.join("lock.json"))
        .await?
        .unwrap_or_default();
    if raw == state.lock_raw {
        return Ok(false);
    }
    if !raw.is_empty() {
        state.lock = serde_json::from_slice(&raw)
            .map_err(|error| PkgError::Parse(format!("lock.json: {error}")))?;
    }
    state.lock_raw = raw;
    Ok(true)
}

async fn write_lock(root: &Path, state: &mut State) -> Result<()> {
    let raw = serde_json::to_vec_pretty(&state.lock)
        .map_err(|error| PkgError::Parse(error.to_string()))?;
    write_bytes(&root.join("lock.json"), &raw).await?;
    state.lock_raw = raw;
    Ok(())
}

async fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match tokio::fs::read(path).await {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(PkgError::Io {
            path: path.to_path_buf(),
            error: error.to_string(),
        }),
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match read_bytes(path).await? {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|error| PkgError::Parse(format!("{}: {error}", path.display()))),
        None => Ok(None),
    }
}

async fn write_bytes(path: &Path, raw: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| PkgError::Io {
                path: parent.to_path_buf(),
                error: error.to_string(),
            })?;
    }
    let temp = path.with_extension("tmp");
    tokio::fs::write(&temp, raw)
        .await
        .map_err(|error| PkgError::Io {
            path: temp.clone(),
            error: error.to_string(),
        })?;
    tokio::fs::rename(&temp, path)
        .await
        .map_err(|error| PkgError::Io {
            path: path.to_path_buf(),
            error: error.to_string(),
        })
}

async fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let raw =
        serde_json::to_vec_pretty(value).map_err(|error| PkgError::Parse(error.to_string()))?;
    write_bytes(path, &raw).await
}

async fn remove_dir(path: &Path) -> Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PkgError::Io {
            path: path.to_path_buf(),
            error: error.to_string(),
        }),
    }
}

async fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    tokio::fs::create_dir_all(to)
        .await
        .map_err(|error| PkgError::Io {
            path: to.to_path_buf(),
            error: error.to_string(),
        })?;
    let mut entries = tokio::fs::read_dir(from)
        .await
        .map_err(|error| PkgError::Io {
            path: from.to_path_buf(),
            error: error.to_string(),
        })?;
    while let Some(entry) = entries.next_entry().await.map_err(|error| PkgError::Io {
        path: from.to_path_buf(),
        error: error.to_string(),
    })? {
        let target = to.join(entry.file_name());
        let kind = entry.file_type().await.map_err(|error| PkgError::Io {
            path: entry.path(),
            error: error.to_string(),
        })?;
        if kind.is_dir() {
            Box::pin(copy_dir(&entry.path(), &target)).await?;
        } else if kind.is_file() {
            tokio::fs::copy(entry.path(), &target)
                .await
                .map_err(|error| PkgError::Io {
                    path: target,
                    error: error.to_string(),
                })?;
        }
    }
    Ok(())
}
