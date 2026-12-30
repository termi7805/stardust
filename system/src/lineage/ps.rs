use std::{
    collections::HashMap,
    process::{Command, Stdio},
};

use stardust_core::watch::Process;

use super::Ancestor;

const DATE_WORDS: usize = 5;

pub fn reader() -> impl Fn(u32) -> Option<Ancestor> {
    let names: HashMap<u32, String> = read("pid=,ucomm=")
        .lines()
        .filter_map(|line| {
            let (pid, name) = line.trim_start().split_once(' ')?;
            Some((pid.parse().ok()?, name.trim().to_owned()))
        })
        .collect();
    let all: HashMap<_, _> = read("pid=,ppid=,stat=,lstart=,args=")
        .lines()
        .filter_map(parse)
        .map(|(mut ancestor, _)| {
            let pid = ancestor.process.pid;
            ancestor.name = names.get(&pid).cloned().unwrap_or_default();
            (pid, ancestor)
        })
        .collect();
    move |pid| all.get(&pid).cloned()
}

pub fn alive(processes: &[Process]) -> Vec<bool> {
    if processes.is_empty() {
        return vec![];
    }
    let text = read("pid=,ppid=,stat=,lstart=,args=");
    let all: Vec<_> = text.lines().filter_map(parse).filter(|(_, alive)| *alive).collect();
    let here = |process: &Process| all.iter().any(|(found, _)| found.process == *process);
    processes.iter().map(|process| all.is_empty() || here(process)).collect()
}

fn read(fields: &str) -> String {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-axww", "-o", fields]).env("LC_ALL", "C").stdin(Stdio::null());
    let read = ps.stderr(Stdio::null()).output();
    read.map(|read| String::from_utf8_lossy(&read.stdout).into_owned()).unwrap_or_default()
}

fn parse(line: &str) -> Option<(Ancestor, bool)> {
    let mut words = line.split_whitespace();
    let (pid, parent) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    let alive = !words.next()?.starts_with('Z');
    let born: Vec<_> = words.by_ref().take(DATE_WORDS).collect();
    let args = words.map(Into::into).collect();
    let process = Process { pid, born: born.join(" ") };
    Some((Ancestor { process, parent, name: String::new(), args: Some(args) }, alive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_has_a_date_and_the_arguments() {
        let line = "  620   501 S+   Wed Dec 30 18:02:15 2026     /bin/bash ./factory.sh -x";
        let (read, alive) = parse(line).unwrap();
        assert_eq!((read.process.pid, read.parent, alive), (620, 501, true));
        assert_eq!(read.process.born, "Wed Dec 30 18:02:15 2026");
        assert_eq!(read.args.unwrap(), ["/bin/bash", "./factory.sh", "-x"]);
        assert!(!parse("9 1 Z Wed Dec 30 18:02:15 2026").unwrap().1);
        assert!(parse("PID PPID STAT").is_none());
    }

    #[test]
    fn this_program_is_found_with_its_name() {
        let me = reader()(std::process::id()).unwrap();
        assert!(!me.name.is_empty() && !me.args.unwrap().is_empty());
        assert_eq!(alive(&[me.process]), [true]);
    }
}
