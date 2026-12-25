use std::{fs, path::PathBuf, thread, time::Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: Option<f32>,
    pub used_mb: u64,
    pub total_mb: u64,
    pub agents_cpu: Option<f32>,
    pub agents_mb: u64,
}

#[derive(Clone, Copy)]
struct Mark {
    at: Instant,
    busy: u64,
    all: u64,
    agents_us: u64,
}

#[derive(Default)]
pub struct Meter {
    last: Option<Mark>,
}

impl Meter {
    pub fn read(&mut self) -> Usage {
        let text = |path: &str| fs::read_to_string(path).unwrap_or_default();
        let (used_mb, total_mb) = memory(&text("/proc/meminfo"));
        let (busy, all) = processor(&text("/proc/stat"));
        let (agents_us, agents_mb) = agents();
        let now = Mark { at: Instant::now(), busy, all, agents_us };
        let last = self.last.replace(now);
        let cores = thread::available_parallelism().map_or(1, |n| n.get()) as f32;
        Usage {
            cpu: last
                .and_then(|old| share(now.busy, old.busy, (now.all - old.all.min(all)) as f32)),
            used_mb,
            total_mb,
            agents_cpu: last.and_then(|old| {
                let time = (now.at - old.at).as_micros() as f32 * cores;
                share(now.agents_us, old.agents_us, time)
            }),
            agents_mb,
        }
    }
}

fn share(now: u64, old: u64, whole: f32) -> Option<f32> {
    (whole > 0.).then(|| (now.saturating_sub(old) as f32 / whole).min(1.))
}

fn processor(stat: &str) -> (u64, u64) {
    let line = stat.lines().next().unwrap_or_default();
    let times: Vec<u64> =
        line.split_whitespace().skip(1).take(8).filter_map(|n| n.parse().ok()).collect();
    let all = times.iter().sum();
    let idle: u64 = times.iter().skip(3).take(2).sum();
    (all - idle, all)
}

fn memory(info: &str) -> (u64, u64) {
    let mb = |name| field(info, name) / 1024;
    let total = mb("MemTotal:");
    (total.saturating_sub(mb("MemAvailable:")), total)
}

fn field(text: &str, name: &str) -> u64 {
    let line = text.lines().find_map(|l| l.strip_prefix(name));
    line.and_then(|l| l.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}

fn agents() -> (u64, u64) {
    let uid = rustix::process::getuid().as_raw();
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
        assert_eq!(memory(info), (6000, 8000));
        assert_eq!(field("anon 5\nanon_thp 9\n", "anon "), 5);
    }

    #[test]
    fn the_first_reading_has_nothing_to_compare_with() {
        let mut meter = Meter::default();
        let first = meter.read();
        assert_eq!((first.cpu, first.agents_cpu), (None, None));
        assert!(first.total_mb > first.used_mb && first.used_mb > 0);
        assert_eq!(share(30, 10, 40.), Some(0.5));
        assert_eq!(share(5, 10, 40.), Some(0.), "un agente que se ha ido no resta");
        assert_eq!(share(9, 0, 0.), None);
    }
}
