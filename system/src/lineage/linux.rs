use std::{fs, path::PathBuf};

use stardust_core::watch::Process;

use super::Ancestor;

const LONGEST: usize = 64;

pub fn parent() -> u32 {
    std::os::unix::process::parent_id()
}

pub fn reader() -> impl Fn(u32) -> Option<Ancestor> {
    |pid| {
        let (parent, thread, born, _) = stat(pid)?;
        let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args = line.split(|byte| *byte == 0).take(LONGEST);
        let mut args: Vec<_> = args.map(|arg| String::from_utf8_lossy(arg).into_owned()).collect();
        while args.last().is_some_and(String::is_empty) {
            args.pop();
        }
        let name = named(&args, &thread);
        Some(Ancestor { process: Process { pid, born }, parent, name, args: Some(args) })
    }
}

pub fn pids() -> Vec<u32> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    let all = all.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    all.filter(|pid| stat(*pid).is_some_and(|(.., alive)| alive)).collect()
}

pub fn folders(pids: &[u32]) -> Vec<Option<PathBuf>> {
    pids.iter().map(|pid| fs::read_link(format!("/proc/{pid}/cwd")).ok()).collect()
}

pub fn alive(processes: &[Process]) -> Vec<bool> {
    let here = |process: &Process| {
        stat(process.pid).is_some_and(|(.., born, alive)| alive && born == process.born)
    };
    processes.iter().map(here).collect()
}

fn named(args: &[String], thread: &str) -> String {
    let first = args.first().map_or(thread, String::as_str);
    let word = first.split_whitespace().next().unwrap_or(thread);
    let path = if args.len() > 1 { first } else { word };
    let name = path.rsplit('/').next().unwrap_or(path);
    name.trim_start_matches('-').trim_end_matches(':').to_owned()
}

fn stat(pid: u32) -> Option<(u32, String, String, bool)> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse(&String::from_utf8_lossy(&stat))
}

fn parse(stat: &str) -> Option<(u32, String, String, bool)> {
    let (start, rest) = stat.rsplit_once(") ")?;
    let name = start.split_once('(')?.1.to_owned();
    let fields: Vec<_> = rest.split(' ').collect();
    let alive = !matches!(*fields.first()?, "Z" | "X");
    Some((fields.get(1)?.parse().ok()?, name, (*fields.get(19)?).to_owned(), alive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_does_not_give_away_what_was_asked() {
        let name = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            named(&args, "MainThread")
        };
        assert_eq!(name(&["/usr/bin/node", "x.js"]), "node");
        assert_eq!(name(&["/opt/My App/app", "-x"]), "app");
        assert_eq!(name(&["npm exec x -- write /a/secret"]), "npm");
        assert_eq!(name(&["tmux: server"]), "tmux");
        assert_eq!((name(&["-zsh"]), name(&[])), ("zsh".into(), "MainThread".into()));
    }

    #[test]
    fn the_time_it_was_born_is_read_after_any_name() {
        let stat = "7 (a) b (c)) S 5 7 5 0 -1 4 1 2 3 4 5 6 7 8 20 0 1 0 98765 1 2";
        assert_eq!(parse(stat), Some((5, "a) b (c)".into(), "98765".into(), true)));
        assert_eq!(parse("7 (x) S"), None);
    }
}
