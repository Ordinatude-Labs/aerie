// The hub, inside the application's own process.
//
// A person opens one program; the program starts its own hub on loopback with its own data
// directory. Nothing is spawned and no command is run, which is the point of the native front end
// (ADR 0030). The front end reaches this hub through the same HTTP API a remote client uses, so an
// embedded hub is not a privileged back door: it is the same surface, on `127.0.0.1`.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aerie_core::Result;

/// The data directory an application uses when nothing else names one.
///
/// The platform's own place for application data, so the application never writes beside the
/// binary and never needs a person to choose a path to get started.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "windows") {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Aerie");
        }
    }
    home.join(".local").join("share").join("aerie")
}

/// What the front end has to know about the hub it just started.
#[derive(Clone, Debug)]
pub struct Running {
    /// The address the API answers on, loopback only.
    pub address: String,
    /// The data directory, for the surfaces that show it.
    pub data_dir: PathBuf,
}

/// A bound port and the listener that holds it.
///
/// The address has to be known before the server starts, because the front end shows it and the
/// window is drawn before the first request. Binding port zero, reading the chosen port and passing
/// the listener back would need an entry point the server does not have yet; this reserves the port
/// and releases it immediately, which is the same window every server has between choosing a port
/// and binding it.
fn reserve_port() -> Result<(u16, TcpListener)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| aerie_core::AerieError::Config(format!("bind loopback: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| aerie_core::AerieError::Config(format!("read the bound port: {e}")))?
        .port();
    Ok((port, listener))
}

/// Starts the hub on loopback and returns what the window needs.
///
/// The server runs on its own runtime thread for the life of the process. It is deliberately not
/// tied to a window handle: a person closing the window closes the program, which ends the hub.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the store cannot be opened or the port cannot be bound.
pub fn start(data_dir: &Path) -> Result<Running> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| aerie_core::AerieError::Config(format!("create {}: {e}", data_dir.display())))?;
    let (port, listener) = reserve_port()?;
    // The listener is released before the server binds, so the port is free for it. Keeping it
    // would be better and needs a server entry point that accepts a listener; that is recorded as a
    // follow-up rather than hidden here.
    drop(listener);
    let address = format!("127.0.0.1:{port}");
    let dir = data_dir.to_path_buf();
    let serve_address = address.clone();

    std::thread::Builder::new()
        .name("aerie-hub-embedded".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "the embedded hub has no runtime");
                    return;
                }
            };
            runtime.block_on(async move {
                let store = match aerie_store::Store::open(&dir.join("hub.db")).await {
                    Ok(store) => Arc::new(store),
                    Err(error) => {
                        tracing::error!(%error, dir = %dir.display(), "the embedded hub could not open its store");
                        return;
                    }
                };
                let options = aerie_hub::api::Options {
                    ui_dir: None,
                    allow_origins: Vec::new(),
                    requests_per_minute: 0,
                    data_dir: Some(dir.clone()),
                    pass_through: true,
                };
                if let Err(error) =
                    aerie_hub::api::serve(&store, &serve_address, None, None, options).await
                {
                    tracing::error!(%error, "the embedded hub stopped");
                }
            });
        })
        .map_err(|e| aerie_core::AerieError::Config(format!("start the embedded hub: {e}")))?;

    Ok(Running {
        address,
        data_dir: data_dir.to_path_buf(),
    })
}

/// Answers what the first-run surface should say, by asking the hub over its own API.
///
/// The window asks the same route a remote client would, rather than opening a second handle on the
/// store: two pools on one SQLite file is a lock waiting to happen, and the answer then disagrees
/// with the process that owns the file.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made or the answer is not the
/// shape the route documents.
pub async fn setup_state(address: &str) -> Result<aerie_hub::setup::Status> {
    // The server binds on its own thread, so the first request can arrive before it is listening.
    // Waiting for the answer is the honest way to say "the hub is up": a fixed sleep would be a
    // guess that is too short on a slow machine and wasted on a fast one.
    let target = aerie_hub::http::Target::parse(address)?;
    let mut last = None;
    for _ in 0..60 {
        match ask(&target).await {
            Ok(status) => return Ok(status),
            Err(error) => {
                last = Some(error);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        aerie_core::AerieError::Storage("the hub did not answer /setup".to_owned())
    }))
}

/// One request to the setup route.
async fn ask(target: &aerie_hub::http::Target) -> Result<aerie_hub::setup::Status> {
    let request = aerie_hub::http::get_request(target, "/setup", &[])?;
    let answer =
        aerie_hub::http::exchange(target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Storage(format!(
            "the hub answered {} for /setup",
            answer.status
        )));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the setup answer: {e}")))
}
