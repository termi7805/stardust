use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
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

const SYSTEM_LINKS: &[&str] = &["/etc", "/var"];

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
    out.push_str("(allow ipc-posix-shm-read-data (ipc-posix-name-prefix \"apple.cfprefs.\"))\n");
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
    for dir in ancestors.iter().map(PathBuf::as_path).chain(SYSTEM_LINKS.iter().map(Path::new)) {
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
        out.push_str(&format!(
            "(allow network-outbound (remote unix-socket (subpath {escaped})))\n"
        ));
    }
    if let Some((http_port, socks_port)) = policy.proxy_ports {
        for port in [http_port, socks_port] {
            out.push_str(&format!("(allow network-outbound (remote tcp \"localhost:{port}\"))\n"));
        }
    }
    if let Some(port) = policy.publish_port {
        out.push_str(&format!("(allow network-bind (local tcp \"*:{port}\"))\n"));
        out.push_str(&format!("(allow network-inbound (local tcp \"localhost:{port}\"))\n"));
    }

    Ok(out)
}

pub const INNER_BOOT: &str = r#"marker=$1; shift; printf '1\n' > "$marker"; exec "$@""#;

pub const WATCHDOG_SCRIPT: &str = r#"
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
LC_ALL=C
export LC_ALL

exec 8<&0
exec 9>&2
exec 2>/dev/null

profile=$1
status=$2
runfile=$3
marker=$4
staging=$5
mem_kb=$6
max_tasks=$7
timeout_s=$8
sandbox_exec=$9
shift 9
liveness_fifo=$1
boot_time=$2
temp_root=$3
agent_env=$4
run_tag=$5
daemon_pid=$6
daemon_lstart=$7
shift 7

PS=/bin/ps
[ -x "$PS" ] || PS=/usr/bin/ps
AWK=/usr/bin/awk
[ -x "$AWK" ] || AWK=/bin/awk
CAT=/bin/cat
[ -x "$CAT" ] || CAT=/usr/bin/cat
ID=/usr/bin/id
[ -x "$ID" ] || ID=/bin/id

ulimit -c 0 2>/dev/null || :
pgid=$$
pgid_lstart=$(LC_ALL=C "$PS" -p "$pgid" -o lstart= 2>/dev/null | "$AWK" '{$1=$1; print}')
tracked=""
tracked_lines=""
child=""
child_lstart=""
watcher=""
sleep_pid=""

