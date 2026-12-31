# Sandbox Design for macOS and Native Windows

This document compares the Linux sandbox (`runtime/src/sandbox/linux.rs`) against the macOS (`runtime/src/sandbox/macos.rs`) and native Windows (`runtime/src/sandbox/windows.rs`) sandboxes, threat by threat, following [security.md](./security.md).

Both new sandboxes obey three non-negotiable rules:
1. **Fail closed.** If any isolation primitive, policy file, proxy, AppContainer profile, Job Object, ACL, or git safety check cannot be applied, nothing starts and the error names the failing part. There is never a fallback to running unsandboxed.
2. **No code signing, no kernel drivers, no paid entitlements, no administrator permissions.** Everything runs as a normal user. Where a feature cannot be provided safely without elevation (such as publishing a host loopback port out of a Windows AppContainer without exposing all host loopback services), Stardust isolates that gap, documents it, and fails closed.
3. **No WSL on Windows.** The Windows sandbox runs native Win32 tools and agents directly on Windows.

---

## Architecture overview

### Shared virtual-path seam (`runtime/src/sandbox/paths.rs`)

Linux uses `bwrap` bind mounts to place generated scripts, git input files, excludes files, base objects, private `HOME`, private `/tmp`, and persistent session folders at fixed virtual paths (`/run/stardust/orden`, `/run/stardust/entrada`, `/run/stardust/excludes`, `/base-objects`, `$HOME`, `/tmp`).

macOS and Windows have no unprivileged per-process mount namespaces. A small shared seam (`PathMap` in `runtime/src/sandbox/paths.rs` plus high-level `Sandbox` methods) abstracts this for every caller (`run.rs`, `task.rs`, `query.rs`, `session/mod.rs`, `git.rs`):

| Concept | Linux (`Mounted`) | macOS / Windows (`Direct`) |
| --- | --- | --- |
| Staged read-only files (`orden`, `entrada`, `excludes`) | Tempfile `--ro-bind` to `/run/stardust/<name>` | Read-only file inside `<run-staging>/files/<name>` |
| Read-only host directory (`/base-objects`) | `--ro-bind <real> /base-objects` | Real host path granted read-only |
| Sandbox `HOME` | `tmpfs` over `tools.home` | Private `<run-staging>/home` |
| Sandbox `TMPDIR` / `TEMP` | `tmpfs` at `/tmp` | Private `<run-staging>/tmp` |
| Attachments | `--ro-bind <attachments>` | Read-only grant on `<attachments>` |
| Persistent session dirs (`kept`) | `--bind <own> <home>/<rel>` | Symlink (macOS) or directory junction (Windows) at `<run-staging>/home/<rel>` -> `<own>`, with RW grant on `<own>` |
| Account folder (`Mount`) | `--bind <src> <home>/<target>` with `--tmpfs` on `own` and `--ro-bind` on `fixed` | Shadow copy of non-`own`, non-`fixed` files into `<run-staging>/home/<target>`, private empty `own` dirs (or `kept` links), read-only `fixed` files, safe sync-back of modified regular files on exit |
| Shell wrapper | `/bin/sh` | `/bin/sh` (macOS), `powershell.exe` / `cmd.exe` (Windows) |

Linux behavior is unchanged.

---

## macOS design

