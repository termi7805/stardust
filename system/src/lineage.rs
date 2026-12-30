use stardust_core::watch::Process;

#[cfg_attr(target_os = "linux", path = "lineage/linux.rs")]
#[cfg_attr(target_os = "macos", path = "lineage/macos.rs")]
#[cfg_attr(windows, path = "lineage/windows.rs")]
mod kind;
#[cfg(any(target_os = "macos", all(test, unix)))]
#[path = "lineage/ps.rs"]
mod ps;

const DEEPEST: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ancestor {
    pub process: Process,
    pub parent: u32,
    pub name: String,
    pub args: Option<Vec<String>>,
}

pub fn ancestry(pid: u32) -> Vec<Ancestor> {
    let read = kind::reader();
    let mut found: Vec<Ancestor> = vec![];
    let mut next = pid;
    while found.len() < DEEPEST && next != 0 && !found.iter().any(|a| a.process.pid == next) {
        let Some(ancestor) = read(next) else { break };
        next = ancestor.parent;
        found.push(ancestor);
    }
    found
}

pub fn alive(processes: &[Process]) -> Vec<bool> {
    kind::alive(processes)
}

pub fn parent() -> u32 {
    kind::parent()
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn this_test_descends_from_whoever_ran_it() {
        let me = std::process::id();
        let line = ancestry(me);
        assert_eq!(line[0].process.pid, me);
        assert!(line.len() > 1 && line[0].parent == line[1].process.pid);
        assert_eq!(parent(), line[1].process.pid);
        #[cfg(unix)]
        assert!(!line[0].args.as_ref().unwrap().is_empty());
    }

    #[test]
    fn a_process_is_alive_until_it_ends_and_its_number_is_not_enough() {
        let mut child = Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process = ancestry(child.id()).remove(0).process;
        let other = Process { born: "otro".into(), ..process.clone() };
        assert_eq!(alive(&[process.clone(), other]), [true, false]);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(alive(&[process]), [false]);
        assert!(alive(&[]).is_empty());
    }
}
