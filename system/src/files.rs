#[cfg_attr(target_os = "linux", path = "files/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "files/other.rs")]
mod found;

pub use crate::shared::{
    is_private, keep, new_private_folder, peek, place, private_file, private_folder, read_only,
    stamp,
};
pub use found::{Found, inside, open, real};
