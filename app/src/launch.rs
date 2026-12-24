use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io,
    os::unix::{
        fs::{FileExt, PermissionsExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use rustix::fs::{MemfdFlags, memfd_create};
use stardust_texts::{lang, t};

use crate::text::{Live, live};

const ENVIRONMENT: [&str; 6] =
    ["HOME", "PATH", "USER", "LANG", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK"];

#[derive(Default)]
pub struct Launcher {
    child: Option<(Child, File)>,
}

impl Launcher {
    pub fn launch(&mut self) -> Result<(), Live> {
        if let Some((child, errors)) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(status)) if status.success() => self.child = None,
                Ok(Some(status)) => {
                    let reason = first_line(errors);
                    self.child = None;
                    return Err(live!(launch.closed_early, status = status, reason = reason));
                }
                Err(e) => return Err(live!(launch.cannot_watch, error = e)),
            }
        }
        let path = daemon_path()?;
        let cannot = |e: io::Error| {
            let path = path.clone();
            live!(launch.cannot_start, path = path.display(), error = e)
        };
        let errors = File::from(
            memfd_create("stardustd-stderr", MemfdFlags::CLOEXEC).map_err(|e| cannot(e.into()))?,
        );
        let child = detached(&path)
            .env("STARDUST_LANG", lang().code())
            .stdout(Stdio::null())
            .stderr(errors.try_clone().map_err(cannot)?)
            .spawn()
            .map_err(cannot)?;
        self.child = Some((child, errors));
        Ok(())
    }
}

fn first_line(errors: &File) -> String {
    let mut buffer = [0; 1024];
    let read = errors.read_at(&mut buffer, 0).unwrap_or(0);
    let text = String::from_utf8_lossy(&buffer[..read]);
    text.lines().next().unwrap_or(t!(launch.no_details)).to_owned()
}

fn detached(path: &Path) -> Command {
    close_fds::set_fds_cloexec_threadsafe(3, &[]);
    let kept = env::vars_os().filter(|(name, _)| {
        name.to_str().is_some_and(|n| ENVIRONMENT.contains(&n) || n.starts_with("XDG_"))
    });
    let mut command = Command::new(path);
    command
        .env_clear()
        .envs(kept)
        .current_dir("/")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

pub fn account(order: &'static str, tool: &'static str) -> Result<(), Live> {
    const SCRIPT: &str = r#"STARDUST_LANG=$3 "$0" "$1" "$2"; printf '\n%s' "$4"; read -r _"#;
    let stardust = beside("stardust")?;
    for (terminal, run) in [
        ("x-terminal-emulator", "-e"),
        ("konsole", "-e"),
        ("gnome-terminal", "--"),
        ("kgx", "--"),
        ("foot", "--"),
        ("alacritty", "-e"),
        ("kitty", "--"),
        ("xterm", "-e"),
    ] {
        let mut command = Command::new(terminal);
        command.args([run, "/bin/sh", "-c", SCRIPT]).arg(&stardust);
        command.args([order, tool, lang().code(), t!(launch.press_enter)]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        if let Ok(mut child) = command.spawn() {
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
    }
    Err(live!(launch.no_terminal))
}

pub fn on_path() -> bool {
    env::var_os("PATH").is_some_and(|dirs| found("stardust", &dirs))
}

fn found(name: &str, dirs: &OsStr) -> bool {
    env::split_paths(dirs).any(|dir| {
        let file = dir.join(name).metadata();
        file.is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

pub fn add_to_path() -> Result<(), Live> {
    let cannot = |e: io::Error| live!(launch.cannot_link, error = e);
    let stardust = beside("stardust")?;
    let bin = env::home_dir().ok_or_else(|| cannot(io::ErrorKind::NotFound.into()))?;
    let bin = bin.join(".local/bin");
    fs::create_dir_all(&bin).map_err(cannot)?;
    symlink(stardust, bin.join("stardust")).map_err(cannot)?;
    if on_path() { Ok(()) } else { Err(live!(launch.linked_outside)) }
}

fn daemon_path() -> Result<PathBuf, Live> {
    beside("stardustd")
}

fn beside(name: &str) -> Result<PathBuf, Live> {
    let exe = env::current_exe().map_err(|e| live!(launch.no_executable, error = e))?;
    let path = exe.with_file_name(name);
    if path.is_file() { Ok(path) } else { Err(live!(launch.missing, path = path.display())) }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn only_a_runnable_program_counts_as_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = env::join_paths([Path::new("/no-existe"), dir.path()]).unwrap();
        let program = dir.path().join("programa");
        assert!(!found("stardust", &dirs));
        fs::write(&program, "").unwrap();
        symlink(&program, dir.path().join("stardust")).unwrap();
        assert!(!found("stardust", &dirs));
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(found("stardust", &dirs));
        fs::remove_file(&program).unwrap();
        assert!(!found("stardust", &dirs));
    }

    #[test]
    fn the_daemon_inherits_neither_files_nor_secrets() {
        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        let pipe = format!("/proc/self/fd/{}", reader.as_raw_fd());
        let pipe = std::fs::read_link(pipe).unwrap().display().to_string();
        let script = "readlink /proc/$$/fd/*; echo ---; env";
        let output = detached(Path::new("/bin/sh")).args(["-c", script]).output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let (files, vars) = output.split_once("---\n").unwrap();
        assert!(files.contains("/dev/null") && !files.contains(&pipe), "{files}");
        assert!(env::vars().any(|(name, _)| name.starts_with("CARGO")));
        for name in vars.lines().filter_map(|l| Some(l.split_once('=')?.0)) {
            let own = ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name);
            assert!(own || ENVIRONMENT.contains(&name) || name.starts_with("XDG_"), "{name}");
        }
    }
}
