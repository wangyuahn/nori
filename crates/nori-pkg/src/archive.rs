use std::path::{Component, Path};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::{PkgError, Result};

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Unpack a `.tar.gz` package into `dest`, which must not exist yet. A single wrapping directory
/// inside the archive is stripped. Returns the archive's sha256.
pub fn extract_tar_gz(data: &[u8], dest: &Path) -> Result<String> {
    let mut archive = tar::Archive::new(GzDecoder::new(data));
    let entries = archive
        .entries()
        .map_err(|error| PkgError::Archive(error.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|error| PkgError::Archive(error.to_string()))?;
        let path = entry
            .path()
            .map_err(|error| PkgError::Archive(error.to_string()))?;
        if path
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(PkgError::Archive(format!(
                "unsafe path in archive: {}",
                path.display()
            )));
        }
    }
    let staging = dest.with_extension(format!("unpack-{}", std::process::id()));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|error| PkgError::Io {
            path: staging.clone(),
            error: error.to_string(),
        })?;
    }
    std::fs::create_dir_all(&staging).map_err(|error| PkgError::Io {
        path: staging.clone(),
        error: error.to_string(),
    })?;
    tar::Archive::new(GzDecoder::new(data))
        .unpack(&staging)
        .map_err(|error| PkgError::Archive(error.to_string()))?;
    let root = package_root(&staging)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|error| PkgError::Io {
            path: parent.to_path_buf(),
            error: error.to_string(),
        })?;
    }
    std::fs::rename(&root, dest).map_err(|error| PkgError::Io {
        path: dest.to_path_buf(),
        error: error.to_string(),
    })?;
    if root != staging {
        let _ = std::fs::remove_dir_all(&staging);
    }
    Ok(sha256_hex(data))
}

/// The directory inside `dir` that holds `plugin.toml`: `dir` itself, or its only subdirectory.
fn package_root(dir: &Path) -> Result<std::path::PathBuf> {
    if dir.join("plugin.toml").is_file() {
        return Ok(dir.to_path_buf());
    }
    let mut children = std::fs::read_dir(dir)
        .map_err(|error| PkgError::Io {
            path: dir.to_path_buf(),
            error: error.to_string(),
        })?
        .filter_map(std::result::Result::ok);
    let only = children.next();
    if children.next().is_none()
        && let Some(only) = only
        && only.path().is_dir()
        && only.path().join("plugin.toml").is_file()
    {
        return Ok(only.path());
    }
    Err(PkgError::Archive(
        "the archive has no plugin.toml at its root".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_gz(files: &[(&str, &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, content.as_bytes())
                .unwrap();
        }
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &tar).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn extracts_a_package_and_strips_one_wrapping_directory() {
        let dir = tempfile::tempdir().unwrap();
        let data = tar_gz(&[
            ("hello-0.1.0/plugin.toml", "id = \"hello\"\n"),
            ("hello-0.1.0/ui/index.js", "//"),
        ]);
        let dest = dir.path().join("store/hello/0.1.0");
        let sha = extract_tar_gz(&data, &dest).unwrap();
        assert_eq!(sha, sha256_hex(&data));
        assert!(dest.join("plugin.toml").is_file());
        assert!(dest.join("ui/index.js").is_file());
    }

    #[test]
    fn refuses_archives_that_escape_the_destination_or_have_no_manifest() {
        let dir = tempfile::tempdir().unwrap();
        // The tar builder refuses `..` itself, so the header is filled in by hand.
        let mut header = tar::Header::new_gnu();
        header.set_size(9);
        header.set_mode(0o644);
        header.as_old_mut().name[..14].copy_from_slice(b"../plugin.toml");
        header.set_cksum();
        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, &b"id = \"x\"\n"[..]).unwrap();
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &tar).unwrap();
        let escaping = encoder.finish().unwrap();
        assert!(extract_tar_gz(&escaping, &dir.path().join("a")).is_err());
        let empty = tar_gz(&[("readme.md", "hi")]);
        assert!(extract_tar_gz(&empty, &dir.path().join("b")).is_err());
    }
}
