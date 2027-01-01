#![cfg(target_os = "linux")]

mod common;

use common::{Fixture, wait_for};
use stardust_system::meter::{Agents, Meter};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn what_a_sandboxed_agent_spends_is_read_until_it_ends() {
    let mut meter = Meter::default();
    let mut read = || meter.read(Some(std::process::id())).unwrap().agents.unwrap();
    assert_eq!(read(), Agents::default());
    let run = "(held=$(head -c 67108864 /dev/zero | tr '\\0' x); while :; do :; done) & wait";
    let (f, cancel) = (Fixture::command(run).await, CancellationToken::new());
    let mut last = 0;
    let watch = async {
        wait_for("lo que gasta", || {
            let now = read();
            assert!(now.us >= last, "{last} {now:?}");
            last = now.us;
            now.mb >= 64 && now.us >= 500_000
        })
        .await;
        cancel.cancel();
    };
    let ((result, _), ()) = tokio::join!(f.run_with(cancel.clone()), watch);
    assert_eq!(result.unwrap_err(), "cancelado");
    let after = read();
    assert!(after.us >= last && after.mb == 0, "{last} {after:?}");
}
