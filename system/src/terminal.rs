#[cfg_attr(target_os = "linux", path = "terminal/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "terminal/other.rs")]
mod kind;

pub use kind::Terminal;
