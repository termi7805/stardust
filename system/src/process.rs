#[cfg_attr(unix, path = "process/unix.rs")]
#[cfg_attr(windows, path = "process/windows.rs")]
mod kind;

pub use kind::{
    Group, LINKS, adopt_orphans, close_inherited, detach, inherits, is_program, link, own_group,
    restrain, unblock,
};
#[cfg(feature = "tokio")]
pub use kind::{Pipe, pipe, told_to_stop};
#[cfg(unix)]
pub use kind::{current_uid, is_alive, terminate_group_and_pids};
