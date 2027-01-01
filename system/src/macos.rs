use std::os::fd::AsFd;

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

pub fn peer(stream: &impl AsFd) -> nix::Result<u32> {
    Ok(getpeereid(stream)?.0.as_raw())
}
