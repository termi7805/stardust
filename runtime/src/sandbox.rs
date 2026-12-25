#[cfg_attr(target_os = "linux", path = "sandbox/linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "sandbox/none.rs")]
mod kind;

use std::path::{Path, PathBuf};

use anyhow::Result;
use stardust_core::Backend;

pub use kind::{ISOLATES, cleanup_stale};
pub(crate) use kind::{Running, Sandbox};

pub const SCRIPT: &str = "/run/stardust/orden";

#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub memory_mb: u64,
    pub max_tasks: u32,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug)]
pub struct Tools {
    pub claude: Program,
    pub codex: Program,
    pub opencode: Program,
    pub antigravity: Program,
    pub bwrap: PathBuf,
    pub pasta: PathBuf,
    pub systemd_run: PathBuf,
    pub home: PathBuf,
    pub accounts: PathBuf,
    pub opencode_keys: PathBuf,
    pub runtime_dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
}

impl Tools {
    pub fn detect() -> Result<Self> {
        let home = stardust_system::home()?.canonicalize()?;
        let mut places = vec![home.join(".local/bin"), "/usr/local/bin".into(), "/usr/bin".into()];
        places.extend([home.join(".opencode/bin"), home.join(".bun/bin")]);
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        places.extend(std::env::split_paths(&inherited).filter(|p| p.is_absolute()));
        let program = |backend: Backend| Program {
            path: places
                .iter()
                .map(|dir| dir.join(backend.program()))
                .find(|p| p.exists())
                .unwrap_or_else(|| Path::new("/usr/bin").join(backend.program())),
        };
        Ok(Self {
            claude: program(Backend::Claude),
            codex: program(Backend::Codex),
            opencode: program(Backend::Opencode),
            antigravity: program(Backend::Antigravity),
            accounts: stardust_system::data()?.join("cuentas"),
            opencode_keys: stardust_system::xdg("XDG_DATA_HOME", &home, ".local/share")
                .join("opencode/auth.json"),
            bwrap: "/usr/bin/bwrap".into(),
            pasta: "/usr/bin/pasta".into(),
            systemd_run: "/usr/bin/systemd-run".into(),
            home,
            runtime_dir: stardust_system::runtime()?,
        })
    }

    pub(crate) fn program(&self, backend: Backend) -> &Program {
        match backend {
            Backend::Claude => &self.claude,
            Backend::Codex => &self.codex,
            Backend::Opencode => &self.opencode,
            Backend::Antigravity => &self.antigravity,
        }
    }
}
