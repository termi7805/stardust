pub use super::{ps::all, unix::end};

pub fn place(root: u32) -> String {
    all().into_iter().find(|process| process.pid == root).map(|p| p.place).unwrap_or_default()
}

pub fn talks(_: u32) -> impl Fn(u32) -> Option<bool> {
    |_| None
}
