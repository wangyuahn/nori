use std::path::{Path, PathBuf};

use nori_pkg::{ChangeKind, PackageManager, Source};

fn archive(dir: &Path, manifest: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let id = manifest
        .lines()
        .find_map(|line| line.strip_prefix("id = \""))
        .unwrap()
        .trim_end_matches('"');
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .unwrap()
        .trim_end_matches('"');
    let mut builder = tar::Builder::new(Vec::new());
    let mut add = |path: String, content: &str| {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, content.as_bytes())
            .unwrap();
    };
    add(format!("{id}-{version}/plugin.toml"), manifest);
    for (path, content) in files {
        add(format!("{id}-{version}/{path}"), content);
    }
    let tar = builder.into_inner().unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, &tar).unwrap();
    let bytes = encoder.finish().unwrap();
    let sha = nori_pkg::sha256_hex(&bytes);
    let path = dir.join(format!("{id}-{version}.tar.gz"));
    std::fs::write(&path, &bytes).unwrap();
    (path, sha)
}

fn registry(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let (_, app_sha) = archive(
        dir,
        "id = \"app\"\nname = \"App\"\nversion = \"1.0.0\"\n[dependencies]\nlib = \"^1.0\"\n",
        &[],
    );
    let (_, app2_sha) = archive(
        dir,
        "id = \"app\"\nname = \"App\"\nversion = \"1.1.0\"\n[dependencies]\nlib = \"^2.0\"\n",
        &[],
    );
    let (_, lib1_sha) = archive(
        dir,
        "id = \"lib\"\nname = \"Lib\"\nversion = \"1.0.0\"\n",
        &[],
    );
    let (_, lib2_sha) = archive(
        dir,
        "id = \"lib\"\nname = \"Lib\"\nversion = \"1.2.0\"\n",
        &[],
    );
    let (_, lib3_sha) = archive(
        dir,
        "id = \"lib\"\nname = \"Lib\"\nversion = \"2.0.0\"\n",
        &[],
    );
    let index = serde_json::json!({
        "packages": {
            "app": { "description": "The app", "versions": {
                "1.0.0": { "archive": "app-1.0.0.tar.gz", "sha256": app_sha, "dependencies": { "lib": "^1.0" } },
                "1.1.0": { "archive": "app-1.1.0.tar.gz", "sha256": app2_sha, "dependencies": { "lib": "^2.0" } }
            }},
            "lib": { "versions": {
                "1.0.0": { "archive": "lib-1.0.0.tar.gz", "sha256": lib1_sha },
                "1.2.0": { "archive": "lib-1.2.0.tar.gz", "sha256": lib2_sha },
                "2.0.0": { "archive": "lib-2.0.0.tar.gz", "sha256": lib3_sha }
            }}
        }
    });
    std::fs::write(
        dir.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    dir.to_path_buf()
}

async fn manager(root: &Path, registry: &Path) -> PackageManager {
    let manager = PackageManager::open(root).await.unwrap();
    manager
        .add_registry("local", registry.to_str().unwrap())
        .await
        .unwrap();
    manager
}

#[tokio::test]
async fn installs_with_dependencies_updates_and_removes_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(&dir.path().join("registry"));
    let root = dir.path().join("root");
    let manager = manager(&root, &registry).await;

    let report = manager
        .install(&["app@~1.0".to_owned()], dir.path())
        .await
        .unwrap();
    let installed: Vec<(String, String)> = report
        .installed
        .iter()
        .map(|p| (p.id.clone(), p.version.clone()))
        .collect();
    assert_eq!(
        installed,
        [
            ("app".into(), "1.0.0".into()),
            ("lib".into(), "1.2.0".into())
        ]
    );
    assert!(manager.verify().await.is_empty());
    assert!(
        manager
            .package_dir("lib")
            .await
            .unwrap()
            .join("plugin.toml")
            .is_file()
    );
    assert_eq!(
        manager.manifest("app").await.unwrap().dependencies["lib"],
        "^1.0"
    );
    assert!(matches!(
        manager.get("app").await.unwrap().source,
        Source::Registry { .. }
    ));

    let kinds: Vec<(String, ChangeKind)> = manager
        .poll_changes()
        .await
        .unwrap()
        .into_iter()
        .map(|change| (change.id, change.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("app".into(), ChangeKind::Installed),
            ("lib".into(), ChangeKind::Installed)
        ]
    );
    assert!(manager.poll_changes().await.unwrap().is_empty());

    manager.set_enabled("lib", false).await.unwrap();
    assert_eq!(
        manager.poll_changes().await.unwrap()[0].kind,
        ChangeKind::Disabled
    );
    assert!(!manager.get("lib").await.unwrap().enabled);

    // The registry gains a newer version that the requirement still allows.
    let (_, app_sha) = archive(
        &registry,
        "id = \"app\"\nname = \"App\"\nversion = \"1.0.1\"\n[dependencies]\nlib = \"^1.0\"\n",
        &[],
    );
    let index = std::fs::read_to_string(registry.join("index.json")).unwrap();
    let mut index: serde_json::Value = serde_json::from_str(&index).unwrap();
    index["packages"]["app"]["versions"]["1.0.1"] = serde_json::json!({ "archive": "app-1.0.1.tar.gz", "sha256": app_sha, "dependencies": { "lib": "^1.0" } });
    std::fs::write(
        registry.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();

    let report = manager.update(&[]).await.unwrap();
    let updated: Vec<(String, String)> = report
        .installed
        .iter()
        .map(|p| (p.id.clone(), p.version.clone()))
        .collect();
    assert_eq!(updated, [("app".into(), "1.0.1".into())]);
    assert_eq!(report.unchanged, ["lib"]);

    // A wider requirement moves it past the old major version of its dependency.
    let report = manager
        .install(&["app".to_owned()], dir.path())
        .await
        .unwrap();
    let updated: Vec<(String, String)> = report
        .installed
        .iter()
        .map(|p| (p.id.clone(), p.version.clone()))
        .collect();
    assert_eq!(
        updated,
        [
            ("app".into(), "1.1.0".into()),
            ("lib".into(), "2.0.0".into())
        ]
    );
    assert!(!root.join("packages/lib/1.2.0").exists());
    assert!(root.join("packages/lib/2.0.0").exists());

    let removed = manager.remove("app").await.unwrap();
    assert_eq!(removed, ["app", "lib"]);
    assert!(manager.list().await.is_empty());
    assert!(!root.join("packages/app").exists());
}

#[tokio::test]
async fn a_change_made_by_another_process_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(&dir.path().join("registry"));
    let root = dir.path().join("root");
    let app = manager(&root, &registry).await;
    app.install(&["lib@=1.0.0".to_owned()], dir.path())
        .await
        .unwrap();
    assert_eq!(app.poll_changes().await.unwrap().len(), 1);
    assert!(app.poll_changes().await.unwrap().is_empty());

    // A second handle on the same root, as the `nori pkg` command would have.
    let cli = PackageManager::open(&root).await.unwrap();
    cli.install(&["app".to_owned()], dir.path()).await.unwrap();
    cli.set_enabled("app", false).await.unwrap();

    let changes = app.poll_changes().await.unwrap();
    assert!(changes.contains(&nori_pkg::Change {
        id: "app".into(),
        kind: ChangeKind::Installed
    }));
    assert!(!app.get("app").await.unwrap().enabled);
    assert_eq!(app.get("lib").await.unwrap().version, "1.0.0");
}

