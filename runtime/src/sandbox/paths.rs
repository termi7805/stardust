use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

pub const VIRTUAL_ROOT: &str = "/run/stardust";
pub const SCRIPT_NAME: &str = "orden";
pub const INPUT_NAME: &str = "entrada";
pub const EXCLUDES_NAME: &str = "excludes";

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PathMap {
    Mounted { home: PathBuf },
    Direct { staging: PathBuf, home: PathBuf, temp: PathBuf },
}

#[allow(dead_code)]
impl PathMap {
    pub fn mounted(home: PathBuf) -> Self {
        Self::Mounted { home }
    }

    pub fn direct(staging: PathBuf) -> Self {
        let home = staging.join("home");
        let temp = staging.join("tmp");
        Self::Direct { staging, home, temp }
    }

    pub fn direct_with_temp(staging: PathBuf, temp: PathBuf) -> Self {
        let home = staging.join("home");
        Self::Direct { staging, home, temp }
    }

    pub fn is_mounted(&self) -> bool {
        matches!(self, Self::Mounted { .. })
    }

    pub fn home(&self) -> &Path {
        match self {
            Self::Mounted { home } | Self::Direct { home, .. } => home,
        }
    }

    pub fn temp(&self) -> &Path {
        match self {
            Self::Mounted { .. } => Path::new("/tmp"),
            Self::Direct { temp, .. } => temp,
        }
    }

    pub fn staged_file(&self, name: &str) -> PathBuf {
        match self {
            Self::Mounted { .. } => Path::new(VIRTUAL_ROOT).join(name),
            Self::Direct { staging, .. } => staging.join("files").join(name),
        }
    }

    pub fn read_only_target(&self, real: &Path, virtual_path: &Path) -> PathBuf {
        match self {
            Self::Mounted { .. } => virtual_path.to_path_buf(),
            Self::Direct { .. } => real.to_path_buf(),
        }
    }

    pub fn home_target(&self, relative: &Path) -> PathBuf {
        self.home().join(relative)
    }

    pub fn map_env(&self, real_home: &Path, key: &str, value: &OsStr) -> OsString {
        match self {
            Self::Mounted { .. } => value.to_owned(),
            Self::Direct { home, temp, .. } => {
                if key == "CODEX_SQLITE_HOME" && value == OsStr::new("/tmp") {
                    return temp.as_os_str().to_owned();
                }
                if Path::new(value).starts_with(home) {
                    return value.to_owned();
                }
                if let Ok(rel) = Path::new(value).strip_prefix(real_home) {
                    return home.join(rel).into_os_string();
                }
                value.to_owned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounted_mode_preserves_linux_virtual_paths() {
        let home = PathBuf::from("/home/alice");
        let map = PathMap::mounted(home.clone());
        assert!(map.is_mounted());
        assert_eq!(map.home(), Path::new("/home/alice"));
        assert_eq!(map.temp(), Path::new("/tmp"));
        assert_eq!(map.staged_file(SCRIPT_NAME), Path::new("/run/stardust/orden"));
        assert_eq!(map.staged_file(INPUT_NAME), Path::new("/run/stardust/entrada"));
        assert_eq!(map.staged_file(EXCLUDES_NAME), Path::new("/run/stardust/excludes"));
        assert_eq!(
            map.read_only_target(Path::new("/repo/.git/objects"), Path::new("/base-objects")),
            Path::new("/base-objects")
        );
        assert_eq!(
            map.home_target(Path::new(".stardust/.claude/projects")),
            Path::new("/home/alice/.stardust/.claude/projects")
        );
        assert_eq!(
            map.map_env(&home, "CLAUDE_CONFIG_DIR", OsStr::new("/home/alice/.stardust/.claude")),
            OsStr::new("/home/alice/.stardust/.claude")
        );
        assert_eq!(map.map_env(&home, "CODEX_SQLITE_HOME", OsStr::new("/tmp")), OsStr::new("/tmp"));
    }

    #[test]
    fn direct_mode_maps_virtual_paths_to_staging_and_real_paths() {
        let real_home = PathBuf::from("/Users/alice");
        let staging =
            PathBuf::from("/Users/alice/Library/Application Support/stardust-sandbox/run-1");
        let map = PathMap::direct(staging.clone());
        assert!(!map.is_mounted());
        assert_eq!(map.home(), staging.join("home"));
        assert_eq!(map.temp(), staging.join("tmp"));
        assert_eq!(map.staged_file(SCRIPT_NAME), staging.join("files/orden"));
        assert_eq!(map.staged_file(INPUT_NAME), staging.join("files/entrada"));
        assert_eq!(map.staged_file(EXCLUDES_NAME), staging.join("files/excludes"));
        assert_eq!(
            map.read_only_target(Path::new("/repo/.git/objects"), Path::new("/base-objects")),
            Path::new("/repo/.git/objects")
        );
        assert_eq!(
            map.home_target(Path::new(".codex/sessions")),
            staging.join("home/.codex/sessions")
        );
        assert_eq!(
            map.map_env(
                &real_home,
                "CLAUDE_CONFIG_DIR",
                OsStr::new("/Users/alice/.stardust/.claude")
            ),
            staging.join("home").join(".stardust/.claude").into_os_string()
        );
        let mapped = staging.join("home/.stardust/.claude").into_os_string();
        assert_eq!(map.map_env(&real_home, "CLAUDE_CONFIG_DIR", &mapped), mapped);
        assert_eq!(
            map.map_env(&real_home, "CODEX_SQLITE_HOME", OsStr::new("/tmp")),
            staging.join("tmp").into_os_string()
        );
        assert_eq!(
            map.map_env(&real_home, "DISABLE_AUTOUPDATER", OsStr::new("1")),
            OsStr::new("1")
        );
    }
}
