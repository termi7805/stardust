#[cfg_attr(target_os = "linux", path = "meter/linux.rs")]
#[cfg_attr(target_os = "macos", path = "meter/macos.rs")]
#[cfg_attr(windows, path = "meter/windows.rs")]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_of_this_computer_is_known() {
        let memory = memory();
        assert!(memory.total_mb >= 1024, "{memory:?}");
        assert!((1..=memory.total_mb).contains(&memory.available_mb), "{memory:?}");
    }
}