find_tagged() {
    if [ -d /proc/self ]; then
        for ef in /proc/[0-9]*/environ; do
            p=${ef#/proc/}
            p=${p%/environ}
            [ "$p" = "$$" ] && continue
            if grep -a -F -q "STARDUST_RUN_TAG=$run_tag" "$ef" 2>/dev/null; then
                printf '%s\n' "$p"
            fi
        done | "$AWK" '{ out = (out == "" ? $1 : out "," $1) } END { print out }'
    else
        LC_ALL=C "$PS" -Eww -u "$("$ID" -u)" -o pid=,command= 2>/dev/null | "$AWK" -v k="STARDUST_RUN_TAG" -v v="$run_tag" -v self="$$" '
        BEGIN { needle = k "=" v }
        $1 != self && index($0, needle) > 0 {
            out = (out == "" ? $1 : out "," $1)
        }
        END { print out }'
    fi
}

collect_tree() {
    LC_ALL=C "$PS" -axo pid=,ppid=,pgid=,rss=,lstart= 2>/dev/null | "$AWK" -v root="$1" -v pg="$2" -v prev="$3" -v extra="$4" -v self="$$" -v wpid="$watcher" '
    BEGIN {
        n = split(prev, a, ",")
        for (i = 1; i <= n; i++) if (a[i] != "") seen[a[i]] = 1
        m = split(extra, b, ",")
        for (i = 1; i <= m; i++) if (b[i] != "") seen[b[i]] = 1
        if (root != "") seen[root] = 1
    }
    {
        pid[NR] = $1; ppid[NR] = $2; pgid_arr[NR] = $3; rss[NR] = $4
        lstart[NR] = $5 " " $6 " " $7 " " $8 " " $9
        if ($3 == pg && $1 != self && $1 != wpid && $2 != wpid) seen[$1] = 1
    }
    END {
        changed = 1
        while (changed) {
            changed = 0
            for (i = 1; i <= NR; i++) {
                if ((ppid[i] in seen) && !(pid[i] in seen) && pid[i] != self && pid[i] != wpid) {
                    seen[pid[i]] = 1
                    changed = 1
                }
            }
        }
        delete seen[self]
        if (wpid != "") delete seen[wpid]
        total_rss = 0
        count = 0
        list = ""
        records = ""
        for (i = 1; i <= NR; i++) {
            if (pid[i] in seen) {
                total_rss += rss[i]
                count++
                list = (list == "" ? pid[i] : list "," pid[i])
                records = records "pid\t" pid[i] "\t" lstart[i] "\n"
            }
        }
        printf "%d %d %s\n%s", count, total_rss, list, records
    }'
}

save_runfile() {
    tmpf="${runfile}.tmp"
    {
        printf 'boot\t%s\n' "$boot_time"
        printf 'tag\t%s\n' "$run_tag"
        [ -n "$pgid_lstart" ] && printf 'pgid\t%s\t%s\n' "$pgid" "$pgid_lstart"
        [ -n "$child" ] && [ -n "$child_lstart" ] && printf 'child\t%s\t%s\n' "$child" "$child_lstart"
        printf 'staging\t%s\n' "$staging"
        [ -n "$temp_root" ] && printf 'temp\t%s\n' "$temp_root"
        [ -n "$tracked_lines" ] && printf '%s' "$tracked_lines"
    } > "$tmpf" && mv -f "$tmpf" "$runfile"
}

kill_children() {
    [ -n "$sleep_pid" ] && kill -9 "$sleep_pid" 2>/dev/null || :
    tagged_now=$(find_tagged)
    all_pids="$tracked,$tagged_now,$child"
    for p in $(printf '%s' "$all_pids" | tr ',' ' '); do
        [ -n "$p" ] && [ "$p" != "$$" ] && [ "$p" != "$watcher" ] && kill -9 "$p" 2>/dev/null || :
    done
    [ -n "$watcher" ] && kill -9 "$watcher" 2>/dev/null || :
}

kill_all() {
    kill_children
    kill -9 -- -"$pgid" 2>/dev/null || :
}

daemon_dead() {
    printf '{"killed":"daemon"}\n' >> "$status"
    kill_children
    rm -f "$runfile" "${runfile}.tmp"
    rm -rf "$staging"
    [ -n "$temp_root" ] && rm -rf "$temp_root"
    kill -9 -- -"$pgid" 2>/dev/null || :
    exit 137
}

trap daemon_dead USR1

(
    exec 8<&- 9>&-
    "$CAT" < "$liveness_fifo" >/dev/null 2>&1
    kill -USR1 "$$" 2>/dev/null || :
) &
watcher=$!

(
    exec 0<&8 2>&9 8<&- 9>&-
    . "$agent_env"
    exec "$sandbox_exec" -f "$profile" -- "$@"
) &
child=$!
exec 8<&- 9>&-

child_lstart=$(LC_ALL=C "$PS" -p "$child" -o lstart= 2>/dev/null | "$AWK" '{$1=$1; print}')
tracked="$child"
[ -n "$child_lstart" ] && tracked_lines=$(printf 'pid\t%s\t%s\n' "$child" "$child_lstart")
save_runfile
printf '{"child-pid":%s}\n' "$child" >> "$status"

if [ -n "$daemon_pid" ] && [ -n "$daemon_lstart" ]; then
    cur_daemon=$(LC_ALL=C "$PS" -p "$daemon_pid" -o lstart= 2>/dev/null | "$AWK" '{$1=$1; print}')
    if [ "$cur_daemon" != "$daemon_lstart" ]; then
        daemon_dead
    fi
fi

start=$(date +%s)
while kill -0 "$child" 2>/dev/null; do
    now=$(date +%s)
    if [ $((now - start)) -ge "$timeout_s" ]; then
        printf '{"killed":"timeout"}\n' >> "$status"
        kill_all
        exit 137
    fi
    tagged_now=$(find_tagged)
    raw=$(collect_tree "$child" "$pgid" "$tracked" "$tagged_now")
    header=$(printf '%s\n' "$raw" | head -n 1)
    body=$(printf '%s\n' "$raw" | tail -n +2)
    set -- $header
    count=${1:-0}
    rss=${2:-0}
    new_list=${3:-}
    if [ -n "$new_list" ]; then
        tracked="$new_list"
        tracked_lines="$body
"
        save_runfile
    fi
    if [ "$mem_kb" -gt 0 ] && [ "$rss" -gt "$mem_kb" ]; then
        printf '{"oom":true}\n' >> "$status"
        kill_all
        exit 137
    fi
    if [ "$max_tasks" -gt 0 ] && [ "$count" -gt "$max_tasks" ]; then
        printf '{"tasks":true}\n' >> "$status"
        kill_all
        exit 137
    fi
    sleep 0.15 &
    sleep_pid=$!
    wait "$sleep_pid" 2>/dev/null || :
    sleep_pid=""
done

wait "$child"
rc=$?
printf '{"exit-code":%s}\n' "$rc" >> "$status"
kill_children
exit "$rc"
"#;

pub fn format_env_script(env: &BTreeMap<String, OsString>) -> Result<String> {
    let mut out = String::new();
    if !env.contains_key("LC_ALL") {
        out.push_str("unset LC_ALL\n");
    }
    for (key, value) in env {
        let valid_key =
            key.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
        ensure!(
            valid_key && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            Problem::SandboxFailed
        );
        let text = value.to_str().because(Problem::SandboxFailed)?;
        ensure!(!text.bytes().any(|b| b == 0), Problem::SandboxFailed);
        let escaped = text.replace('\'', "'\\''");
        out.push_str(&format!("export {key}='{escaped}'\n"));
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
    pub tag: String,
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
    if !record.tag.is_empty() {
        out.push_str(&format!("tag\t{}\n", record.tag));
    }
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
            "tag" => record.tag = rest.trim().to_owned(),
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
            "extension" => {
                matches!(items.get(1), Some(Sexp::Str(e)) if e == "com.apple.sandbox.pty" && has_pty_ext)
            }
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
            assert!(host == "localhost" || host == "*", "invalid SBPL network host in {addr:?}");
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

    #[cfg(unix)]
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
        for link in ["/etc", "/var"] {
            assert_eq!(eval_fs(&profile, FsOp::ReadMetadata, link, false), Decision::Allow);
            for op in [FsOp::ReadData, FsOp::WriteData, FsOp::WriteUnlink, FsOp::Link] {
                assert_eq!(eval_fs(&profile, op, link, false), Decision::Deny);
            }
        }
        for hidden in ["/var/log", "/private/var/log", "/private/var/folders/x", "/tmp"] {
            assert_eq!(eval_fs(&profile, FsOp::ReadMetadata, hidden, false), Decision::Deny);
        }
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
            eval_fs(
                &profile,
                FsOp::ReadData,
                "/Users/ada/projects/app/.git/HOOKS/pre-commit",
                false
            ),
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

    #[cfg(unix)]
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
            eval_fs(
                &profile,
                FsOp::WriteData,
                "/Users/ada/projects/app/.git/HOOKS/pre-commit",
                false
            ),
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
            tag: "sd-100-0-abc".into(),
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

        let rebooted =
            plan_kills(&parsed, Some("1799999999"), |_| Some("Mon Dec 31 10:00:01 2026".into()));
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

    #[test]
    fn env_script_quotes_safely_and_rejects_invalid_keys() {
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), OsString::from("/custom/bin:/usr/bin"));
        env.insert("API_KEY".into(), OsString::from("a'b$c`d\ne"));
        let script = format_env_script(&env).unwrap();
        assert!(script.starts_with("unset LC_ALL\n"));
        assert!(script.contains("export API_KEY='a'\\''b$c`d\ne'\n"));
        assert!(script.contains("export PATH='/custom/bin:/usr/bin'\n"));

        let mut bad = BTreeMap::new();
        bad.insert("BAD;KEY".into(), OsString::from("1"));
        assert!(format_env_script(&bad).is_err());
        let mut bad2 = BTreeMap::new();
        bad2.insert("1NUM".into(), OsString::from("1"));
        assert!(format_env_script(&bad2).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watchdog_works_in_dash_and_bash_posix() {
        use std::{
            fs,
            io::Write,
            os::unix::{fs::PermissionsExt, process::CommandExt},
            process::{Command, Stdio},
            time::{Duration, Instant},
        };

        let mut shells: Vec<Vec<&str>> = Vec::new();
        if Path::new("/bin/dash").is_file() {
            shells.push(vec!["/bin/dash"]);
        }
        if Path::new("/bin/bash").is_file() {
            shells.push(vec!["/bin/bash", "--posix"]);
        }
        assert!(!shells.is_empty(), "need dash or bash");

        let alive_by_mark = |mark: &str| -> usize {
            fs::read_dir("/proc")
                .unwrap()
                .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
                .filter(|cmd| String::from_utf8_lossy(cmd).contains(mark))
                .count()
        };

        let wait_gone = |mark: &str| {
            let start = Instant::now();
            while alive_by_mark(mark) > 0 {
                assert!(start.elapsed() < Duration::from_secs(10), "process survived: {mark}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };

        let run_case = |shell: &[&str],
                        mem_kb: u64,
                        max_tasks: u32,
                        timeout_s: u64,
                        stdin_data: Option<&[u8]>,
                        close_fifo_after_ms: Option<u64>,
                        cmd: &str| {
            let dir = tempfile::tempdir().unwrap();
            let staging = dir.path().join("staging");
            let tmp = dir.path().join("tmp");
            fs::create_dir_all(&staging).unwrap();
            fs::create_dir_all(&tmp).unwrap();
            let watchdog = staging.join("watchdog.sh");
            let fake_sb = staging.join("fake-sb.sh");
            let profile = staging.join("profile.sb");
            let status = staging.join("status.json");
            let runfile = dir.path().join("run.run");
            let marker = tmp.join("started");
            let agent_env = staging.join("agent.env");
            let fifo = staging.join("liveness.fifo");

            fs::write(&watchdog, WATCHDOG_SCRIPT).unwrap();
            fs::set_permissions(&watchdog, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(&fake_sb, "#!/bin/sh\nshift 3\nexec \"$@\"\n").unwrap();
            fs::set_permissions(&fake_sb, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(&profile, "(version 1)\n").unwrap();
            fs::write(&status, "").unwrap();

            static CASE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = CASE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tag = format!("sd-test-{}-{seq}", std::process::id());
            let mut env = BTreeMap::new();
            env.insert("PATH".into(), OsString::from("/usr/bin:/bin"));
            env.insert("STARDUST_RUN_TAG".into(), OsString::from(&tag));
            env.insert("AGENT_ONLY".into(), OsString::from("yes-secret"));
            fs::write(&agent_env, format_env_script(&env).unwrap()).unwrap();

            assert!(
                Command::new("mkfifo").args(["-m", "600"]).arg(&fifo).status().unwrap().success()
            );
            let r_dummy = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
                .unwrap();
            let w_live = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            drop(r_dummy);

            let mut c = Command::new(shell[0]);
            c.env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("LC_ALL", "C")
                .args(&shell[1..])
                .arg(&watchdog)
                .arg(&profile)
                .arg(&status)
                .arg(&runfile)
                .arg(&marker)
                .arg(&staging)
                .arg(mem_kb.to_string())
                .arg(max_tasks.to_string())
                .arg(timeout_s.to_string())
                .arg(&fake_sb)
                .arg(&fifo)
                .arg("boot1")
                .arg(&tmp)
                .arg(&agent_env)
                .arg(&tag)
                .arg("")
                .arg("")
                .args(["/bin/sh", "-c", INNER_BOOT, "sh"])
                .arg(&marker)
                .args(["/bin/sh", "-c", cmd])
                .stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);

            let mut child = c.spawn().unwrap();
            if let Some(bytes) = stdin_data {
                let mut stdin = child.stdin.take().unwrap();
                stdin.write_all(bytes).unwrap();
                drop(stdin);
            }
            if let Some(ms) = close_fifo_after_ms {
                let start = Instant::now();
                while !marker.exists() && start.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::thread::sleep(Duration::from_millis(ms));
                drop(w_live);
            } else {
                std::thread::spawn(move || {
                    let _keep = w_live;
                    std::thread::sleep(Duration::from_secs(30));
                });
            }
            let out = child.wait_with_output().unwrap();
            let status_text = fs::read_to_string(&status).unwrap_or_default();
            let staging_exists = staging.exists();
            let runfile_exists = runfile.exists();
            let tmp_exists = tmp.exists();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
                status_text,
                staging_exists,
                runfile_exists,
                tmp_exists,
            )
        };

        use std::os::unix::fs::OpenOptionsExt;

        for shell in &shells {
            let (code, stdout, stderr, status, _, _, _) = run_case(
                shell,
                0,
                0,
                10,
                Some(b"hola-stdin\n"),
                None,
                r#"read line; printf 'got:%s:%s\n' "$line" "$AGENT_ONLY"; printf 'agent-err\n' >&2; exit 7"#,
            );
            assert_eq!(code, Some(7), "{shell:?}: stdout={stdout:?} stderr={stderr:?}");
            assert_eq!(stdout, "got:hola-stdin:yes-secret\n", "{shell:?}");
            assert_eq!(stderr, "agent-err\n", "{shell:?}");
            assert!(status.contains("\"exit-code\":7"), "{shell:?}: {status}");

            let mark_det = format!("73101.{}", std::process::id());
            let (code, stdout, stderr, _, _, _, _) = run_case(
                shell,
                0,
                0,
                10,
                None,
                None,
                &format!(
                    "(setsid sleep {mark_det} </dev/null >/dev/null 2>&1 &); sleep 0.2; echo ok"
                ),
            );
            assert_eq!(code, Some(0), "{shell:?}");
            assert_eq!(stdout, "ok\n", "{shell:?}");
            assert_eq!(stderr, "", "{shell:?}: stderr leaked: {stderr:?}");
            wait_gone(&mark_det);

            let mark_to = format!("73102.{}", std::process::id());
            let (_, _, stderr, status, _, _, _) = run_case(
                shell,
                0,
                0,
                1,
                None,
                None,
                &format!("(setsid sleep {mark_to} </dev/null >/dev/null 2>&1 &); sleep {mark_to}"),
            );
            assert!(status.contains("\"killed\":\"timeout\""), "{shell:?}: {status}");
            assert!(!stderr.contains("Killed"), "{shell:?}: {stderr:?}");
            wait_gone(&mark_to);

            let (_, _, _, status, _, _, _) = run_case(
                shell,
                8 * 1024,
                0,
                10,
                None,
                None,
                "python3 -c 'x = bytearray(40 << 20); import time; time.sleep(5)'",
            );
            assert!(status.contains("\"oom\":true"), "{shell:?}: {status}");

            let (_, _, _, status, _, _, _) = run_case(
                shell,
                0,
                4,
                10,
                None,
                None,
                "for i in 1 2 3 4 5 6; do sleep 10 & done; wait",
            );
            assert!(status.contains("\"tasks\":true"), "{shell:?}: {status}");

            let mark_dead = format!("73103.{}", std::process::id());
            let (_, _, stderr, _, staging_exists, runfile_exists, tmp_exists) = run_case(
                shell,
                0,
                0,
                15,
                None,
                Some(200),
                &format!(
                    "(setsid sleep {mark_dead} </dev/null >/dev/null 2>&1 &); sleep {mark_dead}"
                ),
            );
            assert!(!stderr.contains("Killed"), "{shell:?}: {stderr:?}");
            assert!(!staging_exists && !runfile_exists && !tmp_exists, "{shell:?}: leftovers");
            wait_gone(&mark_dead);
        }
    }
}
