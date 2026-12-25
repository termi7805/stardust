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
};

use nix::{
    fcntl::{FcntlArg, OFlag, fcntl},
    sys::signal::{Signal, killpg},
    unistd::{Pid, close},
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

pub fn own_group(command: &mut Command) {
    command.process_group(0);
}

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
