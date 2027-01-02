use std::{ffi::OsStr, path::Path, process::Stdio};

use stardust_system::programs;

const CONFIG: [&str; 4] = [
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.attributesFile=/dev/null",
    "core.useReplaceRefs=false",
];

pub fn has(repo: &Path, commit: &str, file: &str) -> Result<bool, String> {
    let listed = git(repo, None, &["ls-tree", "--name-only", "--end-of-options", commit, file])?;
    Ok(!listed.is_empty())
}

pub fn git(
    repo: &Path,
    attributes: Option<&str>,
    args: &[impl AsRef<OsStr>],
) -> Result<Vec<u8>, String> {
    let mut command = programs::command("git");
    for (key, _) in
        std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
    {
        command.env_remove(key);
    }
    command.env("GIT_LITERAL_PATHSPECS", "1");
    command.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    command.envs(attributes.map(|tree| ("GIT_ATTR_SOURCE", tree)));
    command.arg("--no-pager").args(CONFIG.iter().flat_map(|entry| ["-c", entry]));
    let output = command.arg("-C").arg(repo).args(args).stdin(Stdio::null()).output();
    let output = output.map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(reason.lines().next().unwrap_or_default().trim_start_matches("fatal: ").to_owned())
}
