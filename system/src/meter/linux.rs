use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::param::clock_ticks_per_second;

use super::{
    Id, Memory, Spent,
    tree::{self, Process},
};

#[derive(Default)]
pub struct Processor;

impl Processor {
    pub fn read(&mut self) -> Option<(u64, u64)> {
        Some(processor(&fs::read_to_string("/proc/stat").ok()?))
    }
}

fn processor(stat: &str) -> (u64, u64) {
    let line = stat.lines().next().unwrap_or_default();
    let times: Vec<u64> =
        line.split_whitespace().skip(1).take(8).filter_map(|n| n.parse().ok()).collect();
    let all = times.iter().sum();
    let idle: u64 = times.iter().skip(3).take(2).sum();
    (all - idle, all)
}

pub fn memory() -> Memory {
    parse(&fs::read_to_string("/proc/meminfo").unwrap_or_default())
}

fn parse(info: &str) -> Memory {
    let mb = |name| field(info, name) / 1024;
    Memory { available_mb: mb("MemAvailable:"), total_mb: mb("MemTotal:") }
}

fn field(text: &str, name: &str) -> u64 {
    let line = text.lines().find_map(|l| l.strip_prefix(name));
    line.and_then(|l| l.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}

struct Stat {
    process: Process,
    born: u64,
    own: u64,
    waited: u64,
}

pub fn spent(service: u32, known: &[Id]) -> Vec<Spent> {
    let pids = fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = pids.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    let all: BTreeMap<u32, Stat> = pids.filter_map(|pid| Some((pid, stat(pid)?))).collect();
    let listed: Vec<_> = all.values().map(|stat| stat.process).collect();
    let known = tree::same(known, |pid| Some(all.get(&pid)?.born));
    let mut scopes: BTreeMap<PathBuf, Option<Spent>> = BTreeMap::new();
    let mut found = vec![];
    for Process { pid, parent, .. } in tree::below(service, &listed, &known) {
        if let Some(path) = scope(pid) {
            let counted = scopes.entry(path).or_insert_with_key(|path| group(path));
            if counted.is_some() {
                continue;
            }
        }
        let stat = &all[&pid];
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let us = |ticks: u64| ticks * 1_000_000 / clock_ticks_per_second().max(1);
        found.push(Spent {
            id: (pid, stat.born),
            parent,
            own_us: us(stat.own),
            waited_us: us(stat.waited),
            bytes: field(&status, "RssAnon:") * 1024,
        });
    }
    found.extend(scopes.into_values().flatten());
    found
}

fn scope(pid: u32) -> Option<PathBuf> {
    within(&fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?)
}

fn within(cgroup: &str) -> Option<PathBuf> {
    let path = Path::new(cgroup.lines().find_map(|line| line.strip_prefix("0::/"))?);
    let ours = |path: &&Path| {
        let name = path.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| name.starts_with("stardust-") && name.ends_with(".scope"))
    };
    Some(Path::new("/sys/fs/cgroup").join(path.ancestors().find(ours)?))
}

fn group(path: &Path) -> Option<Spent> {
    let read = |name: &str| fs::read_to_string(path.join(name)).ok();
    Some(Spent {
        id: (0, fs::metadata(path).ok()?.ino()),
        own_us: field(&read("cpu.stat")?, "usage_usec "),
        bytes: field(&read("memory.stat")?, "anon "),
        ..Spent::default()
    })
}

fn stat(pid: u32) -> Option<Stat> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    numbers(pid, &String::from_utf8_lossy(&stat))
}

fn numbers(pid: u32, stat: &str) -> Option<Stat> {
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split(' ').collect();
    let number = |n: usize| fields.get(n)?.parse::<u64>().ok();
    if matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    let process = Process { pid, parent: number(1)? as u32, group: number(2)? as u32 };
    let (own, waited) = (number(11)? + number(12)?, number(13)? + number(14)?);
    Some(Stat { process, born: number(19)?, own, waited })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_for_the_disk_is_not_work() {
        let stat = "cpu  10 1 5 70 14 0 0 0 9 9\ncpu0 1 1 1 1 1 1 1 1 1 1\n";
        assert_eq!(processor(stat), (16, 100));
        assert_eq!(processor(""), (0, 0));
    }

    #[test]
    fn memory_in_use_leaves_out_what_can_be_freed() {
        let info = "MemTotal: 8192000 kB\nMemFree: 1 kB\nMemAvailable: 2048000 kB\n";
        assert_eq!(parse(info), Memory { available_mb: 2000, total_mb: 8000 });
        assert_eq!(field("anon 5\nanon_thp 9\n", "anon "), 5);
    }

    #[test]
    fn the_times_are_read_after_any_name() {
        let line = "7 (a) b (c)) S 5 6 5 0 -1 4 1 2 3 4 50 6 70 8 20 0 1 0 98765 1 2";
        let read = numbers(7, line).unwrap();
        assert_eq!((read.process.parent, read.process.group, read.born), (5, 6, 98_765));
        assert_eq!((read.own, read.waited), (56, 78));
        assert!(numbers(7, &line.replace(" S ", " Z ")).is_none());
    }

    #[test]
    fn a_sandboxed_agent_has_a_group_of_its_own() {
        let user = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        let scope = format!("/sys/fs/cgroup{user}/stardust-a.scope");
        assert_eq!(within(&format!("0::{user}/stardust-a.scope\n")), Some(scope.clone().into()));
        assert_eq!(within(&format!("0::{user}/stardust-a.scope/b\n")), Some(scope.into()));
        assert_eq!(within(&format!("0::{user}/stardust-app.service\n")), None);
        assert_eq!(within("1:name=x:/stardust-a.scope\n"), None);
    }
}
