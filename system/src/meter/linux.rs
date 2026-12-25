use std::{fs, path::PathBuf};

use nix::unistd::geteuid;

use super::{Memory, Reading};

pub fn read() -> Option<Reading> {
    let text = |path: &str| fs::read_to_string(path).unwrap_or_default();
    let Memory { available_mb, total_mb } = memory();
    let used_mb = total_mb.saturating_sub(available_mb);
    let (busy, all) = processor(&text("/proc/stat"));
    let (agents_us, agents_mb) = agents();
    Some(Reading { busy, all, used_mb, total_mb, agents_us, agents_mb })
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

fn agents() -> (u64, u64) {
    let uid = geteuid().as_raw();
    let root = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice");
    let scopes = fs::read_dir(root).into_iter().flatten().flatten().filter(|e| {
        let name = e.file_name();
        name.to_str().is_some_and(|n| n.starts_with("stardust-") && n.ends_with(".scope"))
    });
    scopes.fold((0, 0), |(us, mb), scope| {
        let read = |name: &str, key: &str| {
            let path: PathBuf = scope.path().join(name);
            field(&fs::read_to_string(path).unwrap_or_default(), key)
        };
        (us + read("cpu.stat", "usage_usec "), mb + read("memory.stat", "anon ") / 1024 / 1024)
    })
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
    fn this_computer_can_be_read() {
        let read = read().unwrap();
        assert!(read.total_mb > read.used_mb && read.used_mb > 0 && read.all > read.busy);
    }
}
