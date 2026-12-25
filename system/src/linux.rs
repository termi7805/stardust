use crate::{Folder, home, variable};

pub fn runtime() -> Folder {
    variable("XDG_RUNTIME_DIR")
}

pub fn data() -> Folder {
    own("XDG_DATA_HOME", ".local/share")
}

pub fn state() -> Folder {
    own("XDG_STATE_HOME", ".local/state")
}

fn own(name: &str, usual: &str) -> Folder {
    let base = variable(name).or_else(|_| home().map(|home| home.join(usual)))?;
    Ok(base.join("stardust"))
}
