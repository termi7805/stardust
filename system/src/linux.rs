use std::{
    fs,
    os::{fd::AsFd, unix::fs::MetadataExt},
    path::Path,
};

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

use stardust_core::Problem;

use crate::{Folder, home, variable};

pub fn runtime() -> Folder {
    variable("XDG_RUNTIME_DIR").map_err(|_| Problem::NoSystemd)
}

pub fn data() -> Folder {
    own("XDG_DATA_HOME", ".local/share")
}

pub fn state() -> Folder {
    own("XDG_STATE_HOME", ".local/state")
}

fn own(name: &str, usual: &str) -> Folder {
    let base = variable(name).or_else(|_| home().map(|home| home.join(usual)))?;
    Ok(base.join("stardust"))
}

pub fn service(stream: &impl AsFd) -> Option<u32> {
    getsockopt(stream, PeerCredentials).ok()?.pid().try_into().ok()
}

pub fn runs(pid: u32, program: &Path) -> Option<bool> {
    let running = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    let here = fs::metadata(program).ok()?;
    Some((running.dev(), running.ino()) == (here.dev(), here.ino()))
}

pub fn peer(stream: &impl AsFd) -> nix::Result<u32> {
    Ok(getsockopt(stream, PeerCredentials)?.uid())
}
