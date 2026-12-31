use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use stardust_core::Problem;

use crate::problem::Because;

#[derive(Clone, Debug, Default)]
pub struct SeatbeltPolicy {
    pub broad_deny_subpaths: Vec<PathBuf>,
    pub read_subpaths: Vec<PathBuf>,
    pub read_literals: Vec<PathBuf>,
    pub write_subpaths: Vec<PathBuf>,
    pub write_literals: Vec<PathBuf>,
    pub protected_no_read_subpaths: Vec<PathBuf>,
    pub protected_no_read_literals: Vec<PathBuf>,
    pub protected_no_write_subpaths: Vec<PathBuf>,
    pub protected_no_write_literals: Vec<PathBuf>,
    pub protected_no_unlink_literals: Vec<PathBuf>,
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
    "/",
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

pub fn escape_sbpl_ci_regex(path: &Path, subpath: bool) -> Result<String> {
    let text = path.to_str().because(Problem::BadSandboxPath { path: path.into() })?;
    ensure!(
        !text.is_empty() && !text.bytes().any(|b| b < 0x20 || b == 0x7f),
        Problem::BadSandboxPath { path: path.into() }
    );
    let trimmed = if text.len() > 1 { text.trim_end_matches('/') } else { text };
    let mut out = String::with_capacity(trimmed.len() * 4 + 12);
    out.push_str("#\"^");
    for ch in trimmed.chars() {
        match ch {
            'a'..='z' => {
                out.push('[');
                out.push(ch);
                out.push(ch.to_ascii_uppercase());
                out.push(']');
            }
            'A'..='Z' => {
                out.push('[');
                out.push(ch.to_ascii_lowercase());
                out.push(ch);
                out.push(']');
            }
            '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    if subpath {
        out.push_str("(/|$)");
    } else {
        out.push('$');
    }
    out.push('"');
    Ok(out)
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

fn push_ci_rules(
    out: &mut String,
    header: &str,
    subpaths: &BTreeSet<PathBuf>,
    literals: &BTreeSet<PathBuf>,
) -> Result<()> {
    if subpaths.is_empty() && literals.is_empty() {
        return Ok(());
    }
    out.push_str(header);
    out.push('\n');
    for p in subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        out.push_str(&format!("  (regex {})\n", escape_sbpl_ci_regex(p, true)?));
    }
    for p in literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        out.push_str(&format!("  (regex {})\n", escape_sbpl_ci_regex(p, false)?));
    }
    out.push_str(")\n");
    Ok(())
}

pub fn render(policy: &SeatbeltPolicy) -> Result<String> {
    let mut out = String::from("(version 1)\n(deny default)\n");
    out.push_str("(allow process-fork)\n");
    out.push_str("(allow process-exec)\n");
    out.push_str("(allow process-info* (target same-sandbox))\n");
    out.push_str("(allow signal (target same-sandbox))\n");
    out.push_str("(allow sysctl-read)\n");
    out.push_str(
        "(allow ipc-posix-shm-read-data (ipc-posix-name-prefix \"apple.shm.notification_center\"))\n",
    );
    out.push_str("(allow pseudo-tty)\n");
    out.push_str("(allow file-read* file-write* file-ioctl (literal \"/dev/ptmx\"))\n");
    out.push_str(
        "(allow file-read* file-write* file-ioctl (require-all (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))\n",
    );

    out.push_str("(allow mach-lookup\n");
    for service in MACH_SERVICES {
        out.push_str(&format!("  (global-name \"{service}\")\n"));
    }
    out.push_str(")\n");

    let base_read_subpaths: BTreeSet<PathBuf> =
        SYSTEM_READ_SUBPATHS.iter().map(PathBuf::from).collect();
    let base_read_literals: BTreeSet<PathBuf> =
        SYSTEM_READ_LITERALS.iter().map(PathBuf::from).collect();
    let base_write_literals: BTreeSet<PathBuf> =
        SYSTEM_WRITE_LITERALS.iter().map(PathBuf::from).collect();

    out.push_str("(allow file-read*\n");
    for p in &base_read_subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
    }
    for p in &base_read_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    out.push_str("(allow file-map-executable\n");
    for p in &base_read_subpaths {
        out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
    }
    for p in &base_read_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    out.push_str("(allow file-write*\n");
    for p in &base_write_literals {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
    }
    out.push_str(")\n");

