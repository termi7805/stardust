#![cfg(target_os = "macos")]
mod common;
use common::{Fixture, follow, task};
use stardust_core::PermissionMode;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn path_of_a_task() {
    println!("DIAG PATH {}", std::env::var("PATH").unwrap());
    let f = Fixture::command("").await;
    let (tx, output) = mpsc::channel(4);
    let mut t = task(&f, "echo $PATH; for p in git gh brew node npm pnpm cargo python3; do echo $p: $(command -v $p); done", None);
    t.mode = if std::env::var("DIAG_MODE").as_deref() == Ok("full") { PermissionMode::FullAccess } else { PermissionMode::Sandbox };
    let started = stardust_runtime::task::run_with(&f.tools, t, tx, CancellationToken::new());
    let (done, lines) = tokio::join!(started, follow(output));
    println!("DIAG {done:?} {lines:#?}");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    println!("DIAG GH {:?}", stardust_runtime::github::read_issue(root, 1).await.map_err(common::said));
}
