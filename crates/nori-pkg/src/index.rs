use std::{collections::BTreeMap, path::Path};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{PkgError, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    pub name: String,
    /// An `index.json` URL, or a local file or directory that contains one.
    pub url: String,
}

/// The contents of a registry's `index.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub packages: BTreeMap<String, IndexPackage>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexPackage {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub versions: BTreeMap<String, IndexVersion>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexVersion {
    /// Absolute URL, or a path relative to the index.
    pub archive: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default)]
    pub size: Option<u64>,
}

impl Index {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        serde_json::from_slice(raw)
            .map_err(|error| PkgError::Registry(format!("index is not valid JSON: {error}")))
    }

    pub async fn fetch(url: &str) -> Result<Self> {
        Self::fetch_from(url).await.map(|(index, _)| index)
    }

    /// The index and the location it was read from, which relative archive paths resolve against.
    pub async fn fetch_from(url: &str) -> Result<(Self, String)> {
        let location = index_location(url);
        Ok((Self::parse(&fetch_bytes(&location).await?)?, location))
    }

    /// Versions of a package, oldest first.
    pub fn versions(&self, id: &str) -> Vec<(Version, &IndexVersion)> {
        let mut versions: Vec<(Version, &IndexVersion)> = self
            .packages
            .get(id)
            .map(|package| {
                package
                    .versions
                    .iter()
                    .filter_map(|(version, entry)| {
                        Version::parse(version).ok().map(|version| (version, entry))
                    })
                    .collect()
            })
            .unwrap_or_default();
        versions.sort_by(|a, b| a.0.cmp(&b.0));
        versions
    }

    /// Add packages and versions that this index does not have yet.
    pub fn merge(&mut self, other: Index) {
        for (id, package) in other.packages {
            let existing = self.packages.entry(id).or_default();
            if existing.description.is_empty() {
                existing.description = package.description;
            }
            for (version, entry) in package.versions {
                existing.versions.entry(version).or_insert(entry);
            }
        }
    }
}

/// Where an archive reference points when it is relative to the index.
pub fn resolve_url(index_url: &str, reference: &str) -> String {
    if reference.contains("://") || Path::new(reference).is_absolute() {
        return reference.to_owned();
    }
    let base = if index_url.contains("://") {
        index_url
            .rsplit_once('/')
            .map(|(base, _)| base.to_owned())
            .unwrap_or_else(|| index_url.to_owned())
    } else {
        Path::new(index_url)
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if base.is_empty() {
        reference.to_owned()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), reference)
    }
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn local_path_from_url(url: &str) -> std::path::PathBuf {
    let Some(rest) = url.strip_prefix("file://") else {
        return url.into();
    };
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8_lossy(&decoded).into_owned();
    // `file:///C:/...` decodes to `/C:/...`; drop the URL's leading slash before a drive letter.
    let b = decoded.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        (&decoded[1..]).into()
    } else {
        decoded.into()
    }
}

/// A local directory stands for the `index.json` inside it.
pub fn index_location(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        return url.to_owned();
    }
    let path = local_path_from_url(url);
    if path.is_dir() {
        path.join("index.json").to_string_lossy().into_owned()
    } else {
        path.to_string_lossy().into_owned()
    }
}

/// Read an `http(s)` URL or a local path (optionally `file://`).
pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    if url.starts_with("http://") || url.starts_with("https://") {
        let response = reqwest::get(url)
            .await
            .map_err(|error| PkgError::Registry(format!("{url}: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(PkgError::Registry(format!("{url}: HTTP {status}")));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| PkgError::Registry(format!("{url}: {error}")))?;
        return Ok(bytes.to_vec());
    }
    let path = local_path_from_url(url);
    let path = if path.is_dir() {
        path.join("index.json")
    } else {
        path
    };
    tokio::fs::read(&path).await.map_err(|error| PkgError::Io {
        path,
        error: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_indexes_and_orders_versions() {
        let mut first = Index::parse(
            br#"{"packages":{"a":{"versions":{"1.0.0":{"archive":"a.tgz"},"1.2.0":{"archive":"a2.tgz"}}}}}"#,
        )
        .unwrap();
        let second = Index::parse(
            br#"{"packages":{"a":{"description":"A","versions":{"1.2.0":{"archive":"other.tgz"},"2.0.0":{"archive":"a3.tgz"}}},"b":{"versions":{"0.1.0":{"archive":"b.tgz"}}}}}"#,
        )
        .unwrap();
        first.merge(second);
        let versions: Vec<String> = first
            .versions("a")
            .into_iter()
            .map(|(version, _)| version.to_string())
            .collect();
        assert_eq!(versions, ["1.0.0", "1.2.0", "2.0.0"]);
        assert_eq!(first.versions("a")[1].1.archive, "a2.tgz");
        assert_eq!(first.packages["a"].description, "A");
        assert_eq!(first.versions("b").len(), 1);
    }

    #[test]
    fn resolves_relative_archives_against_the_index() {
        assert_eq!(
            resolve_url("https://x.dev/pkgs/index.json", "a.tgz"),
            "https://x.dev/pkgs/a.tgz"
        );
        assert_eq!(
            resolve_url("https://x.dev/pkgs/index.json", "https://y.dev/a.tgz"),
            "https://y.dev/a.tgz"
        );
        assert_eq!(
            resolve_url("/srv/pkgs/index.json", "a.tgz"),
            "/srv/pkgs/a.tgz"
        );
        assert_eq!(
            resolve_url("/srv/pkgs/index.json", "/tmp/a.tgz"),
            "/tmp/a.tgz"
        );
    }

    #[test]
    fn file_urls_decode_percent_and_windows_drive() {
        assert_eq!(
            local_path_from_url("file:///C:/work/a%20b.json"),
            std::path::PathBuf::from("C:/work/a b.json")
        );
        assert_eq!(
            local_path_from_url("file:///tmp/%E4%BD%A0.json"),
            std::path::PathBuf::from("/tmp/你.json")
        );
        assert_eq!(
            local_path_from_url("/plain/100%zz.json"),
            std::path::PathBuf::from("/plain/100%zz.json")
        );
    }
}
