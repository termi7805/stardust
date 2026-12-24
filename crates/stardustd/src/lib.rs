//! Daemon de Stardust: motor, persistencia y servidor. Ver `docs/security.md`.

mod backend;
mod config;
mod engine;
mod prompt;
mod server;
mod store;
#[cfg(test)]
mod tests;
pub mod text;

use std::rc::Rc;

use anyhow::Result;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use config::{Config, own_uid};
pub use server::read_line;

pub async fn run(config: Config, stop: CancellationToken) -> Result<()> {
    serve(config, Rc::new(backend::RealBackend::default()), stop).await
}

/// Atiende hasta que se cancele `stop` o un cliente pida `Shutdown`. Debe llamarse dentro de un
/// `LocalSet`: todo vive en un solo hilo.
async fn serve<B: backend::Backend>(
    config: Config,
    backend: Rc<B>,
    stop: CancellationToken,
) -> Result<()> {
    let socket = server::Socket::bind(&config.runtime_dir)?;
    let store = store::Store::open(&config.data_dir)?;
    let (tx, rx) = mpsc::channel(256);
    let engine = engine::Engine::new(config, backend, store, tx.clone())?;
    let closing = CancellationToken::new();
    let accept = tokio::task::spawn_local(server::accept(socket, tx, closing.clone()));
    engine.run(rx, stop).await;
    closing.cancel();
    accept.await?;
    Ok(())
}
