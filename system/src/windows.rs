use crate::{Folder, variable};

pub fn runtime() -> Folder {
    variable("LOCALAPPDATA")
}

pub fn data() -> Folder {
    Ok(runtime()?.join("stardust"))
}

pub fn state() -> Folder {
    data()
}
