#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::OFlags,
    process::{Pid, Signal, ioctl_tiocsctty, kill_process, setsid},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    termios::{LocalModes, OptionalActions, Winsize, tcgetattr, tcsetattr, tcsetwinsize},
};

use crate::family::Family;

const SIZE: Winsize = Winsize { ws_row: 50, ws_col: 4000, ws_xpixel: 0, ws_ypixel: 0 };

#[cfg(target_os = "linux")]
const FLAGS: OpenptFlags = OpenptFlags::RDWR.union(OpenptFlags::NOCTTY).union(OpenptFlags::CLOEXEC);
#[cfg(not(target_os = "linux"))]
const FLAGS: OpenptFlags = OpenptFlags::RDWR.union(OpenptFlags::NOCTTY);

pub type Keyboard = File;

pub struct Terminal {
    main: File,
    child: Child,
    family: Family,
}

impl Terminal {
    pub fn start(
        program: &Path,
        args: &[&str],
        place: &str,
        variables: &[(&str, &OsStr)],
    ) -> io::Result<Self> {
        let main = openpt(FLAGS)?;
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
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(variables.iter().copied())
            .env(place, path)
            .env("TERM", "xterm-256color")
            .current_dir("/")
            .stdin(Stdio::from(terminal.try_clone()?))
            .stdout(Stdio::from(terminal.try_clone()?))
            .stderr(Stdio::from(terminal));
        let own_terminal = || {
            setsid()?;
            Ok(ioctl_tiocsctty(rustix::stdio::stdin())?)
        };
        let child = unsafe { command.pre_exec(own_terminal) }.spawn()?;
        let family = Family::of(child.id());
        Ok(Self { main: File::from(main), child, family })
    }

    pub fn keyboard(&self) -> io::Result<Keyboard> {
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
        self.family.members().into_iter().for_each(end);
        Some(status.success())
    }

    pub fn kill(mut self) {
        kill(&mut self.child, &self.family);
    }
}

fn kill(child: &mut Child, family: &Family) {
    if let Some(pid) = Pid::from_raw(child.id() as i32) {
        let _ = kill_process(pid, Signal::STOP);
    }
    for _ in 0..100 {
        let left = family.members();
        if left.is_empty() {
            break;
        }
        left.into_iter().for_each(end);
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn end(pid: u32) {
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = kill_process(pid, Signal::KILL);
    }
}
