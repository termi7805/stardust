pub use super::ps::{alive, folders, pids, reader};

pub fn parent() -> u32 {
    std::os::unix::process::parent_id()
}
