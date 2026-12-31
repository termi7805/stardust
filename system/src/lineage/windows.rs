use std::{collections::HashMap, path::PathBuf};

use stardust_core::watch::Process;
use winsafe::{HPROCESS, HPROCESSLIST, co};

use super::Ancestor;

const RUNNING: u32 = 259;

pub fn parent() -> u32 {
    all().get(&std::process::id()).map_or(0, |(parent, _)| *parent)
}

pub fn reader() -> impl Fn(u32) -> Option<Ancestor> {
    let all = all();
    move |pid| {
        let (parent, name) = all.get(&pid)?.clone();
        let time = born(pid).unwrap_or_default();
        let older = born(parent).is_some_and(|before| before <= time);
        let parent = if older { parent } else { 0 };
        let process = Process { pid, born: time.to_string() };
        Some(Ancestor { process, parent, name, args: None })
    }
}

pub fn pids() -> Vec<u32> {
    all().into_keys().collect()
}

pub fn folders(pids: &[u32]) -> Vec<Option<PathBuf>> {
    vec![None; pids.len()]
}

pub fn alive(processes: &[Process]) -> Vec<bool> {
    let here =
        |process: &Process| born(process.pid).is_some_and(|time| time.to_string() == process.born);
    processes.iter().map(here).collect()
}

fn all() -> HashMap<u32, (u32, String)> {
    let Ok(mut list) = HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None) else {
        return HashMap::new();
    };
    let read = list.iter_processes().map_while(Result::ok);
    read.map(|entry| (entry.th32ProcessID, (entry.th32ParentProcessID, entry.szExeFile())))
        .collect()
}

fn born(pid: u32) -> Option<u64> {
    let access = co::PROCESS::QUERY_LIMITED_INFORMATION;
    let process = HPROCESS::OpenProcess(access, false, pid).ok()?;
    let running = process.GetExitCodeProcess().ok()? == RUNNING;
    let (created, ..) = process.GetProcessTimes().ok().filter(|_| running)?;
    Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}