### Primitives chosen
- **Filesystem & IPC & syscall-adjacent isolation:** Apple Seatbelt via `/usr/bin/sandbox-exec -f <profile>` with a generated `(version 1) (deny default)` SBPL profile. All paths are canonicalized (resolving `/tmp` -> `/private/tmp`, `/var` -> `/private/var`, `/etc` -> `/private/etc`, and user symlinks) and strictly escaped; paths with control characters or NULs are rejected before profile generation.
- **Network isolation:** Seatbelt cannot filter outbound IP connections by CIDR block. Therefore:
  - When `network == false` (internal `git.rs` operations), Seatbelt denies all networking (`(deny network*)`).
  - When `network == true`, Seatbelt denies all direct outbound connections and allows outbound TCP **only** to two ephemeral `127.0.0.1` ports owned by an in-process Stardust filtering proxy (`runtime/src/sandbox/proxy.rs`, supporting HTTP/HTTPS `CONNECT` and SOCKS5 `socks5h://`).
  - The sandbox receives `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` (upper and lower case), `NO_PROXY=""`, and `NODE_USE_ENV_PROXY=1`.
  - The proxy resolves DNS on the host, rejects any target that is or resolves to loopback (`127.0.0.0/8`, `::1`), private/LAN (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`), CGNAT (`100.64.0.0/10`), link-local (`169.254.0.0/16`, `fe80::/10`), multicast/unspecified (`0.0.0.0/8`, `224.0.0.0/3`, `::`, `ff00::/8`), IPv4-mapped IPv6 equivalents, or any local interface address of the host, and dials the validated IP directly (preventing DNS rebinding).
  - When `publish(port)` is set, Seatbelt additionally allows `network-bind` on `*:<port>` and `network-inbound` on `localhost:<port>` without opening outbound loopback to any other port.
  - Unix domain sockets are denied everywhere except inside the run's private `<run-staging>/tmp` directory, blocking `stardust.sock`, `external.sock`, `watch.sock`, Docker, and `SSH_AUTH_SOCK`.
- **Keychain & `/private/var/folders`:**
  - `~/Library/Keychains` is denied (the user's real `$HOME` is never readable).
  - Keychain Mach services (`com.apple.SecurityServer`, `com.apple.securityd.xpc`, `com.apple.secd`, `com.apple.security.agent`, `com.apple.CoreAuthentication.agent`) are **not** allowed. Only system root CA trust verification (`/System/Library/Keychains/SystemRootCertificates.keychain`, `/private/etc/ssl`, `com.apple.trustd.agent`) is permitted so HTTPS works without exposing user Keychain secrets.
  - `/private/var/folders` and `/private/tmp` are **not** globally readable or writable. Each run gets its own `<run-staging>/tmp` via `TMPDIR`, `TEMP`, `TMP`, and `DARWIN_USER_TEMP_DIR`, preventing cross-session leaks and access to other apps' temp files/sockets.
  - `file-read-metadata` is granted only on exact ancestor path literals (and system directories) rather than globally, so `getcwd()` / `realpath()` work while probing `~/.ssh` or other home paths returns `EPERM`.
- **Git isolation:**
  - In `worktree` mode, Stardust builds a read-only shadow `GIT_DIR` in `<run-staging>/git` linking `HEAD`, `objects`, `refs`, `packed-refs`, `reftable`, `shallow`, and `info` while substituting `safe_config` for `config` and `config.worktree`, and sets `GIT_DIR` and `GIT_WORK_TREE`. Seatbelt denies reading real `common/config`, `common/config.worktree`, `git_dir/config.worktree`, `common/logs`, `common/FETCH_HEAD`, `common/credentials`, `common/modules`, `common/hooks`, and the original checkout, and denies writing `<worktree>/.git`.
  - In `checkout` mode (user's own folder), `protect_git` runs identically to Linux and Seatbelt explicitly denies writing/deleting/renaming `commondir`, `hooks`, `modules`, `config`, `config.worktree`, foreign worktrees, and `.git`.
- **Process tree, daemon-death survival, and limits:**
  - The sandboxed command is launched by a dedicated host-side watchdog process in its own process group (`process_group(0)`), connected to the daemon by a `CLOEXEC` liveness pipe.
  - If the daemon stops the run, cancels, hits `timeout_secs`, or is killed with `SIGKILL`, EOF on the liveness pipe immediately triggers the watchdog to `SIGKILL` the process group **and** every tracked descendant PID/PGID (catching processes that called `setsid()`).
  - Active run metadata (PGID, PID, staging path) is recorded in `<private_dir>/<name>.run` so `cleanup_stale` kills leftovers and deletes stale staging directories on startup.
  - **Limits (honest accounting):** XNU ignores `RLIMIT_AS`, `RLIMIT_DATA`, and `RLIMIT_RSS`, and `RLIMIT_NPROC` is per-UID rather than per-sandbox. Therefore:
    - `RLIMIT_CORE` is set to `0` (no core dumps).
    - `RLIMIT_NPROC` is raised/capped only relative to current UID process count + `max_tasks` (never breaking normal desktop sessions).
    - The watchdog polls total tree RSS and process count every ~150 ms via `ps` and immediately `SIGKILL`s the entire tree if total RSS exceeds `memory_mb` or process count exceeds `max_tasks`, recording `"oom": true` or `"tasks": true` in the status file.
    - Time limits are enforced both by the daemon's Tokio timer and the watchdog's `timeout_secs + 60` ceiling.
- **Inherited FDs & environment:** `close_fds::set_fds_cloexec(3, &[])` under a spawn mutex, `env_clear()` on the launcher, explicit clean environment only.

---

## Native Windows design

### Evaluation of Windows primitives

| Primitive | Read isolation (`%USERPROFILE%`, sockets) | Write isolation | Network (loopback + LAN) | Credential Manager & Named Pipes | Admin needed? | Compatibility (Node, Git, agents) |
| --- | --- | --- | --- | --- | --- | --- |
| **LPAC** | Strongest (blocks even `ALL APPLICATION PACKAGES`) | Strongest | Kernel WFP (loopback + LAN blocked) | Isolated | No | Poor for CLI dev tools (`C:\Program Files`, Node, Git often lack LPAC ACEs) |
| **AppContainer** | Strong (user profile & Stardust data/sockets denied by default) | Strong (deny-by-default; explicit per-run SID ACLs only) | Kernel WFP: `0` caps = offline; `internetClient` = public internet only, **loopback & LAN blocked** | Isolated (empty locker; global named pipes blocked) | **No** (standard user `CreateAppContainerProfile`) | Native Win32 (`cmd`, `powershell`, `node`, `codex`, `opencode`, `agy`) works with targeted ACLs; MSYS2 (`sh.exe`/`bash.exe`) fails (`0xC0000022`); `git.exe`/`node` `GetFinalPathNameByHandleW` may hit Mount Manager limits |
| **Restricted Token (`WRITE_RESTRICTED`)** | **None** (can read `~/.ssh`, Stardust data, sockets, other repos!) | Write-only | **None** (full loopback & LAN access without admin WFP) | **None** (reads user Credential Manager & user named pipes) | No | High (including MSYS2) |
| **Restricted Token (full restricting SID)** | Strong (requires ACL grants like AppContainer) | Strong | **None** (loopback & LAN still open without admin WFP) | Weak (same logon session) | No (WFP needs Admin) | Similar ACL burden to AppContainer, without WFP or Credential Manager isolation |

**Choice: Per-run AppContainer + Job Object (created suspended) + Recorded/Reverted Minimal ACLs + Crash-Recovery Journal.**

Restricted tokens cannot satisfy Stardust's threat model (risks #2, #3, #14, #21) without Administrator privileges for WFP and separate logon accounts. Standard AppContainer satisfies read isolation, write isolation, socket hiding, Credential Manager isolation, named pipe isolation, UIPI isolation, and kernel WFP loopback/LAN isolation with **zero administrator permissions**.

### Components
1. **Per-run AppContainer profile (`CreateAppContainerProfile` / `DeleteAppContainerProfile`):**
   - Each run gets a unique moniker (`stardust.<name>`) and unique AppContainer SID (`S-1-15-2-...`).
   - `network == false`: zero capabilities (total WFP network block).
   - `network == true`: only `WinCapabilityInternetClientSid` (`S-1-15-3-1`). Private LAN (`privateNetworkClientServer`) is NOT granted, and no loopback exemption is added, so Windows Filtering Platform blocks both host loopback and LAN/VPN subnets at the kernel level.
   - `publish(port)`: **fails closed** on Windows with `Problem::PublishUnavailable`. Accepting connections from host `127.0.0.1` into an AppContainer requires `NetworkIsolationSetAppContainerConfig` (Administrator privileges) and exempts the entire host loopback interface, violating Risk #14.
2. **Job Object (created suspended, assigned before execution):**
   - `CreateJobObjectW` configured with:
     - `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (closing the job handle or daemon death/crash immediately terminates every process in the tree at the kernel level; no `BREAKAWAY_OK` flag is set).
     - `JOB_OBJECT_LIMIT_JOB_MEMORY` = `memory_mb * 1024 * 1024` (true kernel-enforced tree-wide commit limit).
     - `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` = `max_tasks` (true kernel-enforced tree-wide active process limit).
     - `JOB_OBJECT_UILIMIT_READCLIPBOARD | WRITECLIPBOARD | DESKTOP | EXITWINDOWS | GLOBALATOMS | HANDLES | SYSTEMPARAMETERS | DISPLAYSETTINGS`.
   - `CreateProcessW` is called with `CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT`, passing:
     - `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (AppContainer SID + capabilities).
     - `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` (whitelisting ONLY the 3 stdio handles; `bInheritHandles = TRUE` inherits nothing else from the daemon).
   - `AssignProcessToJobObject` runs while the primary thread is suspended; if it fails, `TerminateProcess` is called immediately and the spawn fails closed. Only after assignment succeeds is `ResumeThread` called.
3. **Minimal, recorded, reverted, crash-recoverable ACL plan (`runtime/src/sandbox/windows/acl.rs`):**
   - **Pre-validation (fail closed):** Rejects UNC paths (`\\server\share`, `\\?\UNC\...`, `\\wsl$\...`, `\\wsl.localhost\...`), rejects any reparse point / junction / symlink on the repository, worktree, `.git`, `commondir`, `hooks`, `modules`, `config`, `config.worktree`, `worktrees`, or staging directories.
   - **Journal-first protocol:** Before touching any DACL on any user folder, Stardust writes the complete planned list of `(path, sid_string)` entries to `<private_dir>/acl-<name>.json` and flushes it to disk.
   - **Minimal grants:**
     - Staging dir (`<private_dir>/<run>`) and `kept` session dirs: `GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE` for the per-run SID only.
     - Read-only `fixed` files and staged files: `GENERIC_READ` + explicit `DENY` write/delete ACE for the per-run SID.
     - Worktree (`writable == true`): `GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE` on worktree, with explicit `DENY` write/delete ACE on `<worktree>/.git` (and in `checkout` mode, explicit `DENY` write/delete ACEs on `commondir`, `hooks`, `modules`, `config`, `config.worktree`, foreign worktrees, and `DELETE` on `.git`).
     - Worktree (`writable == false`): `GENERIC_READ | GENERIC_EXECUTE`.
     - Git objects/refs/head/index: `GENERIC_READ` on `GIT_PARTS` and `git_dir` (never on `common/config`, `common/logs`, `common/FETCH_HEAD`, `common/credentials`, or the original checkout `repo` in `worktree` mode).
     - Agent binary directory / user toolchain dirs (`HOME_TOOLS` equivalents): `GENERIC_READ | GENERIC_EXECUTE` only on those specific subdirectories, never on `%USERPROFILE%`, `.ssh`, `%LOCALAPPDATA%\stardust`, or other repos.
     - Ancestor directories (if needed for path traversal): non-inherited (`NO_INHERITANCE`) `FILE_TRAVERSE | FILE_READ_ATTRIBUTES` only (never `FILE_LIST_DIRECTORY`).
   - **Reversion & crash recovery:** On normal finish, drop, or panic, Stardust strips ONLY the per-run AppContainer SID's ACEs from every journaled path (leaving all pre-existing user/system ACEs untouched), deletes the AppContainer profile, removes the staging directory, and deletes the journal file only after every revert succeeds. On daemon startup, `cleanup_stale` reads every leftover `acl-*.json` journal, reverts all recorded SID ACEs, deletes leftover AppContainer profiles, and removes stale staging directories.
4. **Shells, line endings, and Git operations:**
   - User commands (`run.rs`, `task.rs`) and `git.rs` internal scripts run with native `powershell.exe` (`-NoProfile -NonInteractive -ExecutionPolicy Bypass -File <script.ps1>`), avoiding MSYS2 `sh.exe` inside AppContainer.
   - `Tools::detect` searches Windows locations (`%USERPROFILE%\.local\bin`, `%APPDATA%\npm`, `%LOCALAPPDATA%\Programs`, `%USERPROFILE%\.opencode\bin`, `%USERPROFILE%\.bun\bin`, `%USERPROFILE%\.cargo\bin`, plus `PATH`) and resolves `.exe`, `.cmd`, `.bat`, `.com` extensions (and Git for Windows in `Program Files\Git\cmd`). `.cmd`/`.bat` shims are invoked via `cmd.exe /d /c`.
   - Line endings: output readers already strip `\r\n`, and staged scripts normalize appropriately (LF for POSIX sh on Linux/macOS, CRLF/UTF-8 for PowerShell/cmd on Windows).

---

## Threat-by-threat comparison against Linux

| # | Threat (from `docs/security.md`) | Linux (`bwrap` + `pasta` + `systemd` + `seccomp`) | macOS (`sandbox-exec` + proxy + watchdog) | Windows (`AppContainer` + `Job Object` + ACL journal) | What stays open / weaker |
| --- | --- | --- | --- | --- | --- |
| 1 | Agent writes outside worktree | `bwrap` read-only root + `--bind` worktree + private `/tmp` | Seatbelt `(deny default)` + `file-write*` only on worktree, `<staging>/home`, `<staging>/tmp`, `kept` | AppContainer deny-by-default + per-run SID RW ACE only on worktree, `<staging>`, `kept` | On Windows, ACL modifications touch user worktree metadata transiently (reverted on exit / `cleanup_stale`). Folders granting `Everyone` or `ALL APPLICATION PACKAGES` write access on the host are writable by AppContainers. |
| 2 | Agent reads user secrets (`~/.ssh`, tokens, other repos, keyring/keychain) | `$HOME` and original checkout hidden by tmpfs; `safe_config` overlaid; empty env; no inherited FDs; seccomp blocks kernel keyring | Real `$HOME`, `~/Library/Keychains`, `/private/var/folders`, `/private/tmp`, and original checkout denied by Seatbelt; Keychain Mach services denied; shadow `GIT_DIR` with `safe_config` in `worktree` mode; clean env; `close_fds` | `%USERPROFILE%`, `.ssh`, other repos, original checkout, and Credential Manager denied by AppContainer; shadow `GIT_DIR` with `safe_config` in `worktree` mode; clean env; `HANDLE_LIST` restricts inheritance to stdio | **macOS & Windows (`checkout` mode only):** without mount namespaces, `.git/config` cannot be overlaid in place while keeping `.git/index` writable; inline credentials in `.git/config` could be read in `checkout` mode (they remain hidden in `worktree` mode). **macOS:** `/Users` paths outside `$HOME` that are world-readable remain denied by `(deny default)`, matching Linux. **Windows:** files granting `ALL APPLICATION PACKAGES` read on the host are readable by AppContainers. |
| 3 | Agent approves its own gate (`stardust.sock`) | `$XDG_RUNTIME_DIR` not mounted | `~/Library/Application Support/stardust` denied (file + Unix socket) | `%LOCALAPPDATA%\stardust` denied (AppContainer has no ACE) | Equivalent. |
| 4 | Persistence through `~/.claude` (hooks, settings) | Account mounted with `--tmpfs` over `own` and `--ro-bind` over `fixed` | Shadow copy into `<staging>/home/<target>`; private `own` dirs; read-only + Seatbelt-denied `fixed` files; safe sync-back skips `own`, `fixed`, and symlinks | Shadow copy into `<staging>/home/<target>`; private `own` dirs; read-only + explicit `DENY` write ACE on `fixed`; safe sync-back skips `own`, `fixed`, and reparse points | Sync-back runs on process exit; concurrent agents on the same account only observe renewed tokens after exit. |
| 5 | Git runs agent code outside sandbox (hooks, tampered `.git`, `fsmonitor`) | `.git` read-only in worktree; `protect_git` + RO overlays in checkout; `git.rs` runs in offline sandbox | Same `protect_git`; `.git` and protected git files denied write/unlink/rename in Seatbelt; `git.rs` runs in offline Seatbelt sandbox | Same `protect_git` + reparse-point check; explicit `DENY` write/delete ACEs on `.git` and protected git files; `git.rs` runs in offline AppContainer | Equivalent for writes; in `checkout` mode `.git/config` is readable (see #2). |
| 8 | Exhausts RAM, processes, or time | Kernel cgroups (`MemoryMax`, `TasksMax`, `RuntimeMaxSec`, `MemorySwapMax=0`) | **Weaker for RAM & tasks:** XNU ignores `RLIMIT_AS/DATA/RSS` and `RLIMIT_NPROC` is per-UID. Enforced via ~150 ms watchdog polling (`ps` RSS + tree count) + wall-clock timer + `RLIMIT_CORE=0` | **Strong:** Kernel Job Object (`JOB_OBJECT_LIMIT_JOB_MEMORY`, `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`) + Tokio timeout | **macOS:** fast memory spike or fork burst can briefly exceed limits between watchdog polls (~150 ms); cannot enforce `MemorySwapMax=0`. Exposed to the user clearly. |
| 9 | Orphan processes left behind | PID namespace + cgroup kill + `PR_SET_PDEATHSIG` | Process group (`killpg`) + continuous descendant PID/PGID tracking + host watchdog on `CLOEXEC` daemon pipe + `cleanup_stale` | Kernel Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), created `CREATE_SUSPENDED` and assigned before execution | **macOS:** without PID namespaces or cgroups, a malicious process that rapidly calls `setsid()` and exits its parent between two watchdog polls (~100 ms) could escape PGID/PPID tracking until `cleanup_stale`. **Windows:** equivalent to Linux (atomic kernel termination on close or daemon crash). |
| 10 | Another user uses the socket | 0700 dir, 0600 socket, `SO_PEERCRED` UID check | 0700 dir, 0600 socket, `getpeereid` UID check | User profile `%LOCALAPPDATA%` ACLs only | Same as already documented in `docs/security.md`. |
| 14 | Agent reaches host services over local network / loopback / LAN / VPN | Network namespace (`pasta`) + unreachable routes for RFC1918/CGNAT/link-local/host IPs; no abstract sockets | Seatbelt blocks all direct outbound network + Unix sockets; local filtering proxy resolves DNS and blocks loopback, RFC1918, CGNAT, link-local, multicast, IPv4-mapped IPv6, and host IPs | Kernel WFP via AppContainer: offline = 0 caps; online = `internetClient` only (blocks loopback and private LAN/VPN at kernel level); named pipes isolated to `\\.\pipe\LOCAL\` | **macOS:** tools that ignore `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` fail closed (cannot reach Internet); agents cannot connect to their own ephemeral `127.0.0.1` servers because loopback is shared with the host. **Windows:** host's own public IP (if any) on non-private interfaces is not separately blocked by `internetClient`; `publish(port)` fails closed without admin loopback exemption. |
| 21 | Stardust agent enters `external.sock` or `watch.sock` | `$XDG_RUNTIME_DIR` not mounted | `~/Library/Application Support/stardust` denied (file + Unix socket) | `%LOCALAPPDATA%\stardust` denied by AppContainer | Equivalent. |
| 23 | Started project stays running or exposed beyond `127.0.0.1:<port>` | PID namespace + `pasta --tcp-ports=127.0.0.1/<port>` | Watchdog tree kill + Seatbelt `network-bind` / `network-inbound` only for `localhost:<port>` | Job Object kills tree; `publish(port)` fails closed on Windows | **macOS:** if server binds `0.0.0.0:<port>`, `network-inbound` is restricted to `localhost:<port>`. **Windows:** `Start` with a published port fails closed until a non-admin loopback relay or opt-in elevated WFP mode exists. |
| 24 | Agent reads/writes user's terminal | Private `--dev /dev` (no host TTY) | No `/dev/tty*` or `/dev/ttys*` allowed in Seatbelt | AppContainer UIPI + Job Object UI limits + no console attached (`CREATE_NO_WINDOW`) | Equivalent. |

---

## Known open limitations & platform compatibility notes

1. **macOS `sandbox-exec` deprecation:** Apple has marked `sandbox-exec` deprecated for years, though macOS itself and major developer tools still rely on it. If a future macOS release removes it, Stardust will fail closed rather than running unsandboxed.
2. **macOS memory/process limits are watchdog-polled, not kernel-synchronous:** Because XNU does not enforce `RLIMIT_AS`/`RLIMIT_DATA`/`RLIMIT_RSS` and `RLIMIT_NPROC` is per-UID, memory and task limits on macOS are best-effort userspace enforcement (~150 ms interval) and do not block swap.
3. **macOS self-loopback:** Because macOS has no network namespaces, allowing outbound `127.0.0.1:*` would expose every host service on loopback. Outbound loopback is therefore restricted strictly to Stardust's filtering proxy ports.
4. **macOS & Windows tools hardcoding `/tmp`:** Tools that ignore `TMPDIR`/`TEMP`/`TMP` and write directly to `/private/tmp` or `C:\Windows\Temp` will fail closed.
5. **Windows AppContainer compatibility with MSYS2 / Git for Windows / Node.js:**
   - MSYS2 (`msys-2.0.dll`, used by Git Bash `sh.exe`/`bash.exe`) fails with `0xC0000022` inside AppContainer. Stardust avoids MSYS2 in its own internal git and command execution by using native PowerShell (`powershell.exe`) and native `git.exe`.
   - Native `git.exe` (MinGW) and `node.exe` (`libuv` `realpath.native`) call `GetFinalPathNameByHandleW(VOLUME_NAME_DOS)`, which can interact with the Windows Mount Manager inside strict AppContainers depending on Windows version and volume configuration. Real-machine verification on Windows 11 is required for all four agents (Claude Code, Codex, OpenCode, Antigravity), Node.js, and Git for Windows.
6. **Windows `publish(port)`:** Fails closed on Windows without admin privileges; non-port project preparation tasks run inside the AppContainer normally.
7. **Windows UNC paths and junctions:** Rejected (fail closed) for repository, worktree, and account paths.
8. **Claude Code macOS Keychain during `stardust login`:** Inside the sandbox, macOS Keychain is blocked. Credentials must be file-backed (as `accounts.rs` configures via `CLAUDE_CONFIG_DIR`, `CODEX_HOME` with `cli_auth_credentials_store = "file"`, and `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`, or API keys).
9. **Not tested on macOS or Windows machines yet:** All cross-platform pure logic (SBPL generation/escaping, proxy filtering, virtual path mapping, ACL plan/journal/recovery, Windows command quoting, UNC/junction validation) is unit-tested on Linux, and platform code is cross-checked for `aarch64-apple-darwin` and `x86_64-pc-windows-gnu`, while `cfg(target_os = "macos")` and `cfg(windows)` behavioral integration tests must be executed on real macOS and Windows hosts.
