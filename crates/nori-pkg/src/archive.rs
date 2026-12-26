use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::{PkgError, Result};

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default()
}

fn archive_err(error: impl std::fmt::Display) -> PkgError {
    PkgError::Archive(error.to_string())
}

fn io_err(path: &Path, error: impl std::fmt::Display) -> PkgError {
    PkgError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

/// Unpack a `.tar.gz` package into `dest`, replacing an existing `dest` only once the new tree is
/// complete. A single wrapping directory inside the archive is stripped. Symlinks and hardlinks are
/// skipped. Read-only bits are cleared (keeping Unix execute bits) so later updates/removes work.
/// Returns the archive's sha256.
pub fn extract_tar_gz(data: &[u8], dest: &Path) -> Result<String> {
    let parent = dest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent).map_err(|error| io_err(&parent, error))?;
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "pkg".into());
    let uniq = format!("{}-{}", std::process::id(), nanos());
    let staging = parent.join(format!(".{name}.unpack-{uniq}"));
    let backup = parent.join(format!(".{name}.backup-{uniq}"));

    let unpack = || -> Result<()> {
        let mut archive = tar::Archive::new(GzDecoder::new(data));
        let entries = archive.entries().map_err(archive_err)?;
        for entry in entries {
            let entry = entry.map_err(archive_err)?;
            let path = entry.path().map_err(archive_err)?;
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
        std::fs::create_dir_all(&staging).map_err(|error| io_err(&staging, error))?;
        let mut archive = tar::Archive::new(GzDecoder::new(data));
        for entry in archive.entries().map_err(archive_err)? {
            let mut entry = entry.map_err(archive_err)?;
            let kind = entry.header().entry_type();
            if kind.is_symlink() || kind.is_hard_link() {
                continue;
            }
            entry
                .unpack_in(&staging)
                .map_err(archive_err)?;
        }
        clear_readonly_tree(&staging).map_err(|error| io_err(&staging, error))?;
        let root = package_root(&staging)?;
        if std::fs::symlink_metadata(dest).is_ok() {
            std::fs::rename(dest, &backup).map_err(|error| io_err(dest, error))?;
            if let Err(error) = std::fs::rename(&root, dest) {
                let _ = std::fs::rename(&backup, dest);
                return Err(io_err(dest, error));
            }
            let _ = clear_readonly_tree(&backup);
            let _ = std::fs::remove_dir_all(&backup);
        } else {
            std::fs::rename(&root, dest).map_err(|error| io_err(dest, error))?;
        }
        Ok(())
    };

    if let Err(error) = unpack() {
        if staging.exists() {
            let _ = clear_readonly_tree(&staging);
            let _ = std::fs::remove_dir_all(&staging);
        }
        if backup.exists() && std::fs::symlink_metadata(dest).is_err() {
            let _ = std::fs::rename(&backup, dest);
        }
        return Err(error);
    }
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    Ok(sha256_hex(data))
}

/// Remove read-only attributes without touching symlinks or stripping Unix execute bits.
pub(crate) fn clear_readonly_tree(root: &Path) -> std::io::Result<()> {
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|error| std::io::Error::other(error.to_string()))?;
        if entry.file_type().is_symlink() {
            continue;
        }
        let mut perm = std::fs::symlink_metadata(entry.path())?.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = perm.mode();
            let next = if entry.file_type().is_dir() {
                mode | 0o700
            } else {
                mode | 0o200
            };
            perm.set_mode(next);
        }
        #[cfg(windows)]
        perm.set_readonly(false);
        std::fs::set_permissions(entry.path(), perm)?;
    }
    Ok(())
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
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.iter().all(|n| !n.contains(".unpack-")), "leftover staging: {entries:?}");
    }

    #[test]
    fn skips_links_and_clears_readonly_while_keeping_exec_bits() {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o555);
        let manifest = b"id = \"x\"\nversion";
        file.set_size(manifest.len() as u64);
        file.set_cksum();
        builder
            .append_data(&mut file, "x/plugin.toml", &manifest[..])
            .unwrap();
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_mode(0o777);
        link.set_size(0);
        link.set_cksum();
        builder
            .append_link(&mut link, "x/escape", "../../../../outside")
            .unwrap();
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &tar).unwrap();
        let data = encoder.finish().unwrap();

        let dest = dir.path().join("store/x/1.2.3");
        extract_tar_gz(&data, &dest).unwrap();
        assert!(!dest.join("escape").exists());
        assert!(std::fs::symlink_metadata(dest.join("escape")).is_err());
        let meta = std::fs::metadata(dest.join("plugin.toml")).unwrap();
        assert!(!meta.permissions().readonly());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(meta.permissions().mode() & 0o111, 0, "exec bit lost");
        }

        // Re-extracting over a destination containing read-only files must succeed and clean up.
        extract_tar_gz(&data, &dest).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, ["1.2.3"]);
    }
}
