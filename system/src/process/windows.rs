use std::{fs::Metadata, io, os::windows::process::CommandExt, path::Path, process::Command};

const DETACHED_PROCESS: u32 = 0x8;
const NEW_PROCESS_GROUP: u32 = 0x200;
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
