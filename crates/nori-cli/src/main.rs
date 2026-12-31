//! `nori`: run the app's local server, or manage plugin packages from a terminal.

use std::{path::PathBuf, process::ExitCode};

use nori_bridge::BridgeConfig;
use nori_core::OpenAiCompatible;
use nori_pkg::{PackageManager, Source};

const USAGE: &str = "\
nori serve [--root DIR] [--workspace DIR] [--port N] [--static DIR]
nori pkg [--root DIR] <command>

  init                          create the package directory
  registry list                 show configured registries
  registry add NAME URL         add a registry (index.json URL or local path)
  registry remove NAME
  search [QUERY]                search the registries
  info ID                       show an installed package and the versions available
  install SPEC...               ID, ID@REQUIREMENT, path:DIR or file:ARCHIVE.tar.gz
  remove ID                     remove a package and what only it needed
  update [ID...]                update to the newest allowed versions
  list                          show installed packages
  enable ID | disable ID
  link DIR                      use a directory as a package without copying it
  verify                        check installed packages against the disk

Environment: NORI_HOME (default ~/.nori), NORI_API_BASE, NORI_API_KEY, NORI_MODEL
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(command) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(());
    };
    match command {
        "serve" => serve(&args[1..]),
        "pkg" => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime.block_on(pkg(&args[1..]))
        }
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command `{other}`; see `nori --help`")),
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    let mut root = default_root();
    let mut workspace = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut static_dir = std::env::var_os("NORI_STATIC").map(PathBuf::from);
    let mut port: u16 = std::env::var("NORI_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(8787);
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--root" => root = PathBuf::from(value()?),
            "--workspace" => workspace = PathBuf::from(value()?),
            "--static" => static_dir = Some(PathBuf::from(value()?)),
            "--port" => {
                port = value()?
                    .parse()
                    .map_err(|_| "--port must be a number".to_owned())?
            }
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    let config = BridgeConfig {
        root: absolute_path(&root),
        workspace,
        static_dir,
        port,
        model: OpenAiCompatible::from_env(),
        // Rust plugins compiled into this binary are listed here.
        extensions: Vec::new(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime
        .block_on(nori_bridge::serve(config))
        .map_err(|error| error.to_string())
}

async fn pkg(args: &[String]) -> Result<(), String> {
    let mut root = default_root();
    let mut rest = args;
    if rest.first().map(String::as_str) == Some("--root") {
        root = PathBuf::from(rest.get(1).ok_or("--root needs a value")?);
        rest = &rest[2..];
    }
    let Some(command) = rest.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(());
    };
    let args = &rest[1..];
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let manager = PackageManager::open(&absolute_path(&root))
        .await
        .map_err(|error| error.to_string())?;
    let fail = |error: nori_pkg::PkgError| error.to_string();
    match command {
        "init" => println!("Package directory ready: {}", root.display()),
        "registry" => match args.first().map(String::as_str) {
            Some("list") | None => {
                for registry in manager.registries().await {
                    println!("{}\t{}", registry.name, registry.url);
                }
            }
            Some("add") => {
                let [name, url] = args
                    .get(1..3)
                    .ok_or("usage: nori pkg registry add NAME URL")?
                else {
                    return Err("usage: nori pkg registry add NAME URL".into());
                };
                manager.add_registry(name, url).await.map_err(fail)?;
                println!("Added registry {name} ({url})");
            }
            Some("remove") => {
                let name = args.get(1).ok_or("usage: nori pkg registry remove NAME")?;
                manager.remove_registry(name).await.map_err(fail)?;
                println!("Removed registry {name}");
            }
            Some(other) => return Err(format!("unknown registry command `{other}`")),
        },
        "search" => {
            let query = args.first().cloned().unwrap_or_default();
            for hit in manager.search(&query).await {
                let installed = hit
                    .installed
                    .map(|version| format!(" (installed {version})"))
                    .unwrap_or_default();
                println!(
                    "{}\t{}\t{}{}",
                    hit.id, hit.latest, hit.description, installed
                );
            }
        }
        "info" => {
            let id = args.first().ok_or("usage: nori pkg info ID")?;
            let info = manager.info(id).await;
            match info.installed {
                Some(package) => println!(
                    "{} {} ({})",
                    package.id,
                    package.version,
                    if package.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ),
                None => println!("{id} is not installed"),
            }
            for version in info.available {
                let dependencies: Vec<String> = version
                    .dependencies
                    .iter()
                    .map(|(id, req)| format!("{id} {req}"))
                    .collect();
                println!(
                    "  {} from {} [{}]",
                    version.version,
                    version.registry,
                    dependencies.join(", ")
                );
            }
        }
        "install" => {
            if args.is_empty() {
                return Err("usage: nori pkg install SPEC...".into());
            }
            let report = manager.install(args, &cwd).await.map_err(fail)?;
            print_report(&report);
        }
        "remove" => {
            let id = args.first().ok_or("usage: nori pkg remove ID")?;
            for id in manager.remove(id).await.map_err(fail)? {
                println!("Removed {id}");
            }
        }
        "update" => {
            let report = manager.update(args).await.map_err(fail)?;
            print_report(&report);
        }
        "list" => {
            for package in manager.list().await {
                let source = match &package.source {
                    Source::Registry { registry, .. } => format!("registry {registry}"),
                    Source::Local { path } => format!("local {}", path.display()),
                    Source::Link { path } => format!("link {}", path.display()),
                };
                println!(
                    "{}\t{}\t{}\t{}",
                    package.id,
                    package.version,
                    if package.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    source
                );
            }
        }
        "enable" | "disable" => {
            let id = args
                .first()
                .ok_or(format!("usage: nori pkg {command} ID"))?;
            manager
                .set_enabled(id, command == "enable")
                .await
                .map_err(fail)?;
            println!(
                "{id} is now {}",
                if command == "enable" {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        "link" => {
            let path = args.first().ok_or("usage: nori pkg link DIR")?;
            let package = manager.link(&PathBuf::from(path)).await.map_err(fail)?;
            println!("Linked {} {}", package.id, package.version);
        }
        "verify" => {
            let problems = manager.verify().await;
            if problems.is_empty() {
                println!("All installed packages are consistent.");
            } else {
                for problem in &problems {
                    println!("{problem}");
                }
                return Err(format!("{} problem(s)", problems.len()));
            }
        }
        other => return Err(format!("unknown pkg command `{other}`; see `nori --help`")),
    }
    Ok(())
}

fn print_report(report: &nori_pkg::InstallReport) {
    for package in &report.installed {
        println!("Installed {} {}", package.id, package.version);
    }
    for id in &report.unchanged {
        println!("Unchanged {id}");
    }
    for id in &report.removed {
        println!("Removed {id}");
    }
    if report.installed.is_empty() && report.unchanged.is_empty() && report.removed.is_empty() {
        println!("Nothing to do.");
    }
}

fn absolute_path(path: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

fn default_root() -> PathBuf {
    default_root_from(
        std::env::var_os("NORI_HOME"),
        std::env::var_os("USERPROFILE"),
        std::env::var_os("HOME"),
        &std::env::temp_dir(),
    )
}

fn default_root_from(
    nori_home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    temp_dir: &std::path::Path,
) -> PathBuf {
    if let Some(path) = nori_home.filter(|value| !value.is_empty()) {
        return PathBuf::from(path);
    }
    for base in [userprofile, home].into_iter().flatten() {
        if !base.is_empty() {
            return PathBuf::from(base).join(".nori");
        }
    }
    temp_dir.join(".nori")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn default_root_prefers_nori_home_then_userprofile_then_home_then_temp() {
        let temp = std::env::temp_dir();
        let temp = temp.as_path();
        assert_eq!(
            default_root_from(
                Some(OsString::from("/custom")),
                Some(OsString::from("/profile")),
                Some(OsString::from("/home")),
                temp,
            ),
            PathBuf::from("/custom")
        );
        assert_eq!(
            default_root_from(
                None,
                Some(OsString::from("C:\\Users\\u")),
                Some(OsString::from("/home")),
                temp,
            ),
            PathBuf::from("C:\\Users\\u").join(".nori")
        );
        assert_eq!(
            default_root_from(
                Some(OsString::new()),
                Some(OsString::new()),
                Some(OsString::from("/home")),
                temp,
            ),
            PathBuf::from("/home/.nori")
        );
        let fallback = default_root_from(None, None, Some(OsString::new()), temp);
        assert_eq!(fallback, temp.join(".nori"));
        assert!(fallback.is_absolute());
    }
}
