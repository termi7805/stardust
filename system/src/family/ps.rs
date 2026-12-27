use std::process::{Command, Stdio};

use super::Process;

const FIELDS: &str = "pid=,ppid=,pgid=,tpgid=,tty=,stat=,ucomm=";

pub fn all() -> Vec<Process> {
    let read = Command::new("/bin/ps").args(["-axo", FIELDS]).stdin(Stdio::null()).output();
    let text = read.map(|read| read.stdout).unwrap_or_default();
    String::from_utf8_lossy(&text).lines().filter_map(parse).collect()
}

fn parse(line: &str) -> Option<Process> {
    let mut rest = line;
    let mut field = || {
        let (field, after) = rest.trim_start().split_once(' ')?;
        rest = after;
        Some(field)
    };
    let (pid, parent, group) = (field()?, field()?, field()?);
    let (foreground, place, state) = (field()?, field()?, field()?);
    Some(Process {
        pid: pid.parse().ok()?,
        parent: parent.parse().ok()?,
        group: group.parse().ok()?,
        place: if place.starts_with('?') { String::new() } else { place.into() },
        foreground: group == foreground,
        alive: !state.starts_with('Z'),
        name: rest.trim().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_is_a_process() {
        let read = parse("  501     1   501   620 ttys003  Ss   -zsh ").unwrap();
        assert_eq!((read.pid, read.parent, read.place.as_str()), (501, 1, "ttys003"));
        assert_eq!((read.foreground, read.alive, read.name.as_str()), (false, true, "-zsh"));
        let read = parse("620 501 620 620 ttys003 S+ Mi programa").unwrap();
        assert!(read.foreground && read.name == "Mi programa");
        assert_eq!(parse("9 1 9 0 ?? Z x").map(|p| (p.place, p.alive)), Some(("".into(), false)));
        assert_eq!(parse("PID PPID"), None);
    }

    #[test]
    fn this_program_is_in_the_list() {
        let me = std::process::id();
        assert!(all().iter().any(|process| process.pid == me && process.alive));
    }
}
