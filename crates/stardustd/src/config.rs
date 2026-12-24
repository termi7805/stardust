use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_runtime::run::Limits;

#[derive(Clone, Debug)]
pub struct Config {
    pub runtime_dir: PathBuf,
    pub data_dir: PathBuf,
    pub max_running: usize,
    /// Memoria que se deja siempre libre para el resto del equipo.
    pub reserve_mb: u64,
    /// Consumo esperado de un nodo; el tope real es `limits.memory_mb`.
    pub per_node_mb: u64,
    pub limits: Limits,
    /// Tiempo máximo de cada operación de git.
    pub git_limit: Duration,
}

impl Config {
    /// Valores pensados para un equipo de 8 GB.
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
        let runtime_dir = absolute_var("XDG_RUNTIME_DIR").context(
            "XDG_RUNTIME_DIR no está definido o no es absoluto; no hay ruta alternativa segura",
        )?;
        let data_home = absolute_var("XDG_DATA_HOME")
            .or_else(|| Some(absolute_var("HOME")?.join(".local/share")))
            .context("ni XDG_DATA_HOME ni HOME están definidos")?;
        let mut config = Self::new(runtime_dir, data_home.join("stardust"));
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

fn absolute_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn set<T: FromStr + PartialEq + Default>(target: &mut T, name: &str) -> Result<()> {
    let Some(value) = std::env::var_os(name) else { return Ok(()) };
    match value.to_str().and_then(|v| v.parse().ok()) {
        Some(v) if v != T::default() => *target = v,
        _ => bail!("{name} debe ser un entero mayor que 0"),
    }
    Ok(())
}

/// Cierra los descriptores que haya filtrado quien lanzó el daemon: los heredarían los agentes, y
/// con ellos podrían leer o escribir fuera del sandbox. Hay que llamarla antes de abrir nada.
pub fn close_inherited_fds() -> Result<()> {
    let open: Vec<i32> = fs::read_dir("/proc/self/fd")
        .context("no se puede leer /proc/self/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in open {
        // El del propio listado ya está cerrado: su error no importa.
        let _ = nix::unistd::close(fd);
    }
    Ok(())
}

/// UID del proceso, sin `unsafe` ni dependencias: es el dueño de su entrada en `/proc`.
pub fn own_uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self").context("no se puede leer /proc/self")?.uid())
}

/// Crea el directorio si falta y garantiza que es del usuario y 0700.
pub fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("no se puede crear {}", path.display()))?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_dir(), "{} no es un directorio", path.display());
    ensure!(meta.uid() == own_uid()?, "{} pertenece a otro usuario", path.display());
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Bloqueo exclusivo que dura lo que viva el fichero devuelto.
pub fn lock(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => bail!("ya hay otro stardustd en marcha"),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
