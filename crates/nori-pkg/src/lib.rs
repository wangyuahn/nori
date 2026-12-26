//! The plugin package manager: manifests, registries, dependency resolution, install/remove/update,
//! and change detection for hot reload. The desktop app and the `nori pkg` command both use it.

mod archive;
mod index;
mod manager;
mod manifest;
mod resolve;

pub use archive::{extract_tar_gz, sha256_hex};
pub use index::{Index, IndexPackage, IndexVersion, Registry};
pub use manager::{
    AvailableVersion, Change, ChangeKind, InstallReport, Installed, PackageInfo, PackageManager,
    SearchHit, Source,
};
#[doc(hidden)]
pub use manager::{Spec, parse_spec};
pub use manifest::{Entry, Manifest, UiEntry, valid_id};
pub use resolve::{Resolution, ResolveError, resolve};

pub type Result<T> = std::result::Result<T, PkgError>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PkgError {
    #[error("{path}: {error}")]
    Io {
        path: std::path::PathBuf,
        error: String,
    },
    #[error("{0}")]
    Parse(String),
    #[error("invalid manifest: {0}")]
    Manifest(String),
    #[error("registry: {0}")]
    Registry(String),
    #[error("package `{0}` is not installed")]
    NotInstalled(String),
    #[error("archive: {0}")]
    Archive(String),
    #[error("cannot resolve dependencies: {0}")]
    Resolve(ResolveError),
}
