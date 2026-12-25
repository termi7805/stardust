use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::{Result, bail};
use stardust_core::Problem;
use stardust_runtime::{problem::Because, run::Limits};
use stardust_system::{check_base, private_dir};

#[derive(Clone, Debug)]
pub struct Config {
    pub runtime_dir: PathBuf,
    pub data_dir: PathBuf,
    pub max_running: usize,
    pub reserve_mb: u64,
    pub per_node_mb: u64,
    pub limits: Limits,
    pub git_limit: Duration,
}

impl Config {
    pub fn new(runtime_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            runtime_dir,
            data_dir,
            max_running: 3,
            reserve_mb: 1024,
            per_node_mb: 700,
            limits: Limits {
                memory_mb: 2048,
                max_tasks: 512,
                timeout_secs: 3600,
                max_log_bytes: 16 * 1024 * 1024,
            },
            git_limit: Duration::from_secs(300),
        }
    }

    pub fn from_env() -> Result<Self> {
        let mut config = Self::new(stardust_system::runtime()?, stardust_system::data()?);
        set(&mut config.max_running, "STARDUST_MAX_RUNNING")?;
        set(&mut config.reserve_mb, "STARDUST_RESERVE_MB")?;
        set(&mut config.per_node_mb, "STARDUST_NODE_MB")?;
        set(&mut config.limits.memory_mb, "STARDUST_LIMIT_MB")?;
        set(&mut config.limits.max_tasks, "STARDUST_MAX_TASKS")?;
        set(&mut config.limits.timeout_secs, "STARDUST_TIMEOUT_SECS")?;
        set(&mut config.limits.max_log_bytes, "STARDUST_MAX_LOG_BYTES")?;
        Ok(config)
    }
}

fn set<T: FromStr + PartialEq + Default>(target: &mut T, name: &str) -> Result<()> {
    let Some(value) = std::env::var_os(name) else { return Ok(()) };
    match value.to_str().and_then(|v| v.parse().ok()) {
        Some(v) if v != T::default() => *target = v,
        _ => bail!(Problem::PositiveInteger { name: name.into() }),
    }
    Ok(())
}

pub fn close_inherited_fds() -> Result<()> {
    let open: Vec<i32> = fs::read_dir("/proc/self/fd")
        .because(Problem::CannotRead { path: "/proc/self/fd".into() })?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in open {
        let _ = nix::unistd::close(fd);
    }
    Ok(())
}

pub fn lock_service(runtime_dir: &Path) -> Result<fs::File> {
    check_base(runtime_dir)?;
    let dir = runtime_dir.join("stardust");
    private_dir(&dir)?;
    lock(&dir.join("stardustd.lock"))
}

pub fn lock(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => bail!(Problem::AlreadyRunning),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
