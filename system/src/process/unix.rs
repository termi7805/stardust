use std::{
    fs::{self, Metadata},
    io,
    os::{
        fd::AsFd,
        unix::{
            fs::{PermissionsExt, symlink},
            process::CommandExt,
        },
    },
    path::Path,
    process::Command,
    time::Duration,
};

use nix::{
    fcntl::{FcntlArg, OFlag, fcntl},
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, close, geteuid},
};

const KEPT: [&str; 6] =
    ["HOME", "PATH", "USER", "LANG", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK"];

pub const LINKS: bool = true;

pub fn inherits(name: &str) -> bool {
    KEPT.contains(&name) || name.starts_with("XDG_")
}

pub fn detach(command: &mut Command) {
    close_fds::set_fds_cloexec_threadsafe(3, &[]);
    command.process_group(0);
}

pub fn is_program(meta: &Metadata) -> bool {
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

pub fn link(program: &Path, place: &Path) -> io::Result<()> {
    symlink(program, place)
}

pub fn hide(_: &mut Command) {}

pub fn own_group(command: &mut Command) {
    command.process_group(0);
}

#[cfg(target_os = "linux")]
pub fn restrain(pid: u32, memory: u64, cpu: Duration) {
    use rustix::process::{Pid, Resource, Rlimit, prlimit, setpriority_process};
    const PATIENCE: i32 = 10;
    let Some(pid) = Pid::from_raw(pid as i32) else { return };
    let _ = setpriority_process(Some(pid), PATIENCE);
    let limits =
        [(Resource::Data, memory), (Resource::Cpu, cpu.as_secs().max(1)), (Resource::Core, 0)];
    for (resource, most) in limits {
        let _ = prlimit(Some(pid), resource, Rlimit { current: Some(most), maximum: Some(most) });
    }
}

#[cfg(not(target_os = "linux"))]
pub fn restrain(_: u32, _: u64, _: Duration) {}

pub struct Group(Option<Pid>);

impl Group {
    pub fn of(leader: Option<u32>) -> Self {
        Self(leader.map(|pid| Pid::from_raw(pid as i32)))
    }

    pub fn ended(mut self) {
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            let _ = killpg(leader, Signal::SIGKILL);
        }
    }
}

pub fn unblock(stream: &impl AsFd) -> io::Result<()> {
    let flags = OFlag::from_bits_retain(fcntl(stream, FcntlArg::F_GETFL)?);
    fcntl(stream, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

pub fn close_inherited() -> io::Result<()> {
    let folder = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };
    let open: Vec<i32> = fs::read_dir(folder)?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in open {
        let _ = close(fd);
    }
    Ok(())
}

pub fn adopt_orphans() {
    #[cfg(target_os = "linux")]
    let _ = rustix::process::set_child_subreaper(Some(rustix::process::getpid()));
}

pub fn current_uid() -> u32 {
    geteuid().as_raw()
}

pub fn is_alive(pid: i32) -> bool {
    pid > 0 && kill(Pid::from_raw(pid), None).is_ok()
}

pub fn terminate_group_and_pids(leader: Option<i32>, extra_pids: &[i32]) {
    let mut targets: Vec<i32> = extra_pids.iter().copied().filter(|&p| p > 0).collect();
    if let Some(p) = leader
        && p > 0
    {
        let _ = killpg(Pid::from_raw(p), Signal::SIGTERM);
        if !targets.contains(&p) {
            targets.push(p);
        }
    }
    for &p in &targets {
        let _ = kill(Pid::from_raw(p), Signal::SIGTERM);
    }
    if targets.iter().any(|&p| is_alive(p)) {
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(50));
            if !targets.iter().any(|&p| is_alive(p)) {
                break;
            }
        }
    }
    if let Some(p) = leader
        && p > 0
    {
        let _ = killpg(Pid::from_raw(p), Signal::SIGKILL);
    }
    for &p in &targets {
        let _ = kill(Pid::from_raw(p), Signal::SIGKILL);
    }
}

#[cfg(feature = "tokio")]
mod waiting {
    use std::{io, os::fd::OwnedFd};

    use tokio::{
        net::unix::pipe,
        signal::unix::{SignalKind, signal},
    };

    pub type Pipe = pipe::Receiver;

    pub fn pipe(reader: io::PipeReader) -> io::Result<Pipe> {
        Pipe::from_owned_fd(OwnedFd::from(reader))
    }

    pub fn told_to_stop() -> io::Result<impl Future<Output = ()>> {
        let (mut term, mut int) =
            (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
        Ok(async move {
            tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        })
    }
}

#[cfg(feature = "tokio")]
pub use waiting::{Pipe, pipe, told_to_stop};
