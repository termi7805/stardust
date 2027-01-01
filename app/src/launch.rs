use std::{
    env::{self, consts::EXE_EXTENSION},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use stardust_system::process::{detach, inherits, is_program, link};
use stardust_texts::{lang, t};

use crate::text::{Live, live};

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
        let errors = tempfile::tempfile().map_err(cannot)?;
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

fn first_line(errors: &mut File) -> String {
    let mut buffer = [0; 1024];
    let read = errors.rewind().and_then(|()| errors.read(&mut buffer)).unwrap_or(0);
    let text = String::from_utf8_lossy(&buffer[..read]);
    text.lines().next().unwrap_or(t!(launch.no_details)).to_owned()
}

fn detached(path: &Path) -> Command {
    let kept = env::vars_os().filter(|(name, _)| name.to_str().is_some_and(inherits));
    let mut command = Command::new(path);
    command.env_clear().envs(kept).current_dir("/").stdin(Stdio::null()).stderr(Stdio::null());
    detach(&mut command);
    command
}

#[cfg(target_os = "macos")]
pub fn login_in_terminal(tool: &str) -> Result<(), Live> {
    let stardust = beside("stardust")?;
    let cannot = |_: io::Error| live!(launch.no_terminal);
    let folder = tempfile::Builder::new().prefix("stardust-").tempdir().map_err(cannot)?;
    let file = command_file(folder.path(), &stardust, tool).map_err(cannot)?;
    let mut command = Command::new("/usr/bin/open");
    command.args(["-a", "Terminal"]).arg(file);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    detach(&mut command);
    let mut child = command.spawn().map_err(cannot)?;
    let folder = folder.keep();
    std::thread::spawn(move || {
        if !child.wait().is_ok_and(|status| status.success()) {
            let _ = fs::remove_dir_all(folder);
        }
    });
    Ok(())
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn command_file(folder: &Path, stardust: &Path, tool: &str) -> io::Result<PathBuf> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let path = |path: &Path| path.to_str().map(quoted).ok_or(io::ErrorKind::InvalidFilename);
    let script = format!(
        "#!/bin/sh\n/bin/rm -rf -- {}\nSTARDUST_LANG={} {} login {}\nprintf '\\n%s' {}\nread -r _\n",
        path(folder)?,
        quoted(lang().code()),
        path(stardust)?,
        quoted(tool),
        quoted(t!(launch.press_enter)),
    );
    let file = folder.join("Stardust.command");
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o700).open(&file)?.write_all(script.as_bytes())?;
    Ok(file)
}

#[cfg(windows)]
pub fn login_in_terminal(tool: &str) -> Result<(), Live> {
    let mut command = in_console(&beside("stardust")?, tool);
    let mut child = command.spawn().map_err(|_| live!(launch.no_terminal))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(windows)]
fn in_console(stardust: &Path, tool: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const NEW_CONSOLE: u32 = 0x10;
    let system = env::var_os("SYSTEMROOT").unwrap_or_else(|| r"C:\Windows".into());
    let mut command = Command::new(Path::new(&system).join(r"System32\cmd.exe"));
    command.raw_arg(r#"/d /v:off /s /c ""%STARDUST_PROGRAM%" login %STARDUST_TOOL% & pause""#);
    command.env("STARDUST_PROGRAM", stardust).env("STARDUST_TOOL", tool);
    command.env("STARDUST_LANG", lang().code()).creation_flags(NEW_CONSOLE);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn login_in_terminal(tool: &str) -> Result<(), Live> {
    const SCRIPT: &str = r#"STARDUST_LANG=$2 "$0" login "$1"; printf '\n%s' "$3"; read -r _"#;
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
        command.args([tool, lang().code(), t!(launch.press_enter)]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        detach(&mut command);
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
        let file = dir.join(name).with_extension(EXE_EXTENSION).metadata();
        file.is_ok_and(|meta| is_program(&meta))
    })
}

pub fn add_to_path() -> Result<(), Live> {
    let cannot = |e: io::Error| live!(launch.cannot_link, error = e);
    let stardust = beside("stardust")?;
    let bin = env::home_dir().ok_or_else(|| cannot(io::ErrorKind::NotFound.into()))?;
    let bin = bin.join(".local/bin");
    fs::create_dir_all(&bin).map_err(cannot)?;
    link(&stardust, &bin.join("stardust")).map_err(cannot)?;
    if on_path() { Ok(()) } else { Err(live!(launch.linked_outside)) }
}

fn daemon_path() -> Result<PathBuf, Live> {
    beside("stardustd")
}

pub fn beside(name: &str) -> Result<PathBuf, Live> {
    let exe = env::current_exe().map_err(|e| live!(launch.no_executable, error = e))?;
    let path = exe.with_file_name(name).with_extension(EXE_EXTENSION);
    if path.is_file() { Ok(path) } else { Err(live!(launch.missing, path = path.display())) }
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::process::CommandExt;

    use super::*;

    #[test]
    fn the_console_signs_in_from_any_folder() {
        const NO_WINDOW: u32 = 0x0800_0000;
        let dir = tempfile::Builder::new().prefix("Ana & año (x) ").tempdir().unwrap();
        let stardust = dir.path().join("stardust falso.cmd");
        fs::write(&stardust, "@echo %STARDUST_LANG% %*> \"%~dp0dicho\"\r\n").unwrap();
        let mut command = in_console(&stardust, "claude");
        let output = command.creation_flags(NO_WINDOW).stdin(Stdio::null()).output().unwrap();
        let said = fs::read_to_string(dir.path().join("dicho"));
        let said = said.unwrap_or_else(|e| panic!("{e}: {output:?}"));
        assert_eq!(said.trim(), format!("{} login claude", lang().code()));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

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
    fn the_terminal_signs_in_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("Ana's año $HOME");
        let folder = home.join("nota");
        fs::create_dir_all(&folder).unwrap();
        let stardust = home.join("stardust");
        fs::write(&stardust, "#!/bin/sh\necho \"$STARDUST_LANG $*\" > \"$0-dicho\"\n").unwrap();
        fs::set_permissions(&stardust, fs::Permissions::from_mode(0o700)).unwrap();
        let file = command_file(&folder, &stardust, "claude").unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let output = Command::new(&file).stdin(Stdio::null()).output().unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains(t!(launch.press_enter).trim()));
        let said = fs::read_to_string(home.join("stardust-dicho")).unwrap();
        assert_eq!(said.trim(), format!("{} login claude", lang().code()));
        assert!(!folder.exists());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_daemon_inherits_neither_files_nor_secrets() {
        use std::os::fd::AsRawFd;
        let (reader, _writer) = io::pipe().unwrap();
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
            assert!(own || inherits(name), "{name}");
        }
    }
}
