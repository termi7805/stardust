#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(any(target_os = "macos", windows)), path = "linux.rs")]
mod os;
#[cfg(windows)]
use os as shared;
#[cfg(unix)]
#[path = "unix.rs"]
mod shared;

pub mod echo;
pub mod editor;
pub mod family;
pub mod files;
pub mod lineage;
pub mod link;
pub mod meter;
#[cfg(any(target_os = "macos", windows))]
#[cfg_attr(target_os = "macos", path = "native/macos.rs")]
#[cfg_attr(windows, path = "native/windows.rs")]
mod native;
pub mod process;
pub mod programs;
pub mod shell;
pub mod terminal;
pub mod trash;

use std::{
    env,
    path::{Path, PathBuf},
};

use stardust_core::{Failure, Problem};

pub use os::{data, runtime, state};
pub use shared::{check_base, private_dir};

pub type Folder = Result<PathBuf, Problem>;

const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

pub fn home() -> Folder {
    known(env::home_dir(), HOME)
}

pub fn xdg(name: &str, home: &Path, usual: &str) -> PathBuf {
    variable(name).unwrap_or_else(|_| home.join(usual))
}

fn failed(error: std::io::Error, problem: Problem) -> Failure {
    Failure::other(error.to_string()).under(problem)
}

fn variable(name: &str) -> Folder {
    known(env::var_os(name).map(PathBuf::from), name)
}

fn known(path: Option<PathBuf>, name: &str) -> Folder {
    path.filter(|p| p.is_absolute()).ok_or_else(|| Problem::MissingVariable { name: name.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_must_be_absolute() {
        let missing = Err(Problem::MissingVariable { name: "X".into() });
        assert_eq!(known(None, "X"), missing);
        assert_eq!(known(Some("".into()), "X"), missing);
        assert_eq!(known(Some("a/b".into()), "X"), missing);
        let here = env::current_dir().unwrap();
        assert_eq!(known(Some(here.clone()), "X"), Ok(here));
    }

    #[test]
    fn everything_is_kept_in_a_folder_of_its_own() {
        assert!(data().unwrap().ends_with("stardust"));
        assert!(state().unwrap().ends_with("stardust"));
    }
}