    let broad_denies: BTreeSet<PathBuf> = policy.broad_deny_subpaths.iter().cloned().collect();
    let empty_set: BTreeSet<PathBuf> = BTreeSet::new();
    push_ci_rules(
        &mut out,
        "(deny file-read* file-write* file-map-executable file-link",
        &broad_denies,
        &empty_set,
    )?;

    let mut grant_read_subpaths: BTreeSet<PathBuf> = BTreeSet::new();
    grant_read_subpaths.extend(policy.read_subpaths.iter().cloned());
    grant_read_subpaths.extend(policy.write_subpaths.iter().cloned());

    let mut grant_read_literals: BTreeSet<PathBuf> = BTreeSet::new();
    grant_read_literals.extend(policy.read_literals.iter().cloned());
    grant_read_literals.extend(policy.write_literals.iter().cloned());

    let grant_write_subpaths: BTreeSet<PathBuf> = policy.write_subpaths.iter().cloned().collect();
    let grant_write_literals: BTreeSet<PathBuf> = policy.write_literals.iter().cloned().collect();

    let ancestors = ancestor_literals(
        base_read_subpaths
            .iter()
            .chain(base_read_literals.iter())
            .chain(grant_read_subpaths.iter())
            .chain(grant_read_literals.iter())
            .chain(grant_write_subpaths.iter())
            .chain(grant_write_literals.iter())
            .map(PathBuf::as_path),
    );
    out.push_str("(allow file-read-metadata\n");
    for dir in &ancestors {
        out.push_str(&format!("  (literal {})\n", escape_sbpl(dir)?));
    }
    out.push_str(")\n");

    if !grant_read_subpaths.is_empty() || !grant_read_literals.is_empty() {
        out.push_str("(allow file-read*\n");
        for p in &grant_read_subpaths {
            out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        }
        for p in &grant_read_literals {
            out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        }
        out.push_str(")\n");

        out.push_str("(allow file-map-executable\n");
        for p in &grant_read_subpaths {
            out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        }
        for p in &grant_read_literals {
            out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        }
        out.push_str(")\n");
    }

    if !grant_write_subpaths.is_empty() || !grant_write_literals.is_empty() {
        out.push_str("(allow file-write* file-link\n");
        for p in &grant_write_subpaths {
            out.push_str(&format!("  (subpath {})\n", escape_sbpl(p)?));
        }
        for p in &grant_write_literals {
            out.push_str(&format!("  (literal {})\n", escape_sbpl(p)?));
        }
        out.push_str(")\n");
    }

    let no_read_sub: BTreeSet<PathBuf> =
        policy.protected_no_read_subpaths.iter().cloned().collect();
    let no_read_lit: BTreeSet<PathBuf> =
        policy.protected_no_read_literals.iter().cloned().collect();
    push_ci_rules(
        &mut out,
        "(deny file-read* file-write* file-map-executable file-link",
        &no_read_sub,
        &no_read_lit,
    )?;

    let no_write_sub: BTreeSet<PathBuf> =
        policy.protected_no_write_subpaths.iter().cloned().collect();
    let no_write_lit: BTreeSet<PathBuf> =
        policy.protected_no_write_literals.iter().cloned().collect();
    push_ci_rules(&mut out, "(deny file-write* file-link", &no_write_sub, &no_write_lit)?;

    let no_unlink_lit: BTreeSet<PathBuf> =
        policy.protected_no_unlink_literals.iter().cloned().collect();
    push_ci_rules(&mut out, "(deny file-write-unlink file-link", &empty_set, &no_unlink_lit)?;

    out.push_str("(deny network*)\n");
    if let Some(sock_dir) = &policy.unix_socket_subpath {
        let escaped = escape_sbpl(sock_dir)?;
        out.push_str(&format!("(allow network-bind (local unix-socket (subpath {escaped})))\n"));
        out.push_str(&format!("(allow network-inbound (local unix-socket (subpath {escaped})))\n"));
        out.push_str(&format!("(allow network-outbound (remote unix-socket (subpath {escaped})))\n"));
    }
    if let Some((http_port, socks_port)) = policy.proxy_ports {
        for port in [http_port, socks_port] {
            out.push_str(&format!(
                "(allow network-outbound (remote tcp \"localhost:{port}\"))\n"
            ));
        }
    }
    if let Some(port) = policy.publish_port {
        out.push_str(&format!("(allow network-bind (local tcp \"*:{port}\"))\n"));
        out.push_str(&format!("(allow network-inbound (local tcp \"localhost:{port}\"))\n"));
    }

