use winsafe::{GlobalMemoryStatusEx, HPROCESS, co};

use super::{Id, Memory, Spent};
use crate::native;

const MOST: u32 = 256;

#[derive(Default)]
pub struct Processor;

impl Processor {
    pub fn read(&mut self) -> Option<(u64, u64)> {
        let (idle, kernel, user) = native::times()?;
        Some(((kernel + user).saturating_sub(idle), kernel + user))
    }
}

pub fn memory() -> Memory {
    GlobalMemoryStatusEx().map_or_else(
        |_| Memory::default(),
        |status| Memory {
            available_mb: status.ullAvailPhys / super::MB,
            total_mb: status.ullTotalPhys / super::MB,
        },
    )
}

pub fn job(service: u32) -> impl Iterator<Item = String> {
    (1..=MOST).map(move |n| format!("Local\\stardust-{service}-{n}"))
}

pub fn spent(service: u32, _: &[Id]) -> Vec<Spent> {
    let read = job(service).zip(1..).filter_map(|(name, n)| {
        let (own_us, pids) = native::job(&name)?;
        let bytes = pids.into_iter().filter_map(private).sum();
        Some(Spent { id: (n, 0), own_us, bytes, ..Spent::default() })
    });
    read.collect()
}

fn private(pid: u32) -> Option<u64> {
    let access = co::PROCESS::QUERY_LIMITED_INFORMATION;
    let process = HPROCESS::OpenProcess(access, false, pid).ok()?;
    Some(process.GetProcessMemoryInfo().ok()?.PrivateUsage as u64)
}
