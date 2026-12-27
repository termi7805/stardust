use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub shell: Option<(String, Vec<String>)>,
    pub folder: PathBuf,
    pub apart: Option<String>,
}

#[cfg(target_os = "linux")]
pub fn launch(folder: &Path) -> Launch {
    Launch { shell: None, folder: folder.into(), apart: None }
}

#[cfg(target_os = "macos")]
pub fn launch(folder: &Path) -> Launch {
    let shell = std::env::var("SHELL").ok().filter(|shell| shell.starts_with('/'));
    let shell = shell.unwrap_or_else(|| "/bin/zsh".into());
    Launch { shell: Some((shell, vec!["-l".into()])), folder: folder.into(), apart: None }
}

#[cfg(windows)]
pub fn launch(folder: &Path) -> Launch {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    windows(&system, &folder.to_string_lossy())
}

#[cfg(any(windows, test))]
fn windows(system: &str, folder: &str) -> Launch {
    match in_wsl(folder) {
        Some((distro, path)) => Launch {
            shell: Some((
                format!(r"{system}\System32\wsl.exe"),
                vec!["--distribution".into(), distro.clone(), "--cd".into(), path],
            )),
            folder: format!(r"{system}\System32").into(),
            apart: Some(distro),
        },
        None => Launch {
            shell: Some((
                format!(r"{system}\System32\WindowsPowerShell\v1.0\powershell.exe"),
                vec!["-NoLogo".into()],
            )),
            folder: folder.strip_prefix(r"\\?\").unwrap_or(folder).into(),
            apart: None,
        },
    }
}

#[cfg(any(windows, test))]
fn in_wsl(folder: &str) -> Option<(String, String)> {
    let rest = folder.strip_prefix(r"\\?\UNC\").or_else(|| folder.strip_prefix(r"\\"))?;
    let (server, rest) = rest.split_once('\\')?;
    if !["wsl.localhost", "wsl$"].iter().any(|name| name.eq_ignore_ascii_case(server)) {
        return None;
    }
    let (distro, path) = rest.split_once('\\').unwrap_or((rest, ""));
    let path = format!("/{}", path.replace('\\', "/"));
    (!distro.is_empty()).then(|| (distro.to_owned(), path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_of_wsl_opens_the_shell_of_its_system() {
        let there = Some(("Ubuntu".to_owned(), "/home/ana/web app".to_owned()));
        assert_eq!(in_wsl(r"\\wsl.localhost\Ubuntu\home\ana\web app"), there);
        assert_eq!(in_wsl(r"\\?\UNC\WSL$\Ubuntu\home\ana\web app"), there);
        assert_eq!(in_wsl(r"\\wsl$\Ubuntu"), Some(("Ubuntu".into(), "/".into())));
        for other in [r"C:\web", r"\\server\share\web", r"\\wsl$\", r"\\?\C:\web"] {
            assert_eq!(in_wsl(other), None, "{other}");
        }
        let launch = windows(r"C:\Windows", r"\\wsl$\Ubuntu\srv");
        let (program, args) = launch.shell.unwrap();
        assert_eq!(program, r"C:\Windows\System32\wsl.exe");
        assert_eq!(args, ["--distribution", "Ubuntu", "--cd", "/srv"]);
        assert_eq!(launch.apart.as_deref(), Some("Ubuntu"));
    }

    #[test]
    fn a_folder_of_windows_opens_powershell_by_its_whole_path() {
        let launch = windows(r"C:\Windows", r"\\?\C:\web");
        assert_eq!((launch.folder, launch.apart), (r"C:\web".into(), None));
        assert!(launch.shell.unwrap().0.starts_with(r"C:\Windows\System32"));
    }
}
