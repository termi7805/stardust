pub use super::ps::{alive, reader};

pub fn parent() -> u32 {
    std::os::unix::process::parent_id()
}
