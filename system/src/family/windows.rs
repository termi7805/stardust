use winsafe::{HPROCESSLIST, co};

use super::{Family, Process};
use crate::process::Group;

pub fn place(_: u32) -> String {
    String::new()
}

pub fn all() -> Vec<Process> {
    let Ok(mut list) = HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None) else {
        return vec![];
    };
    let read = list.iter_processes().map_while(Result::ok).map(|entry| Process {
        pid: entry.th32ProcessID,
        parent: entry.th32ParentProcessID,
        group: 0,
        place: String::new(),
        foreground: false,
        alive: true,
        name: entry.szExeFile(),
    });
    read.collect()
}

pub fn end(family: &Family) {
    drop(Group::of(Some(family.root)));
}

pub fn talks(_: u32) -> impl Fn(u32) -> Option<bool> {
    |_| None
}
