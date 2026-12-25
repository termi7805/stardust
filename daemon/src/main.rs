use anyhow::Result;
use stardust_runtime::problem::explain;
use stardust_system::process::{close_inherited, told_to_stop};
use stardustd::Config;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

fn main() {
    if let Err(e) = run() {
        eprintln!("stardustd: {}", explain(&e));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    close_inherited()?;
    let config = Config::from_env()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()?;
    LocalSet::new().block_on(&runtime, async {
        let stop = CancellationToken::new();
        let (told, on_signal) = (told_to_stop()?, stop.clone());
        tokio::task::spawn_local(async move {
            told.await;
            on_signal.cancel();
        });
        stardustd::run(config, stop).await
    })
}
