use super::Id;

#[derive(Clone, Copy, Debug)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub group: u32,
}

pub fn below(service: u32, all: &[Process], known: &[u32]) -> Vec<Process> {
    let own = all.iter().find(|p| p.pid == service).map_or(0, |p| p.group);
    let mut left: Vec<_> = all.iter().filter(|p| p.pid > 1 && p.pid != service).collect();
    let mut found: Vec<Process> = vec![];
    loop {
        let before = found.len();
        left.retain(|p| {
            let here = p.parent == service
                || known.contains(&p.pid)
                || found.iter().any(|f| p.parent == f.pid || p.group != own && p.group == f.group);
            if here {
                found.push(**p);
            }
            !here
        });
        if found.len() == before {
            return found;
        }
    }
}

pub fn same(known: &[Id], born: impl Fn(u32) -> Option<u64>) -> Vec<u32> {
    known.iter().filter(|(pid, at)| born(*pid) == Some(*at)).map(|(pid, _)| *pid).collect()
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
        thread::sleep,
        time::{Duration, Instant},
    };

    use nix::{
        sys::signal::{Signal, killpg},
        unistd::Pid,
    };

    use super::*;
    use crate::meter::Meter;

    fn pids(all: &[(u32, u32, u32)], known: &[u32]) -> Vec<u32> {
        let all: Vec<_> =
            all.iter().map(|&(pid, parent, group)| Process { pid, parent, group }).collect();
        let mut found: Vec<_> = below(10, &all, known).iter().map(|p| p.pid).collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn the_agents_are_what_the_service_started_and_not_the_others() {
        let all = [
            (1, 0, 1),
            (10, 1, 9),
            (9, 1, 9),
            (22, 21, 22),
            (21, 20, 20),
            (20, 10, 20),
            (30, 1, 30),
            (31, 30, 30),
        ];
        assert_eq!(pids(&all, &[]), [20, 21, 22]);
    }

    #[test]
    fn what_lost_its_parent_is_still_of_the_agent() {
        let all = [(1, 0, 1), (10, 1, 10), (20, 10, 20), (23, 1, 20), (24, 23, 24), (40, 1, 40)];
        assert_eq!(pids(&all, &[]), [20, 23, 24]);
        assert_eq!(pids(&all, &[40]), [20, 23, 24, 40]);
        assert_eq!(same(&[(40, 1), (41, 1)], |pid| Some(u64::from(pid - 39))), [40]);
    }

    #[test]
    fn what_a_process_and_its_children_spend_is_what_the_system_says() {
        let mut sh = Command::new("/bin/sh");
        sh.args(["-c", "(while :; do :; done) & wait"]).stdin(Stdio::null()).process_group(0);
        let (start, mut sh) = (Instant::now(), sh.spawn().unwrap());
        let read = |meter: &mut Meter| meter.read(Some(sh.id())).unwrap().agents.unwrap();
        let mut meter = Meter::default();
        sleep(Duration::from_secs(1));
        let first = read(&mut meter);
        sleep(Duration::from_secs(2));
        let most = start.elapsed().as_micros() as u64 + 200_000;
        let second = read(&mut meter);
        killpg(Pid::from_raw(sh.id() as i32), Signal::SIGKILL).unwrap();
        let limit = Instant::now() + Duration::from_secs(20);
        let mut last = read(&mut meter);
        while last.mb > 0 && Instant::now() < limit {
            last = read(&mut meter);
        }
        sh.wait().unwrap();
        assert_eq!(first.us, 0, "lo de antes de mirar no cuenta");
        assert!((200_000..most).contains(&second.us), "{second:?} de {most}");
        assert!(last.us >= second.us && last.mb == 0, "{second:?} {last:?}");
    }
}