#[tokio::test]
async fn local_directories_and_links_are_packages_too() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let manager = PackageManager::open(&root).await.unwrap();
    let source = dir.path().join("hello");
    std::fs::create_dir_all(source.join("ui")).unwrap();
    std::fs::write(
        source.join("plugin.toml"),
        "id = \"hello\"\nname = \"Hello\"\nversion = \"0.1.0\"\n[ui]\nmodule = \"ui/index.js\"\n",
    )
    .unwrap();
    std::fs::write(source.join("ui/index.js"), "export default {};").unwrap();

    let report = manager
        .install(&["path:hello".to_owned()], dir.path())
        .await
        .unwrap();
    assert_eq!(report.installed[0].id, "hello");
    assert!(root.join("packages/hello/0.1.0/ui/index.js").is_file());
    manager.remove("hello").await.unwrap();

    let linked = manager.link(&source).await.unwrap();
    assert!(matches!(linked.source, Source::Link { .. }));
    assert_eq!(
        manager.poll_changes().await.unwrap()[0].kind,
        ChangeKind::Installed
    );
    assert!(manager.poll_changes().await.unwrap().is_empty());
    std::fs::write(
        source.join("ui/index.js"),
        "export default { changed: true };",
    )
    .unwrap();
    assert_eq!(
        manager.poll_changes().await.unwrap()[0].kind,
        ChangeKind::Changed
    );
    assert_eq!(
        manager.manifest("hello").await.unwrap().ui.unwrap().module,
        "ui/index.js"
    );

    manager.remove("hello").await.unwrap();
    assert!(!root.join("links/hello").exists());
    assert!(source.join("ui/index.js").is_file());
}

