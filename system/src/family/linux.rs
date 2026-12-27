use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};

use super::Process;
pub use super::unix::end;

pub fn place(root: u32) -> String {
    root.to_string()
}

pub fn all() -> Vec<Process> {
    let entries = fs::read_dir("/proc").into_iter().flatten();
    let read = |pid: u32| {
        let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
        parse(pid, &String::from_utf8_lossy(&stat))
    };
    entries.filter_map(|entry| read(entry.ok()?.file_name().to_str()?.parse().ok()?)).collect()
}

pub fn talks(root: u32) -> impl Fn(u32) -> Option<bool> {
    let open = fs::read_dir(format!("/proc/{root}/fd")).into_iter().flatten();
    let held: Vec<_> = open.filter_map(|entry| pipe(&entry.ok()?.path())).collect();
    move |pid| {
        let mut ends = (0..=1).filter_map(|n| pipe(format!("/proc/{pid}/fd/{n}").as_ref()));
        Some(ends.any(|end| held.contains(&end)))
    }
}

fn pipe(path: &Path) -> Option<(u64, u64)> {
    let file = fs::metadata(path).ok().filter(|file| file.file_type().is_fifo())?;
    Some((file.dev(), file.ino()))
}

fn parse(pid: u32, stat: &str) -> Option<Process> {
    let (start, rest) = stat.rsplit_once(") ")?;
    let name = start.split_once('(')?.1.to_owned();
    let fields: Vec<_> = rest.split(' ').collect();
    let &[state, parent, group, session, _, foreground, ..] = &fields[..] else { return None };
    Some(Process {
        pid,
        parent: parent.parse().ok()?,
        group: group.parse().ok()?,
        place: session.into(),
        foreground: group == foreground,
        alive: !matches!(state, "Z" | "X"),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_can_carry_anything() {
        let read = parse(7, "7 (a) b (c)) S 5 7 5 34816 7 4194304 1 2").unwrap();
        assert_eq!((read.name.as_str(), read.parent, read.place.as_str()), ("a) b (c)", 5, "5"));
        assert!(read.foreground && read.alive);
        assert!(!parse(7, "7 (x) Z 5 7 5 0 -1 0").unwrap().alive);
        assert_eq!(parse(7, "nada"), None);
    }
}
