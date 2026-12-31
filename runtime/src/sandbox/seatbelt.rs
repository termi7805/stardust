use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use stardust_core::Problem;

use crate::problem::Because;

#[derive(Clone, Debug, Default)]
pub struct SeatbeltPolicy {
    pub read_subpaths: Vec<PathBuf>,
    pub read_literals: Vec<PathBuf>,
    pub write_subpaths: Vec<PathBuf>,
    pub write_literals: Vec<PathBuf>,
    pub deny_read_subpaths: Vec<PathBuf>,
    pub deny_read_literals: Vec<PathBuf>,
    pub deny_write_subpaths: Vec<PathBuf>,
    pub deny_write_literals: Vec<PathBuf>,
    pub unix_socket_subpath: Option<PathBuf>,
    pub proxy_ports: Option<(u16, u16)>,
    pub publish_port: Option<u16>,
}

const SYSTEM_READ_SUBPATHS: &[&str] = &[
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/Library/Frameworks",
    "/Library/Developer",
    "/Library/Apple",
    "/private/etc",
    "/private/var/db/timezone",
    "/private/var/select",
    "/dev/fd",
];

const SYSTEM_READ_LITERALS: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/random",
    "/dev/urandom",
    "/dev/stdin",
    "/dev/stdout",
    "/dev/stderr",
    "/System/Library/Keychains/SystemRootCertificates.keychain",
];

const SYSTEM_WRITE_LITERALS: &[&str] = &["/dev/null", "/dev/zero"];

const MACH_SERVICES: &[&str] = &[
    "com.apple.system.logger",
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.opendirectoryd.membership",
    "com.apple.bsd.dirhelper",
    "com.apple.trustd.agent",
    "com.apple.cfprefsd.daemon",
    "com.apple.cfprefsd.agent",
];

pub fn escape_sbpl(path: &Path) -> Result<String> {
    let text = path.to_str().because(Problem::BadSandboxPath { path: path.into() })?;
    ensure!(
        !text.is_empty() && !text.bytes().any(|b| b < 0x20 || b == 0x7f),
        Problem::BadSandboxPath { path: path.into() }
    );
    let mut escaped = String::with_capacity(text.len() + 2);
    escaped.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    Ok(escaped)
}

pub fn ancestor_literals<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    set.insert(PathBuf::from("/"));
    for path in paths {
        let mut current = path.parent();
        while let Some(dir) = current {
            if !dir.as_os_str().is_empty() {
                set.insert(dir.to_path_buf());
            }
            current = dir.parent();
        }
    }
    set.into_iter().collect()
}

