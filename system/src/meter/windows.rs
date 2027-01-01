use winsafe::GlobalMemoryStatusEx;

use super::{Memory, Reading};

pub fn read() -> Option<Reading> {
    None
}

pub fn memory() -> Memory {
    let mb = |bytes: u64| bytes / 1024 / 1024;
    GlobalMemoryStatusEx().map_or_else(
        |_| Memory::default(),
        |status| Memory {
            available_mb: mb(status.ullAvailPhys),
            total_mb: mb(status.ullTotalPhys),
        },
    )
}
