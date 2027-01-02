use std::{
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    os::windows::{
        fs::{FileTypeExt, MetadataExt, symlink_dir, symlink_file},
        io::OwnedSocket,
    },
    path::Path,
    time::{Duration, Instant},
};

use socket2::{Domain, SockAddr, Socket, Type};
use stardust_core::{Failure, Problem};
use winsafe::{MoveFileEx, co};

use crate::{Folder, failed, link::Refusal, variable};

const REPARSE_POINT: u32 = 0x400;
const LOOK_AGAIN: Duration = Duration::from_secs(1);

pub struct Stream(TcpStream);

impl Stream {
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.0.shutdown(how)
    }

    pub fn set_read_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(limit)
    }

    pub fn set_write_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.0.set_write_timeout(limit)
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let (limit, started) = (self.0.read_timeout()?, Instant::now());
        loop {
            let left = limit.map_or(LOOK_AGAIN, |limit| limit.saturating_sub(started.elapsed()));
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if crate::native::has_news(&self.0, left.min(LOOK_AGAIN))? {
                return self.0.read(buffer);
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub fn runtime() -> Folder {
    variable("LOCALAPPDATA")
}

pub fn data() -> Folder {
    Ok(runtime()?.join("stardust"))
}

pub fn state() -> Folder {
    data()
}

pub fn private_dir(path: &Path) -> Result<(), Failure> {
    let cannot = |e| failed(e, Problem::CannotCreate { path: path.into() });
    fs::create_dir_all(path).map_err(cannot)?;
    match fs::symlink_metadata(path).map_err(cannot)?.is_dir() {
        true => Ok(()),
        false => Err(Problem::NotADirectory { path: path.into() }.into()),
    }
}

pub fn check_base(path: &Path) -> Result<(), Failure> {
    let missing = |e| failed(e, Problem::MissingPath { path: path.into() });
    match fs::metadata(path).map_err(missing)?.is_dir() {
        true => Ok(()),
        false => Err(Problem::NotADirectory { path: path.into() }.into()),
    }
}

pub fn is_socket(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.file_attributes() & REPARSE_POINT != 0
}

pub fn connect(path: &Path) -> Result<Stream, Refusal> {
    if !is_socket(&fs::symlink_metadata(path)?) {
        return Err(Problem::NotASocket { path: path.into() }.into());
    }
    let connection = socket()?;
    connection.connect(&SockAddr::unix(path)?)?;
    Ok(stream(connection))
}

pub fn service(stream: &Stream) -> Option<u32> {
    crate::native::peer(&stream.0)
}

pub fn runs(_: u32, _: &Path) -> Option<bool> {
    None
}

pub struct Door(Socket);

impl Door {
    pub fn open(path: &Path) -> io::Result<Self> {
        let door = socket()?;
        door.bind(&SockAddr::unix(path)?)?;
        door.listen(128)?;
        Ok(Self(door))
    }

    pub fn accept(&self) -> io::Result<Stream> {
        Ok(stream(self.0.accept()?.0))
    }
}

#[cfg(feature = "tokio")]
pub mod waiting {
    use std::thread;

    use tokio::{net::TcpStream, net::tcp, sync::mpsc};

    use super::*;

    pub type Stream = TcpStream;
    pub type ReadHalf = tcp::OwnedReadHalf;
    pub type WriteHalf = tcp::OwnedWriteHalf;

    pub struct Door {
        arrived: mpsc::Receiver<io::Result<super::Stream>>,
        address: SockAddr,
    }

    impl Door {
        pub fn new(door: super::Door) -> io::Result<Self> {
            let address = door.0.local_addr()?;
            let (arrive, arrived) = mpsc::channel(1);
            thread::Builder::new().name("stardust-door".into()).spawn(move || {
                loop {
                    let stream = door.accept();
                    let failed = stream.is_err();
                    if arrive.blocking_send(stream).is_err() {
                        return;
                    }
                    if failed {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            })?;
            Ok(Self { arrived, address })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            waiting(self.arrived.recv().await.ok_or(io::ErrorKind::BrokenPipe)??)
        }
    }

    pub fn waiting(stream: super::Stream) -> io::Result<Stream> {
        stream.0.set_nonblocking(true)?;
        Stream::from_std(stream.0)
    }

    impl Drop for Door {
        fn drop(&mut self) {
            self.arrived.close();
            let _ = socket().and_then(|last| last.connect(&self.address));
        }
    }
}

fn socket() -> io::Result<Socket> {
    Socket::new(Domain::UNIX, Type::STREAM, None)
}

fn stream(socket: Socket) -> Stream {
    Stream(OwnedSocket::from(socket).into())
}

pub fn private_file(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    options
}

pub fn stamp(meta: &fs::Metadata) -> [i64; 7] {
    let times = [meta.last_write_time() as i64, meta.creation_time() as i64];
    [meta.len() as i64, times[0], times[1], 0, 0, 0, 0]
}

pub fn private_folder(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

pub fn new_private_folder(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

pub fn is_private(meta: &fs::Metadata) -> bool {
    meta.is_dir()
}

pub fn read_only(_: &fs::File) -> io::Result<()> {
    Ok(())
}

pub fn keep(file: &fs::File, like: &fs::Metadata) -> io::Result<()> {
    file.set_permissions(like.permissions())
}

pub fn peek(path: &Path, links: bool) -> io::Result<fs::File> {
    let meta = fs::symlink_metadata(path)?;
    if !links && meta.is_symlink() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::File::open(path)
}

pub fn place(meta: &fs::Metadata) -> [u64; 2] {
    [meta.creation_time(), 0]
}

pub fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    match fs::symlink_metadata(from)?.file_type().is_symlink_file() {
        true => symlink_file(target, to),
        false => symlink_dir(target, to),
    }
}

pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let whole = |path: &Path| {
        let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?.canonicalize()?;
        let whole = folder.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        whole.into_os_string().into_string().map_err(|_| io::ErrorKind::InvalidFilename.into())
    };
    let (from, to): (io::Result<_>, io::Result<String>) = (whole(from), whole(to));
    MoveFileEx(&from?, Some(&to?), co::MOVEFILE::default())
        .map_err(|e| io::Error::from_raw_os_error(e.raw() as i32))
}
