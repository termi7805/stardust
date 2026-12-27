use std::{thread, time::Duration};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

use super::{Family, kind};

const STEP: Duration = Duration::from_millis(20);
const POLITE: usize = 40;
const FIRM: usize = 100;

pub fn end(family: &Family) {
    let mut known: Vec<u32> = vec![];
    for turn in 0..POLITE + FIRM {
        let all = kind::all();
        let root = all.iter().find(|p| p.pid == family.root && p.alive);
        let root = root.filter(|p| family.place.is_empty() || p.place == family.place);
        for process in family.within(&all).chain(root) {
            if !known.contains(&process.pid) {
                known.push(process.pid);
            }
        }
        let alive = |pid: &&u32| all.iter().any(|p| p.pid == **pid && p.alive);
        let left: Vec<_> = known.iter().filter(alive).copied().collect();
        if left.is_empty() {
            return;
        }
        match turn {
            0 => {
                signal(&left, Signal::SIGHUP);
                signal(&left, Signal::SIGCONT);
            }
            POLITE.. => signal(&left, Signal::SIGKILL),
            _ => {}
        }
        thread::sleep(STEP);
    }
}

fn signal(pids: &[u32], signal: Signal) {
    for pid in pids {
        let _ = kill(Pid::from_raw(*pid as i32), signal);
    }
}
