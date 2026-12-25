#[cfg_attr(unix, path = "process/unix.rs")]
#[cfg_attr(windows, path = "process/windows.rs")]
mod kind;

pub use kind::{LINKS, detach, inherits, is_program, link};
