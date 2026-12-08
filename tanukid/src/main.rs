use std::{
    io::{self, IsTerminal},
    net::SocketAddr,
};

use tanukid::{core::DEFAULT_CALL_TIMEOUT, serve_with_shutdown, ws};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

const DEFAULT_LISTEN: &str = "127.0.0.1:5167";

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("invalid TANUKI_LISTEN address {address:?}: {source}")]
    Listen {
        address: String,
        source: std::net::AddrParseError,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt()
        // No color codes in the journal or a log file.
        .with_ansi(io::stdout().is_terminal())
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let address = std::env::var("TANUKI_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.into());
    let address: SocketAddr = address
        .parse()
        .map_err(|source| Error::Listen { address, source })?;
    let listener = TcpListener::bind(address).await?;
    info!(address = %listener.local_addr()?, "listening");

    serve_with_shutdown(
        listener,
        DEFAULT_CALL_TIMEOUT,
        ws::Config::default(),
        async {
            if let Err(error) = tokio::signal::ctrl_c().await {
                tracing::error!(%error, "couldn't listen for Ctrl-C");
                std::future::pending::<()>().await;
            }
            info!("shutting down");
        },
    )
    .await?;
    Ok(())
}