#[tokio::test]
async fn refuses_unknown_packages_and_archives_with_the_wrong_checksum() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(&dir.path().join("registry"));
    let root = dir.path().join("root");
    let manager = manager(&root, &registry).await;
    assert!(
        manager
            .install(&["missing".to_owned()], dir.path())
            .await
            .is_err()
    );

    let broken = registry.join("broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        broken.join("index.json"),
        r#"{"packages":{"x":{"versions":{"1.0.0":{"archive":"x.tar.gz","sha256":"deadbeef"}}}}}"#,
    )
    .unwrap();
    std::fs::write(broken.join("x.tar.gz"), b"not an archive").unwrap();
    manager
        .add_registry("broken", broken.to_str().unwrap())
        .await
        .unwrap();
    let error = manager
        .install(&["x".to_owned()], dir.path())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("sha256 mismatch"), "{error}");
}

#[tokio::test]
async fn a_local_package_brings_its_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let registry = registry(&dir.path().join("registry"));
    let root = dir.path().join("root");
    let manager = manager(&root, &registry).await;
    let source = dir.path().join("hello");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("plugin.toml"),
        "id = \"hello\"\nname = \"Hello\"\nversion = \"0.1.0\"\n[dependencies]\nlib = \"^1.0\"\n",
    )
    .unwrap();

    let report = manager
        .install(&["path:hello".to_owned()], dir.path())
        .await
        .unwrap();
    let ids: Vec<&str> = report.installed.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["hello", "lib"]);
    assert_eq!(manager.get("lib").await.unwrap().version, "1.2.0");
    assert!(manager.verify().await.is_empty());

    // A link gets its dependencies too, and takes them away when it is removed.
    manager.remove("hello").await.unwrap();
    assert!(manager.list().await.is_empty());
    manager.link(&source).await.unwrap();
    assert_eq!(manager.get("lib").await.unwrap().version, "1.2.0");
    assert!(manager.verify().await.is_empty());

    // A dependency no registry has leaves nothing linked.
    let broken = dir.path().join("broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        broken.join("plugin.toml"),
        "id = \"broken\"\nname = \"Broken\"\nversion = \"0.1.0\"\n[dependencies]\nmissing = \"^1.0\"\n",
    )
    .unwrap();
    let error = manager.link(&broken).await.unwrap_err().to_string();
    assert!(error.contains("missing"), "{error}");
    assert!(manager.get("broken").await.is_none());
    assert!(!root.join("links/broken").exists());
}

#[test]
fn parse_spec_handles_backslashes_absolute_and_drive_paths() {
    use nori_pkg::Spec;

    let cwd = Path::new(if cfg!(windows) { r"C:\cwd" } else { "/cwd" });
    for spec in [r".\plugins\hello", r"plugins\hello", r"C:\work\hello", r"C:/work/hello", r"\\srv\share\hello"] {
        assert!(
            matches!(nori_pkg::parse_spec(spec, cwd).unwrap(), Spec::LocalDir(_)),
            "expected LocalDir for {spec}"
        );
    }
    match nori_pkg::parse_spec(r"C:\work\hello", cwd).unwrap() {
        Spec::LocalDir(p) => assert_eq!(p, PathBuf::from(r"C:\work\hello")),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        nori_pkg::parse_spec(r"file:dist\hello-0.1.0.tar.gz", cwd).unwrap(),
        Spec::LocalArchive(_)
    ));
    assert!(matches!(
        nori_pkg::parse_spec(r"path:sub\hello", cwd).unwrap(),
        Spec::LocalDir(_)
    ));
    assert!(matches!(
        nori_pkg::parse_spec("hello@^1.0", cwd).unwrap(),
        Spec::Registry { ref id, .. } if id == "hello"
    ));
}

