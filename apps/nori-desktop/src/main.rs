//! The desktop app: Nori's local server, in a window of the system's own web view.
//!
//! It runs exactly what `nori serve` runs, on a port only this process knows, and opens the window
//! once the server answers. Data stays where the command line keeps it, `~/.nori` or `NORI_HOME`.

use std::{
    error::Error,
    net::{TcpListener as StdListener, TcpStream as StdStream},
    path::PathBuf,
    time::{Duration, Instant},
};

use nori_bridge::BridgeConfig;
use nori_core::OpenAiCompatible;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
use url::Url;

/// How long the server may take to answer before the app gives up and says why.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let ui = ui_dir(app)?;
            let port = free_port()?;
            let config = BridgeConfig {
                root: data_root(),
                workspace: workspace(),
                static_dir: Some(ui),
                port,
                model: OpenAiCompatible::from_env(),
                extensions: Vec::new(),
            };
            tauri::async_runtime::spawn(async move {
                if let Err(error) = nori_bridge::serve(config).await {
                    eprintln!("nori: {error}");
                    std::process::exit(1);
                }
            });
            wait_for_server(port)?;
            let url = Url::parse(&format!("http://127.0.0.1:{port}/"))?;
            let mut window = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("Nori")
                .inner_size(1200.0, 800.0)
                .min_inner_size(720.0, 480.0);
            // On Linux the window manager's title bar is a second bar above the app's own top bar;
            // the window manager's shortcuts still move and close the window. Windows and macOS keep
            // their title bar, which is where their close and resize controls are.
            if cfg!(target_os = "linux") {
                window = window.decorations(false);
            }
            window.build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Nori");
}

/// A port nothing is listening on. The server binds it a moment later.
fn free_port() -> Result<u16, Box<dyn Error>> {
    Ok(StdListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Blocks until the server accepts connections, so the window never opens on a refused connection.
fn wait_for_server(port: u16) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while StdStream::connect(("127.0.0.1", port)).is_err() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the server did not start within {} seconds",
                STARTUP_TIMEOUT.as_secs()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Where the interface files are inside the installed app.
fn ui_dir(app: &tauri::App) -> Result<PathBuf, Box<dyn Error>> {
    let resources = app.path().resource_dir()?;
    ["ui", "ui/dist", "dist", "_up_/nori-ui/dist", "."]
        .iter()
        .map(|name| resources.join(name))
        .find(|dir| dir.join("index.html").is_file())
        .ok_or_else(|| {
            format!(
                "the interface files are missing from the app ({})",
                resources.display()
            )
            .into()
        })
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn data_root() -> PathBuf {
    std::env::var_os("NORI_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|home| home.join(".nori")))
        .unwrap_or_else(|| PathBuf::from(".nori"))
}

/// Where a session's tools run. A window has no meaningful working directory, so it is the user's
/// home unless `NORI_WORKSPACE` says otherwise.
fn workspace() -> PathBuf {
    std::env::var_os("NORI_WORKSPACE")
        .map(PathBuf::from)
        .or_else(home)
        .unwrap_or_else(|| PathBuf::from("."))
}
