use std::{
    fs, io,
    path::{Path, PathBuf},
};

use stardust_core::{Failure, Problem};

use crate::{failed, private_dir, shared};

pub use shared::{Stream, connect};

pub fn service(stream: &Stream) -> Option<u32> {
    crate::os::service(stream).filter(|pid| *pid != 0)
}

#[derive(Debug)]
pub enum Refusal {
    Broken(io::Error),
    Unsafe(Problem),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Broken(error)
    }
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self::Unsafe(problem)
    }
}

pub struct Listener {
    door: shared::Door,
    _place: Place,
}

struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Listener {
    pub fn bind(socket: &Path) -> Result<Self, Failure> {
        let folder = socket.parent().unwrap_or(socket);
        private_dir(folder)?;
        let cannot = |e| failed(e, Problem::CannotCreate { path: socket.into() });
        if let Ok(meta) = fs::symlink_metadata(socket) {
            if !shared::is_socket(&meta) {
                return Err(Problem::NotASocket { path: socket.into() }.into());
            }
            fs::remove_file(socket).map_err(cannot)?;
        }
        let door = shared::Door::open(socket).map_err(cannot)?;
        Ok(Self { door, _place: Place(socket.into()) })
    }

    pub fn accept(&self) -> io::Result<Stream> {
        self.door.accept()
    }
}

#[cfg(feature = "tokio")]
pub mod waiting {
    use super::*;

    pub use crate::shared::waiting::{ReadHalf, Stream, WriteHalf};

    pub struct Listener {
        door: shared::waiting::Door,
        _place: Place,
    }

    impl Listener {
        pub fn bind(socket: &Path) -> Result<Self, Failure> {
            let super::Listener { door, _place } = super::Listener::bind(socket)?;
            let door = shared::waiting::Door::new(door)
                .map_err(|e| failed(e, Problem::CannotCreate { path: socket.into() }))?;
            Ok(Self { door, _place })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            self.door.accept().await
        }
    }

    pub fn connect(socket: &Path) -> Result<Stream, Refusal> {
        let stream = super::connect(socket)?;
        stream.set_nonblocking(true)?;
        Ok(Stream::from_std(stream)?)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        thread,
    };

    use super::*;

    #[test]
    fn two_doors_work_at_once_and_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["one.sock", "two.sock"].map(|name| dir.path().join("run").join(name));
        assert!(
            matches!(connect(&names[0]), Err(Refusal::Broken(e)) if e.kind() == io::ErrorKind::NotFound)
        );
        let doors = names.each_ref().map(|name| Listener::bind(name).unwrap());
        for (name, door) in names.iter().zip(&doors) {
            thread::scope(|scope| {
                scope.spawn(|| {
                    let mut stream = door.accept().unwrap();
                    stream.write_all(b"hola").unwrap();
                    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                });
                let (mut stream, mut said) = (connect(name).unwrap(), [0; 4]);
                stream.read_exact(&mut said).unwrap();
                assert_eq!(service(&stream), Some(std::process::id()));
                assert_eq!(&said, b"hola");
            });
        }
        drop(doors);
        assert!(!names.iter().any(|name| name.exists()));
    }

    #[test]
    fn a_file_in_the_place_of_the_socket_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/one.sock");
        private_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, "mío").unwrap();
        assert!(Listener::bind(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "mío");
    }

    #[cfg(feature = "tokio")]
    #[tokio::test]
    async fn the_waiting_door_serves_several_and_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/one.sock");
        let mut door = waiting::Listener::bind(&path).unwrap();
        for _ in 0..3 {
            let (mut read, mut write) = waiting::connect(&path).unwrap().into_split();
            let mut other = door.accept().await.unwrap();
            write.write_all(b"hola").await.unwrap();
            let mut said = [0; 4];
            other.read_exact(&mut said).await.unwrap();
            other.write_all(&said).await.unwrap();
            drop(other);
            let mut back = vec![];
            read.read_to_end(&mut back).await.unwrap();
            assert_eq!(back, b"hola");
        }
        drop(door);
        assert!(waiting::connect(&path).is_err() && !path.exists());
        drop(waiting::Listener::bind(&path).unwrap());
    }
}