#[tokio::test]
async fn first_local_tar_gz_install_and_reinstall_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let manager = PackageManager::open(&root).await.unwrap();
    let (archive_path, sha) = archive(
        dir.path(),
        "id = \"hello\"\nname = \"Hello\"\nversion = \"0.1.0\"\n",
        &[("ui/index.js", "export default 1;")],
    );
    let spec = format!("file:{}", archive_path.display());
    let report = manager.install(std::slice::from_ref(&spec), dir.path()).await.unwrap();
    assert_eq!(report.installed.len(), 1);
    assert_eq!(report.installed[0].sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(report.installed[0].version, "0.1.0");
    let pkg_dir = manager.package_dir("hello").await.unwrap();
    assert!(pkg_dir.join("ui/index.js").is_file());
    assert!(manager.verify().await.is_empty());

    // Reinstalling over the existing version replaces it cleanly without leftover staging dirs.
    let report2 = manager.install(std::slice::from_ref(&spec), dir.path()).await.unwrap();
    assert_eq!(report2.installed.len(), 1);
    let entries: Vec<String> = std::fs::read_dir(root.join("packages/hello"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, ["0.1.0"]);
    assert!(!root.join("packages/.unpack").exists());
    manager.remove("hello").await.unwrap();
}

#[tokio::test]
async fn readonly_archive_modes_are_cleared_and_package_removable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let manager = PackageManager::open(&root).await.unwrap();

    let mut builder = tar::Builder::new(Vec::new());
    let body = b"id = \"ro\"\nname = \"RO\"\nversion = \"1.0.0\"\n";
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o444);
    header.set_size(body.len() as u64);
    header.set_cksum();
    builder.append_data(&mut header, "ro/plugin.toml", &body[..]).unwrap();
    let script = b"#!/bin/sh\n";
    let mut run = tar::Header::new_gnu();
    run.set_mode(0o555);
    run.set_size(script.len() as u64);
    run.set_cksum();
    builder.append_data(&mut run, "ro/run.sh", &script[..]).unwrap();
    let tar = builder.into_inner().unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, &tar).unwrap();
    let path = dir.path().join("ro-1.0.0.tar.gz");
    std::fs::write(&path, encoder.finish().unwrap()).unwrap();

    manager
        .install(&[format!("file:{}", path.display())], dir.path())
        .await
        .unwrap();
    let pkg_dir = manager.package_dir("ro").await.unwrap();
    assert!(!std::fs::metadata(pkg_dir.join("plugin.toml")).unwrap().permissions().readonly());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(pkg_dir.join("run.sh")).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "exec bit stripped: {mode:o}");
        assert_ne!(mode & 0o200, 0, "still readonly: {mode:o}");
    }
    // Reinstall over readonly files and remove the package afterwards.
    manager
        .install(&[format!("file:{}", path.display())], dir.path())
        .await
        .unwrap();
    manager.remove("ro").await.unwrap();
    assert!(manager.list().await.is_empty());
}

#[tokio::test]
async fn linked_package_reads_source_dir_directly_and_ignores_excluded_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let manager = PackageManager::open(&root).await.unwrap();
    let source = dir.path().join("linked-src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("plugin.toml"),
        "id = \"lk\"\nname = \"Lk\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    manager.link(&source).await.unwrap();
    assert_eq!(manager.package_dir("lk").await.unwrap(), source.canonicalize().unwrap());
    assert_eq!(manager.poll_changes().await.unwrap().len(), 1);
    assert!(manager.poll_changes().await.unwrap().is_empty());

    // Files inside excluded directories must not change the fingerprint.
    std::fs::create_dir_all(source.join("node_modules/junk")).unwrap();
    std::fs::write(source.join("node_modules/junk/x.js"), "1").unwrap();
    std::fs::create_dir_all(source.join("target")).unwrap();
    std::fs::write(source.join("target/out"), "1").unwrap();
    assert!(manager.poll_changes().await.unwrap().is_empty());

    manager.remove("lk").await.unwrap();
    assert!(source.join("plugin.toml").is_file());
}
