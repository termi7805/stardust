#[cfg_attr(unix, path = "terminal/unix.rs")]
#[cfg_attr(windows, path = "terminal/windows.rs")]
mod kind;
#[cfg(any(windows, test))]
mod lines;

pub use kind::{Keyboard, Terminal};
