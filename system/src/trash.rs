#[cfg_attr(target_os = "macos", path = "trash/macos.rs")]
#[cfg_attr(windows, path = "trash/windows.rs")]
#[cfg_attr(not(any(target_os = "macos", windows)), path = "trash/linux.rs")]
mod os;

pub use os::send;
