//! Lo último que se escribió en el formulario, para no repetirlo en cada job.

use std::{env, fs, io, os::unix::fs::OpenOptionsExt, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub repo: String,
    pub setup: String,
    pub check: String,
}

/// `$XDG_STATE_HOME/stardust/app.json`, o su sitio por defecto.
fn path() -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let state = state.or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    Some(state.join("stardust/app.json"))
}

impl Settings {
    /// Si faltan o no se entienden se empieza de cero: no guardan nada que se pierda.
    pub fn load() -> Self {
        let text = path().and_then(|p| fs::read_to_string(p).ok());
        text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// Las órdenes pueden llevar secretos: el archivo es solo de la persona.
    pub fn save(&self) -> io::Result<()> {
        let path = path().ok_or(io::ErrorKind::NotFound)?;
        fs::create_dir_all(path.parent().expect("la ruta tiene directorio"))?;
        let mut options = fs::OpenOptions::new();
        let file = options.write(true).create(true).truncate(true).mode(0o600).open(path)?;
        Ok(serde_json::to_writer(file, self)?)
    }
}
