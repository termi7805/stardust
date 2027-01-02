#[cfg_attr(unix, path = "echo/unix.rs")]
#[cfg_attr(windows, path = "echo/windows.rs")]
mod kind;

use std::io;

pub struct Hidden(kind::Mode);

impl Hidden {
    pub fn start() -> io::Result<Self> {
        let before = kind::read()?;
        let hidden = Self(before);
        kind::hide(&hidden.0)?;
        Ok(hidden)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = kind::restore(&self.0);
    }
}
