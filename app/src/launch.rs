//! Arranque de `stardustd` cuando no hay ninguno escuchando.

use std::{
    env,
    fs::File,
    io,
    os::unix::{fs::FileExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use rustix::fs::{MemfdFlags, memfd_create};

/// Además de `XDG_*`. El agente de SSH es para subir la rama de un pull request; el sandbox no lo
/// recibe.
const ENVIRONMENT: [&str; 6] =
    ["HOME", "PATH", "USER", "LANG", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK"];

/// Lanza el daemon que acompaña a este ejecutable, nunca el que haya en el `PATH`.
#[derive(Default)]
pub struct Launcher {
    /// Con lo que escribe en stderr, para explicar por qué no arranca.
    child: Option<(Child, File)>,
}

impl Launcher {
    pub fn launch(&mut self) -> Result<(), String> {
        if let Some((child, errors)) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return Ok(()), // Aún está arrancando.
                // Se apagó porque se le pidió: se arranca otro sin más.
                Ok(Some(status)) if status.success() => self.child = None,
                Ok(Some(status)) => {
                    let reason = first_line(errors);
                    // Se avisa una vez; el siguiente intento lo vuelve a lanzar.
                    self.child = None;
                    return Err(format!(
                        "stardustd se ha cerrado al arrancar ({status}): {reason}"
                    ));
                }
                Err(e) => return Err(format!("no se puede vigilar stardustd: {e}")),
            }
        }
        let path = daemon_path()?;
        let cannot = |e: io::Error| format!("no se puede arrancar {}: {e}", path.display());
        let errors = File::from(
            memfd_create("stardustd-stderr", MemfdFlags::CLOEXEC).map_err(|e| cannot(e.into()))?,
        );
        let child = detached(&path)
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
    text.lines().next().unwrap_or("sin más detalles").to_owned()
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

/// Abre una terminal para iniciar (`login`) o cerrar (`logout`) la sesión de un agente. Lo hace su programa oficial: aquí
/// no se ve nada de lo que se escriba.
pub fn account(order: &'static str, tool: &'static str) -> Result<(), String> {
    // Que se pueda leer cómo ha acabado antes de que se cierre la ventana.
    const SCRIPT: &str = r#""$0" "$1" "$2"; printf '\nPulsa Intro para cerrar. '; read -r _"#;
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
        command.args([run, "/bin/sh", "-c", SCRIPT]).arg(&stardust).args([order, tool]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        if let Ok(mut child) = command.spawn() {
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
    }
    Err("no se encuentra ninguna terminal: copia la orden y ejecútala en la tuya".into())
}

fn daemon_path() -> Result<PathBuf, String> {
    beside("stardustd")
}

/// Un programa instalado junto a este.
fn beside(name: &str) -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|e| format!("no se localiza el ejecutable: {e}"))?;
    let path = exe.with_file_name(name);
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
