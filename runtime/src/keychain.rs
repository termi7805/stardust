use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::Result;
use stardust_core::Problem;
use stardust_system::files;

use crate::problem::Because;

const STAND_IN: &str = r#"#!/bin/sh
case "$#-$1" in
    1-show-keychain-info) exit 1 ;;
    *--i)
        orders=$(/bin/cat)
        case $orders in *"Claude Code"*) exit 1 ;; esac
        printf '%s\n' "$orders" | /usr/bin/security "$@"
        exit ;;
esac
case $* in *"Claude Code"*) ;; *) exec /usr/bin/security "$@" ;; esac
case $1 in find-generic-password | delete-generic-password) exit 44 ;; esac
exit 1
"#;

pub(crate) fn stand_in(folder: &Path) -> Result<PathBuf> {
    files::private_folder(folder).because(Problem::CannotPrepareAccount)?;
    let mut file = tempfile::Builder::new()
        .prefix(".security-")
        .tempfile_in(folder)
        .because(Problem::CannotPrepareAccount)?;
    file.write_all(STAND_IN.as_bytes()).because(Problem::CannotPrepareAccount)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runnable = fs::Permissions::from_mode(0o500);
        file.as_file().set_permissions(runnable).because(Problem::CannotPrepareAccount)?;
    }
    file.persist(folder.join("security")).because(Problem::CannotPrepareAccount)?;
    files::real(folder).because(Problem::CannotPrepareAccount)
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        os::unix::fs::MetadataExt,
        process::{Command, Stdio},
    };

    use super::*;

    const OWN: &str = "Claude Code-credentials-0a1b2c3d";

    fn answer(folder: &Path, args: &[&str], input: &str) -> Option<i32> {
        let mut command = Command::new(folder.join("security"));
        let mut child = command.args(args).stdin(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait().unwrap().code()
    }

    #[test]
    fn claude_finds_no_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let folder = stand_in(&dir.path().join("con espacio")).unwrap();
        for (args, input, code) in [
            (&["find-generic-password", "-a", "ana", "-w", "-s", OWN][..], "", 44),
            (&["delete-generic-password", "-a", "ana", "-s", OWN], "", 44),
            (&["add-generic-password", "-U", "-a", "ana", "-s", OWN, "-X", "00"], "", 1),
            (&["show-keychain-info"], "", 1),
            (&["-i"], &format!("add-generic-password -U -a ana -s \"{OWN}\" -X 00\n"), 1),
        ] {
            assert_eq!(answer(&folder, args, input), Some(code), "{args:?}");
        }
    }

    #[test]
    fn it_is_written_again_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let folder = stand_in(dir.path()).unwrap();
        let program = folder.join("security");
        fs::remove_file(&program).unwrap();
        fs::write(&program, "otra cosa").unwrap();
        stand_in(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), STAND_IN);
        assert_eq!(program.metadata().unwrap().mode() & 0o777, 0o500);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn what_is_not_of_claude_reaches_the_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let folder = stand_in(dir.path()).unwrap();
        assert_eq!(answer(&folder, &["list-keychains"], ""), Some(0));
        assert_eq!(answer(&folder, &["-i"], "list-keychains\n"), Some(0));
    }
}
