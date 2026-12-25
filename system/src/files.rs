#[cfg_attr(target_os = "linux", path = "files/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "files/other.rs")]
mod found;

pub use crate::shared::{private_file, stamp};
pub use found::{Found, open, real};
