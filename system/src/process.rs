#[cfg_attr(unix, path = "process/unix.rs")]
#[cfg_attr(windows, path = "process/windows.rs")]
mod kind;

pub use kind::{
    Group, LINKS, adopt_orphans, close_inherited, detach, inherits, is_program, link, own_group,
    restrain, unblock,
};
use std::{ffi::OsStr, process::Command};

pub fn quiet(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    kind::hide(&mut command);
    command
}

pub fn with_console(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

#[cfg(feature = "tokio")]
pub use kind::{Pipe, pipe, told_to_stop};
#[cfg(unix)]
pub use kind::{current_uid, is_alive, terminate_group_and_pids};
