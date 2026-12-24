use anyhow::Result;
use stardust_runtime::problem::explain;
use stardustd::{Config, close_inherited_fds};
use tokio::{
    signal::unix::{SignalKind, signal},
    task::LocalSet,
};
use tokio_util::sync::CancellationToken;

fn main() {
    if let Err(e) = run() {
        eprintln!("stardustd: {}", explain(&e));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    close_inherited_fds()?;
    let config = Config::from_env()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()?;
    LocalSet::new().block_on(&runtime, async {
        let stop = CancellationToken::new();
        let (mut term, mut int) =
            (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
        let on_signal = stop.clone();
        tokio::task::spawn_local(async move {
            tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
            on_signal.cancel();
        });
        stardustd::run(config, stop).await
    })
}
