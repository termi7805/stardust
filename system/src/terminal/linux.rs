use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::OFlags,
    process::{Pid, Signal, kill_process},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    termios::{LocalModes, OptionalActions, Winsize, tcgetattr, tcsetattr, tcsetwinsize},
};

const SIZE: Winsize = Winsize { ws_row: 50, ws_col: 4000, ws_xpixel: 0, ws_ypixel: 0 };

pub struct Terminal {
    main: File,
    child: Child,
}

impl Terminal {
    pub fn start(
        program: &Path,
        args: &[&str],
        place: &str,
        variables: &[(&str, &OsStr)],
    ) -> io::Result<Self> {
        let main = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&main)?;
        unlockpt(&main)?;
        let name = ptsname(&main, vec![])?;
        let path = OsStr::from_bytes(name.as_bytes());
        let flags = OFlags::NOCTTY.bits() as i32;
        let terminal = File::options().read(true).write(true).custom_flags(flags).open(path)?;
        let mut modes = tcgetattr(&terminal)?;
        modes.local_modes.remove(LocalModes::ECHO);
        tcsetattr(&terminal, OptionalActions::Now, &modes)?;
        tcsetwinsize(&terminal, SIZE)?;
        close_fds::set_fds_cloexec_threadsafe(3, &[]);
        let child = Command::new("setsid")
            .arg("--ctty")
            .arg(program)
            .args(args)
            .envs(variables.iter().copied())
            .env(place, path)
            .env("TERM", "xterm-256color")
            .current_dir("/")
            .stdin(Stdio::from(terminal.try_clone()?))
            .stdout(Stdio::from(terminal.try_clone()?))
            .stderr(Stdio::from(terminal))
            .spawn()?;
        Ok(Self { main: File::from(main), child })
    }

    pub fn keyboard(&self) -> io::Result<File> {
        self.main.try_clone()
    }

    pub fn read(&mut self, buffer: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        let wait = Timespec { tv_sec: 0, tv_nsec: wait.subsec_nanos().into() };
        let ready = poll(&mut [PollFd::new(&self.main, PollFlags::IN)], Some(&wait));
        match ready.is_ok_and(|n| n > 0) {
            true => self.main.read(buffer).map(Some),
            false => Ok(None),
        }
    }

    pub fn ended(&mut self) -> Option<bool> {
        let status = self.child.try_wait().ok()??;
        family(self.child.id() as i32).into_iter().for_each(end);
        Some(status.success())
    }

    pub fn kill(mut self) {
        kill(&mut self.child);
    }
}

fn kill(child: &mut Child) {
    let root = child.id() as i32;
    if let Some(pid) = Pid::from_raw(root) {
        let _ = kill_process(pid, Signal::STOP);
    }
    for _ in 0..100 {
        let family = family(root);
        if family.is_empty() {
            break;
        }
        family.into_iter().for_each(end);
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn end(pid: i32) {
    if let Some(pid) = Pid::from_raw(pid) {
        let _ = kill_process(pid, Signal::KILL);
    }
}

fn family(root: i32) -> Vec<i32> {
    let all: Vec<_> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let pid: i32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            let mut fields = stat.rsplit_once(") ")?.1.split(' ');
            let alive = !matches!(fields.next()?, "Z" | "X");
            let parent: i32 = fields.next()?.parse().ok()?;
            let session: i32 = fields.nth(1)?.parse().ok()?;
            Some((pid, parent, session, alive))
        })
        .collect();
    let mut found = vec![root];
    let mut next = 0;
    while next < found.len() {
        for (pid, parent, session, _) in &all {
            if (*parent == found[next] || *session == root) && !found.contains(pid) {
                found.push(*pid);
            }
        }
        next += 1;
    }
    let alive = |pid: &i32| all.iter().any(|(p, .., alive)| p == pid && *alive);
    found.into_iter().skip(1).filter(alive).collect()
}
