//! The link to the server: connects, watches everything and writes what it
//! hears into the shared [`Model`]. The only writer; the UI only reads.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use eframe::egui;
use futures_util::StreamExt;
use tanuki::{Client, ClientName, Query};
use tracing::info;

use crate::model::Model;

/// Where the browser build connects, and the default of the native one.
pub const DEFAULT_URL: &str = "wss://tanuki.fbk.red/ws";

const CLIENT_NAME: &str = "tanuki inspector";

pub type Shared = Arc<Mutex<Model>>;

/// Locks the model; a panic elsewhere doesn't take the UI down with it.
pub fn lock(model: &Shared) -> MutexGuard<'_, Model> {
    model.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a link on a background thread with its own Tokio runtime. It writes
/// into `model` until it ends, then records why.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn(url: String, model: Shared, repaint: egui::Context) {
    use tracing::warn;

    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                warn!(%error, "couldn't start the Tokio runtime");
                lock(&model).end(format!("couldn't start the Tokio runtime: {error}"));
                repaint.request_repaint();
                return;
            }
        };
        runtime.block_on(run(url, model, repaint));
    });
}

/// Starts a link on the browser's event loop.
#[cfg(target_arch = "wasm32")]
pub fn spawn(url: String, model: Shared, repaint: egui::Context) {
    wasm_bindgen_futures::spawn_local(run(url, model, repaint));
}

#[cfg(not(target_arch = "wasm32"))]
async fn connect(url: &str, name: ClientName) -> Result<Client, String> {
    tanuki::connect_spawned(url, name)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(target_arch = "wasm32")]
async fn connect(url: &str, name: ClientName) -> Result<Client, String> {
    tanuki::connect_web(url, name).map_err(|error| error.to_string())
}

async fn run(url: String, model: Shared, repaint: egui::Context) {
    info!(%url, "connecting");
    let reason = session(&url, &model, &repaint).await;
    info!(%reason, "disconnected");
    lock(&model).end(reason);
    repaint.request_repaint();
}

/// Watches until something fails; the result says what.
async fn session(url: &str, model: &Shared, repaint: &egui::Context) -> String {
    let name = match ClientName::try_from(CLIENT_NAME.to_owned()) {
        Ok(name) => name,
        Err(error) => return error.to_string(),
    };
    let client = match connect(url, name).await {
        Ok(client) => client,
        Err(error) => return format!("couldn't connect: {error}"),
    };
    let watch = match client.watch_raw(Query::ALL).await {
        Ok(watch) => watch,
        Err(error) => return error.to_string(),
    };
    let mut states = watch.states();
    while let Some(state) = states.next().await {
        match state {
            Ok(instances) => {
                lock(model).set_instances(instances);
                repaint.request_repaint();
            }
            Err(ended) => return ended.to_string(),
        }
    }
    "the watch ended".into()
}
