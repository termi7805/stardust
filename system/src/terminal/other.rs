use std::{convert::Infallible, ffi::OsStr, fs::File, io, path::Path, time::Duration};

pub struct Terminal(Infallible);

impl Terminal {
    pub fn start(_: &Path, _: &[&str], _: &str, _: &[(&str, &OsStr)]) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn keyboard(&self) -> io::Result<File> {
        match self.0 {}
    }

    pub fn read(&mut self, _: &mut [u8], _: Duration) -> io::Result<Option<usize>> {
        match self.0 {}
    }

    pub fn ended(&mut self) -> Option<bool> {
        match self.0 {}
    }

    pub fn kill(self) {
        match self.0 {}
    }
}
