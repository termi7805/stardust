//! Pruebas sobre el binario real.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};

/// Quien lanza el daemon puede haber dejado ficheros abiertos; los agentes no deben heredarlos.
#[test]
fn inherited_descriptors_are_closed() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    fs::create_dir(&run).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let leaked = dir.path().join("filtrado");
    let mut daemon = Command::new("/bin/sh")
        .args(["-c", "exec 7>\"$1\" 9<\"$2\"; exec \"$0\"", env!("CARGO_BIN_EXE_stardustd")])
        .arg(&leaked)
        .arg(dir.path())
        .env("XDG_RUNTIME_DIR", &run)
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let socket = run.join("stardust/stardustd.sock");
    for _ in 0..500 {
        if socket.exists() {
            break;
        }
        sleep(Duration::from_millis(10));
    }
    let started = socket.exists();
    let open: Vec<_> = fs::read_dir(format!("/proc/{}/fd", daemon.id()))
        .unwrap()
        .filter_map(|e| fs::read_link(e.unwrap().path()).ok())
        .collect();
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    assert!(started && leaked.exists());
    assert!(open.len() > 3 && !open.contains(&leaked), "{open:?}");
    assert!(!open.iter().any(|p| p == dir.path()), "{open:?}");
}
