use std::{
    fs::Metadata,
    io,
    os::unix::{
        fs::{PermissionsExt, symlink},
        process::CommandExt,
    },
    path::Path,
    process::Command,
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