pub fn render(policy: &SeatbeltPolicy) -> Result<String> {
    let mut out = String::from("(version 1)\n(deny default)\n");
    out.push_str("(allow process-fork)\n");
    out.push_str("(allow process-exec)\n");
    out.push_str("(allow process-info* (target same-sandbox))\n");
    out.push_str("(allow signal (target same-sandbox))\n");
    out.push_str("(allow sysctl-read)\n");
    out.push_str("(allow ipc-posix-shm-read-data (ipc-posix-name-prefix \"apple.shm.notification_center\"))\n");

    out.push_str("(allow mach-lookup\n");
    for service in MACH_SERVICES {
        out.push_str(&format!("  (global-name \"{service}\")\n"));
    }
    out.push_str(")\n");

    let mut read_subpaths: BTreeSet<PathBuf> =
        SYSTEM_READ_SUBPATHS.iter().map(PathBuf::from).collect();
    read_subpaths.extend(policy.read_subpaths.iter().cloned());
    read_subpaths.extend(policy.write_subpaths.iter().cloned());

    let mut read_literals: BTreeSet<PathBuf> =
        SYSTEM_READ_LITERALS.iter().map(PathBuf::from).collect();
    read_literals.extend(policy.read_literals.iter().cloned());
    read_literals.extend(policy.write_literals.iter().cloned());

    let mut write_subpaths: BTreeSet<PathBuf> = BTreeSet::new();
    write_subpaths.extend(policy.write_subpaths.iter().cloned());

    let mut write_literals: BTreeSet<PathBuf> =
        SYSTEM_WRITE_LITERALS.iter().map(PathBuf::from).collect();
    write_literals.extend(policy.write_literals.iter().cloned());

    let ancestors = ancestor_literals(
        read_subpaths
            .iter()
            .chain(read_literals.iter())
            .chain(write_subpaths.iter())
            .chain(write_literals.iter())
            .map(PathBuf::as_path),
    );
    out.push_str("(allow file-read-metadata\n");
    for dir in &ancestors {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(dir)?));
    }
    out.push_str(")\n");

    out.push_str("(allow file-read*\n");
    for p in &read_subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
    }
    for p in &read_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    out.push_str("(allow file-map-executable\n");
    for p in &read_subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
    }
    for p in &read_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    out.push_str("(allow file-write*\n");
    for p in &write_subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
    }
    for p in &write_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    if !policy.deny_read_subpaths.is_empty() || !policy.deny_read_literals.is_empty() {
        out.push_str("(deny file-read*\n");
        for p in &policy.deny_read_subpaths {
            out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        }
        for p in &policy.deny_read_literals {
            out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        }
        out.push_str(")\n");
    }

    if !policy.deny_write_subpaths.is_empty() || !policy.deny_write_literals.is_empty() {
        out.push_str("(deny file-write*\n");
        for p in &policy.deny_write_subpaths {
            out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        }
        for p in &policy.deny_write_literals {
            out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        }
        out.push_str(")\n");
    }

    out.push_str("(deny network*)\n");
    if let Some(sock_dir) = &policy.unix_socket_subpath {
        let escaped = escape_sbpl(sock_dir)?;
        out.push_str(&format!("(allow network-bind (local unix-socket (subpath {escaped})))\n"));
        out.push_str(&format!("(allow network-inbound (local unix-socket (subpath {escaped})))\n"));
        out.push_str(&format!("(allow network-outbound (remote unix-socket (subpath {escaped})))\n"));
    }
    if let Some((http_port, socks_port)) = policy.proxy_ports {
        for port in [http_port, socks_port] {
            out.push_str(&format!("(allow network-outbound (remote tcp \"localhost:{port}\"))\n"));
            out.push_str(&format!("(allow network-outbound (remote tcp \"127.0.0.1:{port}\"))\n"));
        }
    }
    if let Some(port) = policy.publish_port {
        out.push_str(&format!("(allow network-bind (local tcp \"*:{port}\"))\n"));
        out.push_str(&format!("(allow network-inbound (local tcp \"localhost:{port}\"))\n"));
        out.push_str(&format!("(allow network-inbound (local tcp \"127.0.0.1:{port}\"))\n"));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbpl_escaping_handles_quotes_backslashes_and_rejects_control_chars() {
        assert_eq!(escape_sbpl(Path::new("/tmp/a\"b\\c")).unwrap(), r#""/tmp/a\"b\\c""#);
        assert_eq!(escape_sbpl(Path::new("/Users/ada/my project")).unwrap(), r#""/Users/ada/my project""#);
        assert!(escape_sbpl(Path::new("/tmp/bad\n(allow default)")).is_err());
        assert!(escape_sbpl(Path::new("/tmp/bad\r")).is_err());
        assert!(escape_sbpl(Path::new("/tmp/bad\0x")).is_err());
        assert!(escape_sbpl(Path::new("")).is_err());
    }

    #[test]
    fn profile_is_deny_by_default_blocks_keychain_var_folders_and_places_denies_last() {
        let policy = SeatbeltPolicy {
            read_subpaths: vec![PathBuf::from("/opt/homebrew")],
            write_subpaths: vec![PathBuf::from("/Users/ada/work/wt")],
            deny_read_subpaths: vec![PathBuf::from("/Users/ada/work/repo")],
            deny_write_literals: vec![PathBuf::from("/Users/ada/work/wt/.git")],
            unix_socket_subpath: Some(PathBuf::from("/private/tmp/stardust/run-1/tmp")),
            proxy_ports: Some((45100, 45101)),
            publish_port: Some(3000),
            ..Default::default()
        };
        let profile = render(&policy).unwrap();
        assert!(profile.starts_with("(version 1)\n(deny default)\n"));
        assert!(!profile.contains("com.apple.SecurityServer"));
        assert!(!profile.contains("com.apple.securityd"));
        assert!(!profile.contains("com.apple.secd"));
        assert!(!profile.contains("/private/var/folders"));
        assert!(!profile.contains("(subpath \"/private/tmp\")"));
        assert!(!profile.contains("localhost:*"));
        assert!(profile.contains("(remote tcp \"localhost:45100\")"));
        assert!(profile.contains("(remote tcp \"localhost:45101\")"));
        assert!(profile.contains("(local tcp \"*:3000\")"));
        assert!(profile.contains("(literal \"/Users/ada/work\")"));
        assert!(!profile.contains("(allow file-read-metadata)\n"));

        let allow_write = profile.find("(allow file-write*").unwrap();
        let deny_write = profile.find("(deny file-write*").unwrap();
        assert!(deny_write > allow_write);
        let allow_read = profile.find("(allow file-read*\n").unwrap();
        let deny_read = profile.find("(deny file-read*").unwrap();
        assert!(deny_read > allow_read);
    }

    #[test]
    fn offline_profile_has_no_network_outbound_tcp_allows() {
        let profile = render(&SeatbeltPolicy::default()).unwrap();
        assert!(profile.contains("(deny network*)\n"));
        assert!(!profile.contains("(allow network-outbound"));
        assert!(!profile.contains("(allow network-bind"));
        assert!(!profile.contains("(allow network-inbound"));
    }
}
