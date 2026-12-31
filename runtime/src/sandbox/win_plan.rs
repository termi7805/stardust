use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use stardust_core::Problem;

use crate::problem::Because;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AclAccess {
    TraverseOnly,
    ReadOnly,
    ReadExecute,
    ReadWrite,
    DenyWrite,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AclEntry {
    pub path: PathBuf,
    pub access: AclAccess,
    pub inherit: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AclPlan {
    entries: Vec<AclEntry>,
}

impl AclPlan {
    pub fn grant(&mut self, path: PathBuf, access: AclAccess, inherit: bool) {
        self.entries.push(AclEntry { path, access, inherit });
    }

    pub fn deny_write(&mut self, path: PathBuf, inherit: bool) {
        self.entries.push(AclEntry { path, access: AclAccess::DenyWrite, inherit });
    }

    pub fn add_traverse_ancestors(&mut self, path: &Path) {
        let raw = path.to_string_lossy();
        let trimmed = raw.trim_end_matches(['\\', '/']);
        let mut ancestors = Vec::new();
        let mut cur = trimmed;
        while let Some(pos) = cur.rfind(['\\', '/']) {
            let parent = &cur[..pos];
            if parent.is_empty() || (parent.len() == 2 && parent.ends_with(':')) {
                break;
            }
            ancestors.push(PathBuf::from(parent));
            cur = parent;
        }
        ancestors.reverse();
        for dir in ancestors {
            self.entries.push(AclEntry {
                path: dir,
                access: AclAccess::TraverseOnly,
                inherit: false,
            });
        }
    }

    pub fn ordered_entries(&self) -> Vec<AclEntry> {
        let mut allows = BTreeSet::new();
        let mut denies = BTreeSet::new();
        for entry in &self.entries {
            if entry.access == AclAccess::DenyWrite {
                denies.insert(entry.clone());
            } else {
                allows.insert(entry.clone());
            }
        }
        allows.into_iter().chain(denies).collect()
    }

    pub fn touched_paths(&self) -> Vec<PathBuf> {
        let set: BTreeSet<PathBuf> = self.entries.iter().map(|e| e.path.clone()).collect();
        set.into_iter().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclJournal {
    pub container_name: String,
    pub sid: String,
    pub staging: PathBuf,
    pub paths: Vec<PathBuf>,
}

impl AclJournal {
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        let parent = path.parent().because(Problem::SandboxFiles)?;
        fs::create_dir_all(parent).because(Problem::SandboxFiles)?;
        let bytes = serde_json::to_vec_pretty(self).because(Problem::SandboxFiles)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".acl-")
            .tempfile_in(parent)
            .because(Problem::SandboxFiles)?;
        tmp.write_all(&bytes).because(Problem::SandboxFiles)?;
        tmp.as_file().sync_all().because(Problem::SandboxFiles)?;
        tmp.persist(path).because(Problem::SandboxFiles)?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).because(Problem::SandboxFiles)?;
        serde_json::from_slice(&bytes).because(Problem::SandboxFiles)
    }
}

pub fn reject_unc_or_device(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    let is_unc = lower.starts_with(r"\\?\unc\")
        || lower.starts_with(r"\\.\")
        || lower.starts_with(r"//./")
        || (lower.starts_with(r"\\") && !lower.starts_with(r"\\?\"))
        || (lower.starts_with("//") && !lower.starts_with("//?/"));
    ensure!(!is_unc, Problem::BadSandboxPath { path: path.into() });
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = stripped.as_bytes();
    let has_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    ensure!(has_drive, Problem::BadSandboxPath { path: path.into() });
    ensure!(
        !raw.bytes().any(|b| b < 0x20 || b == 0x7f),
        Problem::BadSandboxPath { path: path.into() }
    );
    Ok(())
}

pub fn strip_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\")
        && !rest.to_ascii_lowercase().starts_with("unc\\")
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub fn container_name(run_name: &str, pid: u32, seq: u64) -> String {
    let suffix = format!(".{pid}.{seq}");
    let prefix = "stardust.";
    let max_run = 64usize.saturating_sub(prefix.len() + suffix.len());
    let clean: String = run_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(max_run)
        .collect();
    format!("{prefix}{clean}{suffix}")
}

pub fn quote_win_arg(arg: &str) -> Result<String> {
    ensure!(!arg.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n'), Problem::SandboxFailed);
    if !arg.is_empty() && !arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'"')) {
        return Ok(arg.to_owned());
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(other);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

pub fn is_batch_script(program: &Path) -> bool {
    program
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

pub fn build_command_line(program: &[OsString], comspec: &Path) -> Result<(PathBuf, String)> {
    let (exe, rest) = program.split_first().because(Problem::SandboxFailed)?;
    let exe_path = PathBuf::from(exe);
    let mut parts = Vec::with_capacity(program.len() + 3);
    let app = if is_batch_script(&exe_path) {
        parts.push(quote_win_arg(&comspec.to_string_lossy())?);
        parts.push("/d".into());
        parts.push("/c".into());
        parts.push(quote_win_arg(&exe_path.to_string_lossy())?);
        comspec.to_path_buf()
    } else {
        parts.push(quote_win_arg(&exe_path.to_string_lossy())?);
        exe_path
    };
    for arg in rest {
        let text = arg.to_str().because(Problem::SandboxFailed)?;
        parts.push(quote_win_arg(text)?);
    }
    Ok((app, parts.join(" ")))
}

pub fn build_powershell_file_args(powershell: &Path, script: &Path) -> Vec<OsString> {
    vec![
        powershell.as_os_str().to_owned(),
        OsString::from("-NoProfile"),
        OsString::from("-NonInteractive"),
        OsString::from("-ExecutionPolicy"),
        OsString::from("Bypass"),
        OsString::from("-File"),
        script.as_os_str().to_owned(),
    ]
}

pub fn build_env_block(env: &BTreeMap<String, OsString>) -> Result<Vec<u16>> {
    let mut pairs: Vec<(&str, String)> = Vec::with_capacity(env.len());
    for (k, v) in env {
        let val = v.to_str().because(Problem::SandboxFailed)?;
        ensure!(!k.contains('\0') && !k.contains('=') && !val.contains('\0'), Problem::SandboxFailed);
        pairs.push((k.as_str(), val.to_owned()));
    }
    pairs.sort_by(|(a, _), (b, _)| {
        a.to_ascii_uppercase().cmp(&b.to_ascii_uppercase())
    });
    let mut wide = Vec::new();
    for (k, v) in pairs {
        wide.extend(k.encode_utf16());
        wide.push(b'=' as u16);
        wide.extend(v.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unc_wsl_and_device_paths_and_accepts_local_drives() {
        for bad in [
            r"\\server\share\repo",
            r"\\?\UNC\server\share\repo",
            r"\\wsl$\Ubuntu\home\ada\repo",
            r"\\wsl.localhost\Ubuntu\home\ada\repo",
            r"\\.\pipe\docker_engine",
            r"relative\path",
            r"/unix/path",
        ] {
            assert!(reject_unc_or_device(Path::new(bad)).is_err(), "{bad}");
        }
        for good in [r"C:\Users\ada\repo", r"\\?\C:\Users\ada\repo", r"D:\work\wt"] {
            assert!(reject_unc_or_device(Path::new(good)).is_ok(), "{good}");
        }
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\Users\ada")), PathBuf::from(r"C:\Users\ada"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\s\p")), PathBuf::from(r"\\?\UNC\s\p"));
    }

    #[test]
    fn acl_plan_orders_allows_before_denies_and_journals_atomically() {
        let mut plan = AclPlan::default();
        plan.add_traverse_ancestors(Path::new(r"C:\work\wt"));
        plan.deny_write(PathBuf::from(r"C:\work\wt\.git"), false);
        plan.grant(PathBuf::from(r"C:\work\wt"), AclAccess::ReadWrite, true);
        plan.grant(PathBuf::from(r"C:\work\wt"), AclAccess::ReadWrite, true);
        plan.grant(PathBuf::from(r"C:\tools\bin"), AclAccess::ReadExecute, true);
        plan.grant(PathBuf::from(r"C:\repo\objects"), AclAccess::ReadOnly, true);

        let ordered = plan.ordered_entries();
        assert_eq!(ordered.last().unwrap().access, AclAccess::DenyWrite);
        assert!(ordered.iter().any(|e| e.access == AclAccess::TraverseOnly && !e.inherit));
        assert!(ordered.iter().any(|e| e.access == AclAccess::ReadExecute));
        assert!(ordered.iter().any(|e| e.access == AclAccess::ReadOnly));
        assert!(plan.touched_paths().len() >= 4);

        let ps = build_powershell_file_args(
            Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            Path::new(r"C:\staging\orden.ps1"),
        );
        assert_eq!(ps.len(), 7);
        assert_eq!(ps[5], OsString::from("-File"));

        let dir = tempfile::tempdir().unwrap();
        let journal_path = dir.path().join("acl-run.json");
        let journal = AclJournal {
            container_name: container_name("test-run", 1234, 7),
            sid: "S-1-15-2-1-2-3-4-5-6-7".into(),
            staging: dir.path().join("staging"),
            paths: plan.touched_paths(),
        };
        assert!(journal.container_name.len() <= 64);
        journal.write_atomic(&journal_path).unwrap();
        let loaded = AclJournal::read(&journal_path).unwrap();
        assert_eq!(loaded, journal);
    }

    #[test]
    fn windows_command_line_quoting_and_batch_wrapping() {
        assert_eq!(quote_win_arg("plain").unwrap(), "plain");
        assert_eq!(quote_win_arg("").unwrap(), r#""""#);
        assert_eq!(quote_win_arg("a b").unwrap(), r#""a b""#);
        assert_eq!(quote_win_arg(r#"a"b"#).unwrap(), r#""a\"b""#);
        assert_eq!(quote_win_arg(r#"C:\dir\"#).unwrap(), r#"C:\dir\"#);
        assert_eq!(quote_win_arg(r#"C:\my dir\"#).unwrap(), r#""C:\my dir\\""#);
        assert!(quote_win_arg("bad\nline").is_err());

        let comspec = Path::new(r"C:\Windows\System32\cmd.exe");
        let (app, line) = build_command_line(
            &[OsString::from(r"C:\Users\ada\AppData\Roaming\npm\claude.cmd"), OsString::from("--print")],
            comspec,
        )
        .unwrap();
        assert_eq!(app, comspec);
        assert!(line.contains("/d /c"));
        assert!(line.contains("claude.cmd"));

        let (app2, line2) = build_command_line(
            &[OsString::from(r"C:\Program Files\nodejs\node.exe"), OsString::from("a b")],
            comspec,
        )
        .unwrap();
        assert_eq!(app2, PathBuf::from(r"C:\Program Files\nodejs\node.exe"));
        assert_eq!(line2, r#""C:\Program Files\nodejs\node.exe" "a b""#);
    }

    #[test]
    fn env_block_is_case_insensitively_sorted_and_double_null_terminated() {
        let mut env = BTreeMap::new();
        env.insert("temp".into(), OsString::from(r"C:\tmp"));
        env.insert("ALPHA".into(), OsString::from("1"));
        env.insert("Path".into(), OsString::from(r"C:\Windows"));
        let block = build_env_block(&env).unwrap();
        assert!(block.ends_with(&[0, 0]));
        let decoded = String::from_utf16(&block[..block.len() - 2]).unwrap();
        let entries: Vec<&str> = decoded.split('\0').collect();
        assert_eq!(entries, ["ALPHA=1", r"Path=C:\Windows", r"temp=C:\tmp"]);
    }

    #[test]
    fn container_name_fits_windows_moniker_limit() {
        let long = "a".repeat(150);
        let name = container_name(&long, 99999, 123456);
        assert!(name.len() <= 64, "len={}", name.len());
        assert!(name.starts_with("stardust."));
    }
}
