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
    if std::env::args().nth(1).as_deref() == Some("sandbox-check") {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let results = runtime.block_on(stardust_runtime::run_self_check())?;
        let mut all_ok = true;
        for item in &results {
            let status = if item.ok { "OK" } else { "FAIL" };
            println!("{status} {}: {}", item.name, item.detail);
            all_ok &= item.ok;
        }
        if !all_ok {
            std::process::exit(1);
        }
        return Ok(());
    }
    let config = Config::from_env()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(if cfg!(windows) { 512 } else { 4 })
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
