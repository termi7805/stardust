//! Arranque de `stardustd` cuando no hay ninguno escuchando.

use std::{
    env,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

/// Además de `XDG_*`.
const ENVIRONMENT: [&str; 5] = ["HOME", "PATH", "USER", "LANG", "DBUS_SESSION_BUS_ADDRESS"];

/// Lanza el daemon que acompaña a este ejecutable, nunca el que haya en el `PATH`.
#[derive(Default)]
pub struct Launcher {
    child: Option<Child>,
}

impl Launcher {
    pub fn launch(&mut self) -> Result<(), String> {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return Ok(()), // Aún está arrancando.
                Ok(Some(status)) => {
                    // Se avisa una vez; el siguiente intento lo vuelve a lanzar.
                    self.child = None;
                    return Err(format!("stardustd se ha cerrado al arrancar ({status})"));
                }
                Err(e) => return Err(format!("no se puede vigilar stardustd: {e}")),
            }
        }
        let path = daemon_path()?;
        let child = detached(&path)
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("no se puede arrancar {}: {e}", path.display()))?;
        self.child = Some(child);
        Ok(())
    }
}

/// Orden que sobrevive a esta ventana y no recibe nada de ella: ni la terminal, ni sus archivos
/// abiertos, ni las claves que pueda haber en su entorno.
fn detached(path: &Path) -> Command {
    // Biblioteca estándar y GPUI ya abren casi todo con CLOEXEC; esto cubre el resto.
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

fn daemon_path() -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|e| format!("no se localiza el ejecutable: {e}"))?;
    let path = exe.with_file_name("stardustd");
    if path.is_file() { Ok(path) } else { Err(format!("no se encuentra {}", path.display())) }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn the_daemon_inherits_neither_files_nor_secrets() {
        // Sin CLOEXEC, como podría dejarlo una biblioteca en C.
        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        let pipe = format!("/proc/self/fd/{}", reader.as_raw_fd());
        let pipe = std::fs::read_link(pipe).unwrap().display().to_string();
        let script = "readlink /proc/$$/fd/*; echo ---; env";
        let output = detached(Path::new("/bin/sh")).args(["-c", script]).output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let (files, vars) = output.split_once("---\n").unwrap();
        assert!(files.contains("/dev/null") && !files.contains(&pipe), "{files}");
        // Cargo define muchas variables en los tests; ninguna debe pasar.
        assert!(env::vars().any(|(name, _)| name.starts_with("CARGO")));
        for name in vars.lines().filter_map(|l| Some(l.split_once('=')?.0)) {
            let own = ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name);
            assert!(own || ENVIRONMENT.contains(&name) || name.starts_with("XDG_"), "{name}");
        }
    }
}
