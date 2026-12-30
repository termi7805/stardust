mod attachments;
mod backend;
mod chat;
mod config;
mod delivery;
mod engine;
mod execute;
mod external;
pub mod hook;
mod prompt;
pub mod report;
mod scribe;
mod security;
mod server;
mod store;
#[cfg(test)]
mod tests;
pub mod text;
mod watch;

use std::rc::Rc;

use anyhow::Result;
use stardust_core::{external as outside, protocol, watch as watched};
use stardust_runtime::problem::explain;
use stardust_system::link::waiting::Listener;
use stardust_texts::t;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use config::Config;
pub use server::{read_line, read_line_within};

pub async fn run(config: Config, stop: CancellationToken) -> Result<()> {
    serve(config, Rc::new(backend::RealBackend::default()), stop).await
}

async fn serve<B: backend::Backend>(
    config: Config,
    backend: Rc<B>,
    stop: CancellationToken,
) -> Result<()> {
    let _lock = config::lock_service(&config.runtime_dir)?;
    let door = Listener::bind(&protocol::socket_path(&config.runtime_dir))?;
    let outer = Listener::bind(&outside::socket_path(&config.runtime_dir))?;
    let watcher = Listener::bind(&watched::socket_path(&config.runtime_dir))?;
    let (store, saved) = store::Store::open(&config.data_dir, engine::RECENT_EVENTS)?;
    attachments::forget_new(&config.data_dir.join("adjuntos"));
    if let Err(e) = backend.cleanup_stale() {
        eprintln!("stardustd: {}", t!(daemon.stale_credentials, error = explain(&e)));
    }
    let (tx, rx) = mpsc::channel(256);
    let engine = engine::Engine::new(config, backend, store, saved, tx.clone());
    let closing = CancellationToken::new();
    let (to, end) = (tx.clone(), closing.clone());
    let accept = tokio::task::spawn_local(server::accept(
        door,
        server::MAX_CONNECTIONS,
        closing.clone(),
        move |stream| server::connection(stream, to.clone(), end.clone()),
    ));
    let accept_watched = tokio::task::spawn_local(server::accept(
        watcher,
        watch::MAX_CONNECTIONS,
        closing.clone(),
        {
            let tx = tx.clone();
            move |stream| watch::connection(stream, tx.clone())
        },
    ));
    let end = closing.clone();
    let accept_outside = tokio::task::spawn_local(server::accept(
        outer,
        external::MAX_CONNECTIONS,
        closing.clone(),
        move |stream| external::connection(stream, tx.clone(), end.clone()),
    ));
    engine.run(rx, stop).await;
    closing.cancel();
    accept.await?;
    accept_outside.await?;
    accept_watched.await?;
    Ok(())
}
