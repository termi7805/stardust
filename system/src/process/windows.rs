use std::{
    fs::Metadata,
    io,
    os::windows::{io::AsHandle, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const DETACHED_PROCESS: u32 = 0x8;
const NEW_PROCESS_GROUP: u32 = 0x200;
const NO_WINDOW: u32 = 0x0800_0000;
const KEPT: [&str; 17] = [
    "APPDATA",
    "COMSPEC",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "PATH",
    "PATHEXT",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "SSH_AUTH_SOCK",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

pub const LINKS: bool = false;

pub fn inherits(name: &str) -> bool {
    KEPT.iter().any(|kept| kept.eq_ignore_ascii_case(name))
}

pub fn detach(command: &mut Command) {
    command.creation_flags(DETACHED_PROCESS | NEW_PROCESS_GROUP);
}

pub fn is_program(meta: &Metadata) -> bool {
    meta.is_file()
}

pub fn link(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn hide(command: &mut Command) {
    command.creation_flags(NO_WINDOW);
}

pub fn own_group(command: &mut Command) {
    command.creation_flags(NEW_PROCESS_GROUP | NO_WINDOW);
}

pub fn restrain(_: u32, _: u64, _: Duration) {}

pub struct Group(Option<u32>);

impl Group {
    pub fn of(leader: Option<u32>) -> Self {
        Self(leader)
    }

    pub fn ended(mut self) {
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            let mut kill = super::quiet("taskkill");
            kill.args(["/T", "/F", "/PID", &leader.to_string()]);
            let _ = kill.stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

pub fn unblock(_: &impl AsHandle) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn close_inherited() -> io::Result<()> {
    Ok(())
}

pub fn adopt_orphans() {}

#[cfg(feature = "tokio")]
mod waiting {
    use std::{fs, io, os::windows::io::OwnedHandle};

    use tokio::{fs::File, signal::windows};

    pub type Pipe = File;

    pub fn pipe(reader: io::PipeReader) -> io::Result<Pipe> {
        Ok(File::from_std(fs::File::from(OwnedHandle::from(reader))))
    }

    pub fn told_to_stop() -> io::Result<impl Future<Output = ()>> {
        let (mut key, mut closed, mut off) =
            (windows::ctrl_c()?, windows::ctrl_close()?, windows::ctrl_shutdown()?);
        Ok(async move {
            tokio::select! { _ = key.recv() => {}, _ = closed.recv() => {}, _ = off.recv() => {} }
        })
    }
}

#[cfg(feature = "tokio")]
pub use waiting::{Pipe, pipe, told_to_stop};
