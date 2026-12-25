mod attachments;
mod backend;
mod config;
mod delivery;
mod engine;
mod execute;
mod prompt;
mod server;
mod store;
#[cfg(test)]
mod tests;
pub mod text;

use std::rc::Rc;

use anyhow::Result;
use stardust_core::protocol::socket_path;
use stardust_runtime::problem::explain;
use stardust_system::link::waiting::Listener;
use stardust_texts::t;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use config::{Config, close_inherited_fds};
pub use server::read_line;

pub async fn run(config: Config, stop: CancellationToken) -> Result<()> {
    serve(config, Rc::new(backend::RealBackend::default()), stop).await
}

async fn serve<B: backend::Backend>(
    config: Config,
    backend: Rc<B>,
    stop: CancellationToken,
) -> Result<()> {
    let _lock = config::lock_service(&config.runtime_dir)?;
    let door = Listener::bind(&socket_path(&config.runtime_dir))?;
    let (store, saved) = store::Store::open(&config.data_dir, engine::RECENT_EVENTS)?;
    attachments::forget_new(&config.data_dir.join("adjuntos"));
    if let Err(e) = backend.cleanup_stale() {
        eprintln!("stardustd: {}", t!(daemon.stale_credentials, error = explain(&e)));
    }
    let (tx, rx) = mpsc::channel(256);
    let engine = engine::Engine::new(config, backend, store, saved, tx.clone());
    let closing = CancellationToken::new();
    let accept = tokio::task::spawn_local(server::accept(door, tx, closing.clone()));
    engine.run(rx, stop).await;
    closing.cancel();
    accept.await?;
    Ok(())
}
