use crate::{Folder, home};

pub fn runtime() -> Folder {
    Ok(home()?.join("Library/Application Support"))
}

pub fn data() -> Folder {
    Ok(runtime()?.join("stardust"))
}

pub fn state() -> Folder {
    data()
}
