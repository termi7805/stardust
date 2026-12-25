#[cfg_attr(target_os = "linux", path = "meter/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "meter/other.rs")]
mod reading;

pub use reading::{memory, read};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub available_mb: u64,
    pub total_mb: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub busy: u64,
    pub all: u64,
    pub used_mb: u64,
    pub total_mb: u64,
    pub agents_us: u64,
    pub agents_mb: u64,
}
