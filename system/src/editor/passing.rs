use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use super::{Os, Search, Spot, Trouble, catalog::Way};
use crate::shell::in_wsl;

const PATH: &str = "{path}";
const LINE: &str = "{line}";

enum Told {
    Here(OsString),
    Distro { distro: String, path: String },
}

impl Search {
    pub(super) fn passed(
        &self,
        program: &Path,
        way: Way,
        spot: &Spot,
    ) -> Result<Vec<OsString>, Trouble> {
        let line = spot.line.filter(|_| !spot.folder);
        if way == Way::Code
            && self.is_for_windows(program)
            && let Told::Distro { distro, path } = self.windows_told(spot.path)?
        {
            return Ok(remote(&distro, &path, spot.folder, line));
        }
        Ok(passed(way, self.told(program, spot.path)?, line))
    }

    pub(super) fn told(&self, program: &Path, path: &Path) -> Result<OsString, Trouble> {
        if !self.is_for_windows(program) {
            return Ok(path.into());
        }
        Ok(match self.windows_told(path)? {
            Told::Here(path) => path,
            Told::Distro { distro, path } => {
                format!(r"\\wsl.localhost\{distro}{}", backward(&path)?).into()
            }
        })
    }

    fn is_for_windows(&self, program: &Path) -> bool {
        let is_exe = || program.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("exe"));
        self.os == Os::Windows || self.distro.is_some() && is_exe()
    }

    fn windows_told(&self, path: &Path) -> Result<Told, Trouble> {
        let Some(text) = path.to_str() else {
            return match self.os {
                Os::Windows => Ok(Told::Here(path.into())),
                _ => Err(Trouble::BadName),
            };
        };
        if let Some(distro) = &self.distro {
            if let Some(rest) = text.strip_prefix("/mnt/")
                && let Some(drive) = rest.chars().next().filter(char::is_ascii_lowercase)
                && let rest = &rest[1..]
                && (rest.is_empty() || rest.starts_with('/'))
            {
                let rest = if rest.is_empty() { "/" } else { rest };
                let drive = drive.to_ascii_uppercase();
                return Ok(Told::Here(format!("{drive}:{}", backward(rest)?).into()));
            }
            return Ok(Told::Distro { distro: distro.clone(), path: text.into() });
        }
        if let Some((distro, path)) = in_wsl(text) {
            return Ok(Told::Distro { distro, path });
        }
        let share = text.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"));
        let plain = || text.strip_prefix(r"\\?\").unwrap_or(text).to_owned();
        Ok(Told::Here(share.unwrap_or_else(plain).into()))
    }
}

pub fn windows_folders(path: &[PathBuf]) -> Vec<(&'static str, PathBuf)> {
    let local = path.iter().filter_map(|folder| {
        let folder = folder.to_str().filter(|folder| folder.starts_with("/mnt/"))?;
        let at = folder.find("/AppData/Local/")?;
        Some(PathBuf::from(&folder[..at]).join("AppData/Local"))
    });
    let files = ["/mnt/c/Program Files", "/mnt/c/Program Files (x86)"].map(PathBuf::from);
    let local = local.take(1).map(|local| ("{local}", local));
    local.chain(files.map(|files| ("{files}", files))).collect()
}

fn backward(path: &str) -> Result<String, Trouble> {
    let bad = |c: char| c.is_control() || r#"\:*?"<>|"#.contains(c);
    match path.contains(bad) {
        true => Err(Trouble::BadName),
        false => Ok(path.replace('/', r"\")),
    }
}

fn joined(parts: &[&OsStr]) -> OsString {
    parts.iter().fold(OsString::new(), |mut whole, part| {
        whole.push(part);
        whole
    })
}

fn has_colon(path: &OsStr) -> bool {
    let bytes = path.as_encoded_bytes();
    let drive = bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic();
    bytes[if drive { 2 } else { 0 }..].contains(&b':')
}

pub(super) fn passed(way: Way, path: OsString, line: Option<usize>) -> Vec<OsString> {
    let line = line.filter(|_| way != Way::Code || !has_colon(&path));
    let Some(line) = line else {
        return match way {
            Way::Vim => vec!["--".into(), path],
            _ => vec![path],
        };
    };
    match way {
        Way::Code => {
            vec!["--goto".into(), joined(&[&path, format!(":{line}").as_ref()])]
        }
        Way::Suffix => vec![joined(&[&path, format!(":{line}:1").as_ref()])],
        Way::Option => vec!["--line".into(), line.to_string().into(), path],
        Way::Plus => vec![format!("+{line}").into(), path],
        Way::Vim => vec![format!("+{line}").into(), "--".into(), path],
        Way::Neovide => vec![path, "--".into(), format!("+{line}").into()],
        Way::Notepad => vec![format!("-n{line}").into(), path],
    }
}

fn remote(distro: &str, path: &str, folder: bool, line: Option<usize>) -> Vec<OsString> {
    let uri = format!("vscode-remote://wsl+{}{}", escaped(distro), escaped(path));
    match line.filter(|_| !path.contains(':')) {
        _ if folder => vec!["--folder-uri".into(), uri.into()],
        Some(line) => vec!["--goto".into(), "--file-uri".into(), format!("{uri}:{line}").into()],
        None => vec!["--file-uri".into(), uri.into()],
    }
}

fn escaped(text: &str) -> String {
    text.bytes().fold(String::new(), |mut whole, byte| {
        match byte {
            b'/' | b'-' | b'.' | b'_' | b'~' => whole.push(byte.into()),
            _ if byte.is_ascii_alphanumeric() => whole.push(byte.into()),
            _ => whole.push_str(&format!("%{byte:02X}")),
        }
        whole
    })
}

pub(super) fn filled(args: &[String], path: &OsStr, line: Option<usize>) -> Vec<OsString> {
    let fill = |arg: &String| {
        let whole = match line {
            Some(_) => arg.clone(),
            None => arg.replace("{path}:{line}", PATH),
        };
        let line = line.unwrap_or(1).to_string();
        let (mut rest, mut out) = (whole.as_str(), OsString::new());
        loop {
            let marks = [(PATH, path), (LINE, line.as_ref())];
            let next =
                marks.into_iter().filter_map(|(mark, by)| Some((rest.find(mark)?, mark, by)));
            let Some((at, mark, by)) = next.min_by_key(|(at, ..)| *at) else { break };
            out.push(&rest[..at]);
            out.push(by);
            rest = &rest[at + mark.len()..];
        }
        out.push(rest);
        out
    };
    let mut filled: Vec<_> = args.iter().map(fill).collect();
    if !args.iter().any(|arg| arg.contains(PATH)) {
        filled.push(path.into());
    }
    filled
}