    Ok(out)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackedPid {
    pub pid: i32,
    pub lstart: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacRunRecord {
    pub boot_time: String,
    pub pgid: TrackedPid,
    pub child: TrackedPid,
    pub pids: Vec<TrackedPid>,
    pub staging: Option<PathBuf>,
    pub temp_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KillPlan {
    pub pgid: Option<i32>,
    pub pids: Vec<i32>,
}

pub fn parse_boottime_sec(raw: &str) -> Option<String> {
    let idx = raw.find("sec =")?;
    let rest = raw[idx + 5..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() { None } else { Some(digits) }
}

fn parse_tracked(line: &str) -> Option<TrackedPid> {
    let (pid_str, lstart) = line.split_once('\t')?;
    let pid: i32 = pid_str.trim().parse().ok()?;
    let lstart = lstart.trim();
    if pid > 0 && !lstart.is_empty() {
        Some(TrackedPid { pid, lstart: lstart.to_owned() })
    } else {
        None
    }
}

pub fn format_runfile(record: &MacRunRecord) -> String {
    let mut out = String::new();
    out.push_str(&format!("boot\t{}\n", record.boot_time));
    if record.pgid.pid > 0 && !record.pgid.lstart.is_empty() {
        out.push_str(&format!("pgid\t{}\t{}\n", record.pgid.pid, record.pgid.lstart));
    }
    if record.child.pid > 0 && !record.child.lstart.is_empty() {
        out.push_str(&format!("child\t{}\t{}\n", record.child.pid, record.child.lstart));
    }
    if let Some(staging) = &record.staging {
        out.push_str(&format!("staging\t{}\n", staging.display()));
    }
    if let Some(temp_root) = &record.temp_root {
        out.push_str(&format!("temp\t{}\n", temp_root.display()));
    }
    for entry in &record.pids {
        if entry.pid > 0 && !entry.lstart.is_empty() {
            out.push_str(&format!("pid\t{}\t{}\n", entry.pid, entry.lstart));
        }
    }
    out
}

pub fn parse_runfile(text: &str) -> MacRunRecord {
    let mut record = MacRunRecord::default();
    for line in text.lines() {
        let Some((tag, rest)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            "boot" => record.boot_time = rest.trim().to_owned(),
            "pgid" => {
                if let Some(tracked) = parse_tracked(rest) {
                    record.pgid = tracked;
                }
            }
            "child" => {
                if let Some(tracked) = parse_tracked(rest) {
                    record.child = tracked;
                }
            }
            "pid" => {
                if let Some(tracked) = parse_tracked(rest) {
                    record.pids.push(tracked);
                }
            }
            "staging" => {
                let s = rest.trim();
                if !s.is_empty() {
                    record.staging = Some(PathBuf::from(s));
                }
            }
            "temp" => {
                let s = rest.trim();
                if !s.is_empty() {
                    record.temp_root = Some(PathBuf::from(s));
                }
            }
            _ => {}
        }
    }
    record
}

pub fn plan_kills(
    record: &MacRunRecord,
    current_boot: Option<&str>,
    mut lookup_lstart: impl FnMut(i32) -> Option<String>,
) -> KillPlan {
    let Some(boot) = current_boot.filter(|b| !b.is_empty()) else {
        return KillPlan::default();
    };
    if record.boot_time.is_empty() || record.boot_time != boot {
        return KillPlan::default();
    }
    let mut plan = KillPlan::default();
    if record.pgid.pid > 0
        && !record.pgid.lstart.is_empty()
        && lookup_lstart(record.pgid.pid).as_deref() == Some(record.pgid.lstart.as_str())
    {
        plan.pgid = Some(record.pgid.pid);
    }
    let mut seen = BTreeSet::new();
    for tracked in std::iter::once(&record.child).chain(record.pids.iter()) {
        if tracked.pid > 0
            && !tracked.lstart.is_empty()
            && seen.insert(tracked.pid)
            && lookup_lstart(tracked.pid).as_deref() == Some(tracked.lstart.as_str())
        {
            plan.pids.push(tracked.pid);
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use regex::Regex;

    use super::*;

    #[derive(Clone, Debug)]
    enum Sexp {
        Atom(String),
        Str(String),
        RegexStr(String),
        List(Vec<Sexp>),
    }

    fn parse_sexps(input: &str) -> Vec<Sexp> {
        let bytes = input.as_bytes();
        let mut i = 0;
        let mut out = Vec::new();
        while i < bytes.len() {
            skip_ws(bytes, &mut i);
            if i < bytes.len() {
                out.push(parse_one(bytes, &mut i));
            }
        }
        out
    }

    fn skip_ws(b: &[u8], i: &mut usize) {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    }

    fn parse_one(b: &[u8], i: &mut usize) -> Sexp {
        skip_ws(b, i);
        if b[*i] == b'(' {
            *i += 1;
            let mut items = Vec::new();
            loop {
                skip_ws(b, i);
                assert!(*i < b.len(), "unclosed sexp");
                if b[*i] == b')' {
                    *i += 1;
                    break;
                }
                items.push(parse_one(b, i));
            }
            Sexp::List(items)
        } else if b[*i] == b'#' && *i + 1 < b.len() && b[*i + 1] == b'"' {
            *i += 2;
            let mut s = String::new();
            while *i < b.len() {
                if b[*i] == b'\\' && *i + 1 < b.len() && b[*i + 1] == b'"' {
                    s.push('"');
                    *i += 2;
                } else if b[*i] == b'"' {
                    *i += 1;
                    break;
                } else {
                    s.push(b[*i] as char);
                    *i += 1;
                }
            }
            Sexp::RegexStr(s)
        } else if b[*i] == b'"' {
            *i += 1;
            let mut s = String::new();
            while *i < b.len() {
                if b[*i] == b'\\' && *i + 1 < b.len() {
                    *i += 1;
                    s.push(b[*i] as char);
                    *i += 1;
                } else if b[*i] == b'"' {
                    *i += 1;
                    break;
                } else {
                    s.push(b[*i] as char);
                    *i += 1;
                }
            }
            Sexp::Str(s)
        } else {
            let start = *i;
            while *i < b.len() && !b[*i].is_ascii_whitespace() && b[*i] != b'(' && b[*i] != b')' {
                *i += 1;
            }
            Sexp::Atom(std::str::from_utf8(&b[start..*i]).unwrap().to_owned())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Decision {
        Allow,
        Deny,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum FsOp {
        ReadData,
        ReadMetadata,
        WriteData,
        WriteUnlink,
        MapExec,
        Link,
        Ioctl,
    }

    fn rule_matches_op(rule_op: &str, query: FsOp) -> bool {
        match rule_op {
            "default" => true,
            "file-read*" => matches!(query, FsOp::ReadData | FsOp::ReadMetadata),
            "file-read-data" => query == FsOp::ReadData,
            "file-read-metadata" => query == FsOp::ReadMetadata,
            "file-write*" => matches!(query, FsOp::WriteData | FsOp::WriteUnlink),
            "file-write-data" => query == FsOp::WriteData,
            "file-write-unlink" => query == FsOp::WriteUnlink,
            "file-map-executable" => query == FsOp::MapExec,
            "file-link" => query == FsOp::Link,
            "file-ioctl" => query == FsOp::Ioctl,
            _ => false,
        }
    }

    fn filter_matches_fs(filter: &Sexp, path: &str, has_pty_ext: bool) -> bool {
        let Sexp::List(items) = filter else {
            return false;
        };
        let Some(Sexp::Atom(kind)) = items.first() else {
            return false;
        };
        match kind.as_str() {
            "literal" => matches!(items.get(1), Some(Sexp::Str(s)) if s == path),
            "subpath" => match items.get(1) {
                Some(Sexp::Str(base)) => {
                    let base = base.trim_end_matches('/');
                    path == base || path.starts_with(&format!("{base}/"))
                }
                _ => false,
            },
            "regex" => match items.get(1) {
                Some(Sexp::RegexStr(pat)) => {
                    let re = Regex::new(pat).unwrap_or_else(|e| panic!("bad regex {pat}: {e}"));
                    re.is_match(path)
                }
                _ => false,
            },
            "extension" => matches!(items.get(1), Some(Sexp::Str(e)) if e == "com.apple.sandbox.pty" && has_pty_ext),
            "require-all" => items[1..].iter().all(|f| filter_matches_fs(f, path, has_pty_ext)),
            _ => false,
        }
    }

    fn eval_fs(profile: &str, op: FsOp, path: &str, has_pty_ext: bool) -> Decision {
        let sexps = parse_sexps(profile);
        let mut decision = Decision::Deny;
        for sexp in &sexps {
            let Sexp::List(items) = sexp else { continue };
            let Some(Sexp::Atom(head)) = items.first() else { continue };
            let action = match head.as_str() {
                "allow" => Decision::Allow,
                "deny" => Decision::Deny,
                _ => continue,
            };
            let mut ops = Vec::new();
            let mut filters = Vec::new();
            for item in &items[1..] {
                match item {
                    Sexp::Atom(a) => ops.push(a.as_str()),
                    Sexp::List(_) => filters.push(item),
                    _ => {}
                }
            }
            if !ops.iter().any(|o| rule_matches_op(o, op)) {
                continue;
            }
            let matched = if filters.is_empty() {
                true
            } else {
                filters.iter().any(|f| filter_matches_fs(f, path, has_pty_ext))
            };
            if matched {
                decision = action;
            }
        }
        decision
    }

    fn validate_network_endpoints(profile: &str) {
        let sexps = parse_sexps(profile);
        for sexp in &sexps {
            validate_sexp_net(sexp);
        }
    }

    fn validate_sexp_net(sexp: &Sexp) {
        let Sexp::List(items) = sexp else { return };
        if let (Some(Sexp::Atom(dir)), Some(Sexp::Atom(proto)), Some(Sexp::Str(addr))) =
            (items.first(), items.get(1), items.get(2))
            && (dir == "remote" || dir == "local")
            && (proto == "tcp" || proto == "udp" || proto == "ip")
        {
            let host = addr.split(':').next().unwrap_or("");
            assert!(
                host == "localhost" || host == "*",
                "invalid SBPL network host in {addr:?}"
            );
        }
        for item in items {
            validate_sexp_net(item);
        }
    }

    #[test]
    fn sbpl_escaping_handles_quotes_backslashes_and_rejects_control_chars() {
        assert_eq!(escape_sbpl(Path::new("/tmp/a\"b\\c")).unwrap(), r#""/tmp/a\"b\\c""#);
        assert_eq!(
            escape_sbpl(Path::new("/Users/ada/my project")).unwrap(),
            r#""/Users/ada/my project""#
        );
        assert!(escape_sbpl(Path::new("/tmp/bad\n(allow default)")).is_err());
        assert!(escape_sbpl(Path::new("/tmp/bad\r")).is_err());
        assert!(escape_sbpl(Path::new("/tmp/bad\0x")).is_err());
        assert!(escape_sbpl(Path::new("")).is_err());
        let re = escape_sbpl_ci_regex(Path::new("/repo/.git/config"), false).unwrap();
        let pat = re.strip_prefix("#\"").unwrap().strip_suffix('"').unwrap();
        let compiled = Regex::new(pat).unwrap();
        assert!(compiled.is_match("/repo/.git/config"));
        assert!(compiled.is_match("/REPO/.GIT/Config"));
        assert!(!compiled.is_match("/repo/.git/config2"));
    }

    #[test]
    fn evaluator_verifies_stardust_data_worktree_git_case_hardlink_and_pty_rules() {
        let data = PathBuf::from("/Users/ada/Library/Application Support/stardust");
        let worktree = data.join("worktrees/w1");
        let repo = PathBuf::from("/Users/ada/projects/app");
        let common = repo.join(".git");
        let git_dir = common.join("worktrees/w1");
        let policy = SeatbeltPolicy {
            broad_deny_subpaths: vec![
                PathBuf::from("/Users/ada"),
                PathBuf::from("/Users/ada/Library/Keychains"),
                data.clone(),
                data.join("cuentas"),
                PathBuf::from("/private/tmp"),
                PathBuf::from("/private/var/folders"),
                repo.clone(),
                common.clone(),
            ],
            read_subpaths: vec![
                PathBuf::from("/opt/homebrew"),
                common.join("objects"),
                common.join("refs"),
                git_dir.clone(),
            ],
            write_subpaths: vec![
                worktree.clone(),
                PathBuf::from("/private/tmp/sd-501/123-0/t"),
                data.join("cuentas/claude/.anthropic"),
            ],
            protected_no_read_literals: vec![
                data.join("stardust.sock"),
                data.join("external.sock"),
                data.join("stardust.db"),
                common.join("config"),
                git_dir.join("config.worktree"),
            ],
            protected_no_read_subpaths: vec![common.join("hooks"), common.join("modules")],
            protected_no_write_literals: vec![worktree.join(".git")],
            protected_no_write_subpaths: vec![common.clone(), git_dir.clone()],
            protected_no_unlink_literals: vec![worktree.clone()],
            unix_socket_subpath: Some(PathBuf::from("/private/tmp/sd-501/123-0/t")),
            proxy_ports: Some((45100, 45101)),
            publish_port: Some(3000),
            ..Default::default()
        };
        let profile = render(&policy).unwrap();
        validate_network_endpoints(&profile);
        assert!(!profile.contains("127.0.0.1:"));
        assert!(!profile.contains("com.apple.SecurityServer"));
        assert!(!profile.contains("com.apple.securityd"));
        assert!(!profile.contains("com.apple.secd"));

        assert_eq!(eval_fs(&profile, FsOp::ReadData, "/", false), Decision::Allow);
        assert_eq!(eval_fs(&profile, FsOp::ReadMetadata, "/Users/ada", false), Decision::Allow);
        assert_eq!(eval_fs(&profile, FsOp::ReadData, "/Users/ada", false), Decision::Deny);
        assert_eq!(
            eval_fs(&profile, FsOp::ReadData, "/Users/ada/.ssh/id_ed25519", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::ReadData,
                "/Users/ada/Library/Application Support/stardust/stardust.db",
                false
            ),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::ReadData,
                "/Users/ada/Library/Application Support/stardust/STARDUST.SOCK",
                false
            ),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::ReadData,
                "/Users/ada/Library/Application Support/stardust/cuentas/codex/auth.json",
                false
            ),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::WriteData,
                "/Users/ada/Library/Application Support/stardust/cuentas/claude/.anthropic/tok",
                false
            ),
            Decision::Allow
        );

        assert_eq!(
            eval_fs(
                &profile,
                FsOp::WriteData,
                "/Users/ada/Library/Application Support/stardust/worktrees/w1/src/main.rs",
                false
            ),
            Decision::Allow
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::WriteUnlink,
                "/Users/ada/Library/Application Support/stardust/worktrees/w1",
                false
            ),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(
                &profile,
                FsOp::WriteData,
                "/Users/ada/Library/Application Support/stardust/worktrees/w1/.GIT",
                false
            ),
            Decision::Deny
        );

        assert_eq!(
            eval_fs(&profile, FsOp::ReadData, "/Users/ada/projects/app/.env", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::ReadData, "/Users/ada/projects/app/.git/objects/ab/cd", false),
            Decision::Allow
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteData, "/Users/ada/projects/app/.git/objects/ab/cd", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::ReadData, "/Users/ada/projects/app/.git/Config", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::ReadData, "/Users/ada/projects/app/.git/HOOKS/pre-commit", false),
            Decision::Deny
        );

        assert_eq!(eval_fs(&profile, FsOp::WriteData, "/dev/ptmx", false), Decision::Allow);
        assert_eq!(eval_fs(&profile, FsOp::Ioctl, "/dev/ttys003", false), Decision::Deny);
        assert_eq!(eval_fs(&profile, FsOp::ReadData, "/dev/ttys003", false), Decision::Deny);
        assert_eq!(eval_fs(&profile, FsOp::Ioctl, "/dev/ttys003", true), Decision::Allow);
        assert_eq!(eval_fs(&profile, FsOp::WriteData, "/dev/ttys003", true), Decision::Allow);

        assert_eq!(eval_fs(&profile, FsOp::ReadData, "/private/tmp/other", false), Decision::Deny);
        assert_eq!(
            eval_fs(&profile, FsOp::WriteData, "/private/tmp/sd-501/123-0/t/x.sock", false),
            Decision::Allow
        );
    }

    #[test]
    fn checkout_profile_blocks_rename_hardlink_and_case_while_allowing_commits() {
        let root = PathBuf::from("/Users/ada/projects/app");
        let common = root.join(".git");
        let git_dir = common.join("worktrees/x");
        let policy = SeatbeltPolicy {
            broad_deny_subpaths: vec![PathBuf::from("/Users/ada")],
            write_subpaths: vec![root.clone(), common.clone(), git_dir.clone()],
            protected_no_write_literals: vec![
                common.join("config"),
                common.join("commondir"),
                git_dir.join("commondir"),
                git_dir.join("config.worktree"),
            ],
            protected_no_write_subpaths: vec![common.join("hooks"), common.join("modules")],
            protected_no_unlink_literals: vec![
                root.clone(),
                common.clone(),
                common.join("worktrees"),
                git_dir.clone(),
            ],
            ..Default::default()
        };
        let profile = render(&policy).unwrap();

        assert_eq!(
            eval_fs(&profile, FsOp::WriteData, "/Users/ada/projects/app/.git/index.lock", false),
            Decision::Allow
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteUnlink, "/Users/ada/projects/app/.git/index.lock", false),
            Decision::Allow
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteUnlink, "/Users/ada/projects/app/.git", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteUnlink, "/Users/ada/projects/app/.git/worktrees/x", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteUnlink, "/Users/ada/projects/app/.git/WORKTREES/X", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::Link, "/Users/ada/projects/app/.git/config", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteData, "/Users/ada/projects/app/.git/Config", false),
            Decision::Deny
        );
        assert_eq!(
            eval_fs(&profile, FsOp::WriteData, "/Users/ada/projects/app/.git/HOOKS/pre-commit", false),
            Decision::Deny
        );
    }

    #[test]
    fn offline_profile_has_no_network_outbound_tcp_allows() {
        let profile = render(&SeatbeltPolicy::default()).unwrap();
        validate_network_endpoints(&profile);
        assert!(profile.contains("(deny network*)\n"));
        assert!(!profile.contains("(allow network-outbound"));
        assert!(!profile.contains("(allow network-bind"));
        assert!(!profile.contains("(allow network-inbound"));
    }

    #[test]
    fn mac_run_record_validates_boot_time_and_lstart_before_killing() {
        assert_eq!(
            parse_boottime_sec("{ sec = 1712345678, usec = 123456 } Mon Apr  5 10:00:00 2026"),
            Some("1712345678".into())
        );
        let record = MacRunRecord {
            boot_time: "1712345678".into(),
            pgid: TrackedPid { pid: 100, lstart: "Mon Dec 31 10:00:01 2026".into() },
            child: TrackedPid { pid: 101, lstart: "Mon Dec 31 10:00:02 2026".into() },
            pids: vec![
                TrackedPid { pid: 101, lstart: "Mon Dec 31 10:00:02 2026".into() },
                TrackedPid { pid: 102, lstart: "Mon Dec 31 10:00:03 2026".into() },
            ],
            staging: Some(PathBuf::from("/tmp/staging")),
            temp_root: Some(PathBuf::from("/private/tmp/sd-501/100-0")),
        };
        let encoded = format_runfile(&record);
        let parsed = parse_runfile(&encoded);
        assert_eq!(parsed, record);

        let rebooted = plan_kills(&parsed, Some("1799999999"), |_| {
            Some("Mon Dec 31 10:00:01 2026".into())
        });
        assert_eq!(rebooted, KillPlan::default());

        let partial = plan_kills(&parsed, Some("1712345678"), |pid| match pid {
            100 => Some("Mon Dec 31 12:00:00 2026".into()),
            101 => Some("Mon Dec 31 10:00:02 2026".into()),
            102 => Some("Mon Dec 31 19:00:00 2026".into()),
            _ => None,
        });
        assert_eq!(partial.pgid, None);
        assert_eq!(partial.pids, vec![101]);

        let exact = plan_kills(&parsed, Some("1712345678"), |pid| match pid {
            100 => Some("Mon Dec 31 10:00:01 2026".into()),
            101 => Some("Mon Dec 31 10:00:02 2026".into()),
            102 => Some("Mon Dec 31 10:00:03 2026".into()),
            _ => None,
        });
        assert_eq!(exact.pgid, Some(100));
        assert_eq!(exact.pids, vec![101, 102]);
    }
}
