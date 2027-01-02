use std::{
    fs,
    os::{fd::AsFd, unix::fs::MetadataExt},
    path::Path,
    process::{Command, Stdio},
};

use nix::{
    sys::socket::{getsockopt, sockopt::LocalPeerPid},
    unistd::getpeereid,
};

use crate::{Folder, home};

pub fn runtime() -> Folder {
    Ok(home()?.join("Library/Application Support"))
}

pub fn data() -> Folder {
    Ok(runtime()?.join("stardust"))
}

pub fn state() -> Folder {
    data()
}

pub fn service(stream: &impl AsFd) -> Option<u32> {
    getsockopt(stream, LocalPeerPid).ok()?.try_into().ok()
}

pub fn runs(pid: u32, program: &Path) -> Option<bool> {
    let here = fs::metadata(program).ok()?.ino();
    let mut lsof = Command::new("/usr/sbin/lsof");
    lsof.args(["-a", "-w", "-d", "txt", "-Fi", "-p", &pid.to_string()]);
    let read = lsof.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&read.stdout).into_owned();
    let mut loaded = text.lines().filter_map(|line| line.strip_prefix('i')?.parse().ok());
    let first: u64 = loaded.next()?;
    Some(first == here || loaded.any(|file| file == here))
}

pub fn peer(stream: &impl AsFd) -> nix::Result<u32> {
    Ok(getpeereid(stream)?.0.as_raw())
}
