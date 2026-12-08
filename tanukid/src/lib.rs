//! Tanuki server: a broker for entities and the interfaces clients provide on
//! them.

use std::{future::Future, io, time::Duration};

use tokio::{net::TcpListener, sync::oneshot};

pub mod core;
pub mod http;
pub mod json;
pub mod runtime;
pub mod ws;

/// How long connections get to wind down after a shutdown signal. Provisional.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Serves the WebSocket and the HTTP push endpoint on `listener` until the process ends.
pub async fn serve(
    listener: TcpListener,
    call_timeout: Duration,
    config: ws::Config,
) -> io::Result<()> {
    serve_with_shutdown(listener, call_timeout, config, std::future::pending()).await
}

/// Like [`serve`], but stops accepting when `shutdown` completes and returns
/// once connections have ended or [`SHUTDOWN_GRACE`] has passed.
pub async fn serve_with_shutdown(
    listener: TcpListener,
    call_timeout: Duration,
    config: ws::Config,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let (core, _task) = runtime::spawn(core::Core::new(call_timeout));
    let router = ws::router(core.clone(), config).merge(http::router(core));
    let (signalled, signal) = oneshot::channel::<()>();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        shutdown.await;
        let _ = signalled.send(());
    });
    tokio::select! {
        result = server => result,
        _ = async {
            // Upgraded connections may keep the graceful shutdown waiting.
            if signal.await.is_ok() {
                tokio::time::sleep(SHUTDOWN_GRACE).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => Ok(()),
    }
}
