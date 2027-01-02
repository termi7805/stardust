use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use stardust_core::protocol::{Command, MAX_LINE_BYTES, Request, ServerMessage, VERSION};
use stardust_system::link::{self, Refusal, Stream};
use stardust_texts::t;

use crate::text::{Live, live};

pub const SUBSCRIBE_ID: u64 = 0;
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(10);
const STEP: Duration = Duration::from_millis(100);
const QUEUE: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Online,
    Offline(Live),
    Outdated,
}

#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "casi todo son mensajes: una caja no ahorraría nada")]
pub enum Incoming {
    Status(Status),
    Message(ServerMessage),
    Replaced(u32),
}

#[derive(Clone, Default)]
pub struct Link {
    queue: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
    restart: Arc<AtomicBool>,
    service: Arc<AtomicU32>,
}

impl Link {
    pub fn send(&self, id: u64, command: Command) -> Result<(), Live> {
        let mut line =
            serde_json::to_vec(&Request { id, command }).map_err(|e| Live::from(e.to_string()))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(live!(link.too_large));
        }
        line.push(b'\n');
        let queue = self.queue.lock().unwrap();
        let queue = queue.as_ref().ok_or_else(|| live!(link.offline))?;
        queue.try_send(line).map_err(|_| live!(link.silent))
    }

    pub fn restart(&self) {
        self.restart.store(true, Ordering::Relaxed);
    }

    pub fn service(&self) -> Option<u32> {
        Some(self.service.load(Ordering::Relaxed)).filter(|pid| *pid != 0)
    }

    fn set(&self, queue: Option<SyncSender<Vec<u8>>>) {
        *self.queue.lock().unwrap() = queue;
    }

    #[cfg(test)]
    pub fn serve(&self, pid: u32) {
        self.service.store(pid, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn for_test() -> (Self, std::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = sync_channel(QUEUE);
        let link = Self::default();
        link.set(Some(tx));
        (link, rx)
    }
}

pub fn start(
    socket: impl AsRef<Path> + Send + 'static,
    program: Option<PathBuf>,
    launch: impl FnMut() -> Result<(), Live> + Send + 'static,
) -> (Link, Receiver<Incoming>) {
    let (tx, rx) = async_channel::bounded(QUEUE);
    let link = Link::default();
    let thread_link = link.clone();
    thread::Builder::new()
        .name("stardustd".into())
        .spawn(move || run(socket.as_ref(), program.as_deref(), &thread_link, &tx, launch))
        .expect("no se pudo crear el hilo de conexión");
    (link, rx)
}

struct Failure {
    reason: Live,
    absent: bool,
    was_online: bool,
    status: Option<Status>,
}

impl From<Live> for Failure {
    fn from(reason: Live) -> Self {
        Self { reason, absent: false, was_online: false, status: None }
    }
}

fn run(
    socket: &Path,
    program: Option<&Path>,
    link: &Link,
    tx: &Sender<Incoming>,
    mut launch: impl FnMut() -> Result<(), Live>,
) {
    let mut wait = MIN_RETRY;
    loop {
        let mut failure = session(socket, program, link, tx);
        link.set(None);
        if failure.was_online {
            wait = MIN_RETRY;
        }
        if failure.absent
            && let Err(e) = launch()
        {
            failure.reason = e;
        }
        if failure.status == Some(Status::Connecting) {
            wait = MIN_RETRY;
        }
        let status = failure.status.unwrap_or(Status::Offline(failure.reason));
        if tx.send_blocking(Incoming::Status(status)).is_err() {
            return;
        }
        let until = Instant::now() + wait;
        while Instant::now() < until && !link.restart.load(Ordering::Relaxed) {
            thread::sleep(STEP);
        }
        wait = (wait * 2).min(MAX_RETRY);
    }
}

fn session(socket: &Path, program: Option<&Path>, link: &Link, tx: &Sender<Incoming>) -> Failure {
    let (mut reader, stream) = match connect(socket, link) {
        Ok(connection) => connection,
        Err(failure) => return failure,
    };
    let (queue, outgoing) = sync_channel::<Vec<u8>>(QUEUE);
    let writer = thread::spawn(move || {
        let mut stream = stream;
        for line in outgoing {
            if stream.write_all(&line).is_err() {
                break;
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    link.set(Some(queue));
    link.service.store(link::service(reader.get_ref()).unwrap_or(0), Ordering::Relaxed);
    let mut was_online = false;
    let reason = match link.send(SUBSCRIBE_ID, Command::Subscribe) {
        Err(e) => e,
        Ok(()) => {
            let mut line = vec![];
            loop {
                let message = match read_message(&mut reader, &mut line) {
                    Ok(message) => message,
                    Err(e) => break describe(&e),
                };
                if !was_online {
                    was_online = true;
                    let _ = tx.send_blocking(Incoming::Status(Status::Online));
                    compare(link.service(), program, tx);
                }
                if tx.send_blocking(Incoming::Message(message)).is_err() {
                    break live!(link.window_closed);
                }
            }
        }
    };
    link.set(None);
    link.service.store(0, Ordering::Relaxed);
    let _ = reader.get_ref().shutdown(std::net::Shutdown::Both);
    let _ = writer.join();
    Failure { reason, absent: false, was_online, status: None }
}

fn compare(service: Option<u32>, program: Option<&Path>, tx: &Sender<Incoming>) {
    let (Some(pid), Some(program)) = (service, program.map(Path::to_owned)) else { return };
    let tx = tx.clone();
    thread::spawn(move || {
        if link::runs(pid, &program) == Some(false) {
            let _ = tx.send_blocking(Incoming::Replaced(pid));
        }
    });
}

fn connect(socket: &Path, state: &Link) -> Result<(BufReader<Stream>, Stream), Failure> {
    let io_failure = |e: io::Error| Failure {
        absent: matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused),
        reason: match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                live!(link.not_running)
            }
            _ => {
                let e = e.to_string();
                live!(link.bad_socket, error = e)
            }
        },
        was_online: false,
        status: None,
    };
    let stream = link::connect(socket).map_err(|refusal| match refusal {
        Refusal::Broken(e) => io_failure(e),
        Refusal::Unsafe(problem) => Live::from(stardust_core::Failure::from(problem)).into(),
    })?;
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(io_failure)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).map_err(io_failure)?;
    let writer = stream.try_clone().map_err(io_failure)?;
    let mut reader = BufReader::new(stream);
    match read_message(&mut reader, &mut vec![]) {
        Ok(ServerMessage::Hello { version: VERSION }) => {
            state.restart.store(false, Ordering::Relaxed);
        }
        Ok(ServerMessage::Hello { .. }) => {
            let status = if state.restart.swap(false, Ordering::Relaxed) {
                shut_down(reader, writer).map_err(io_failure)?;
                Status::Connecting
            } else {
                Status::Outdated
            };
            return Err(Failure { status: Some(status), ..Live::from(String::new()).into() });
        }
        Ok(_) => return Err(live!(link.no_greeting).into()),
        Err(e) => return Err(describe(&e).into()),
    }
    reader.get_ref().set_read_timeout(None).map_err(io_failure)?;
    Ok((reader, writer))
}

fn shut_down(mut reader: BufReader<Stream>, mut writer: Stream) -> io::Result<()> {
    let request = Request { id: SUBSCRIBE_ID, command: Command::Shutdown };
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    let until = Instant::now() + HELLO_TIMEOUT;
    let mut rest = [0; 1024];
    while Instant::now() < until {
        match reader.read(&mut rest) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
    Ok(())
}

fn describe(e: &io::Error) -> Live {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => live!(link.closed),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => live!(link.silent),
        _ => {
            let e = e.to_string();
            live!(link.lost, error = e)
        }
    }
}

fn read_message(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<ServerMessage> {
    line.clear();
    line.shrink_to(64 * 1024);
    reader.take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', line)?;
    if line.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if line.pop() != Some(b'\n') {
        return Err(if line.len() >= MAX_LINE_BYTES {
            io::Error::new(io::ErrorKind::InvalidData, t!(link.too_long))
        } else {
            io::ErrorKind::UnexpectedEof.into()
        });
    }
    serde_json::from_slice(line).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicU32, Ordering},
    };

    use stardust_core::protocol::{Reply, System, socket_path};
    use stardust_system::{link::Listener, private_dir};
    use stardust_texts::{Lang, set_lang};

    use super::*;

    const SYSTEM: System =
        System { running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 };

    fn socket() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path());
        private_dir(path.parent().unwrap()).unwrap();
        (dir, path)
    }

    fn send(stream: &mut Stream, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        stream.write_all(&line).unwrap();
    }

    fn receive(reader: &mut impl BufRead) -> Request {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn accept(listener: &Listener) -> (Stream, BufReader<Stream>) {
        let mut stream = listener.accept().unwrap();
        send(&mut stream, &ServerMessage::Hello { version: VERSION });
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let request = receive(&mut reader);
        assert_eq!(request.id, SUBSCRIBE_ID);
        assert!(matches!(request.command, Command::Subscribe));
        send(&mut stream, &ServerMessage::System { system: SYSTEM });
        (stream, reader)
    }

    fn no_launch() -> Result<(), Live> {
        panic!("no debía arrancar el daemon")
    }

    fn offline(rx: &Receiver<Incoming>) -> String {
        loop {
            if let Incoming::Status(Status::Offline(reason)) = rx.recv_blocking().unwrap() {
                return reason.to_string();
            }
        }
    }

    fn until_online(rx: &Receiver<Incoming>) {
        while !matches!(rx.recv_blocking().unwrap(), Incoming::Status(Status::Online)) {}
    }

    #[test]
    fn subscribes_sends_and_reconnects() {
        set_lang(Lang::Es);
        let (_dir, path) = socket();
        let listener = Listener::bind(&path).unwrap();
        let (link, rx) = start(path, None, no_launch);
        let (mut stream, mut reader) = accept(&listener);
        until_online(&rx);
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            Incoming::Message(ServerMessage::System { system: SYSTEM })
        ));

        assert_eq!(link.service(), Some(std::process::id()));
        link.send(7, Command::Subscribe).unwrap();
        let request = receive(&mut reader);
        assert_eq!(request.id, 7);
        send(&mut stream, &ServerMessage::Reply { id: 7, result: Ok(Reply::Done) });
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            Incoming::Message(ServerMessage::Reply { id: 7, result: Ok(Reply::Done) })
        ));

        drop((stream, reader));
        assert_eq!(offline(&rx), "stardustd ha cerrado la conexión");
        assert!(link.send(8, Command::Subscribe).is_err(), "sin conexión no se encola nada");
        let _connection = accept(&listener);
        until_online(&rx);
    }

    #[test]
    fn another_version_is_replaced_only_when_asked() {
        let (_dir, path) = socket();
        let listener = Listener::bind(&path).unwrap();
        let (launched, launches) = std::sync::mpsc::channel();
        let (link, rx) = start(path.clone(), None, move || {
            launched.send(()).unwrap();
            Ok(())
        });
        let old = || {
            let mut stream = listener.accept().unwrap();
            send(&mut stream, &ServerMessage::Hello { version: VERSION + 1 });
            stream
        };
        let status = || match rx.recv_blocking().unwrap() {
            Incoming::Status(status) => status,
            other => panic!("{other:?}"),
        };
        let mut untouched = old();
        assert_eq!(status(), Status::Outdated);
        assert_eq!(untouched.read(&mut [0; 8]).unwrap(), 0, "no se le pide nada");

        link.restart();
        let stream = old();
        let request = receive(&mut BufReader::new(stream.try_clone().unwrap()));
        assert!(matches!(request.command, Command::Shutdown));
        drop(stream);
        fs::remove_file(&path).unwrap();
        assert_eq!(status(), Status::Connecting);
        launches.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_service_of_another_program_is_told() {
        let (dir, path) = socket();
        let listener = Listener::bind(&path).unwrap();
        let other = dir.path().join("stardustd");
        fs::write(&other, "").unwrap();
        for (program, told) in [(other, true), (std::env::current_exe().unwrap(), false)] {
            let (_link, rx) = start(path.clone(), Some(program), no_launch);
            let _connection = accept(&listener);
            until_online(&rx);
            let wait = Instant::now() + Duration::from_secs(if told { 20 } else { 2 });
            let mut replaced = false;
            while Instant::now() < wait && !replaced {
                match rx.try_recv() {
                    Ok(Incoming::Replaced(pid)) => replaced = pid == std::process::id(),
                    _ => thread::sleep(STEP),
                }
            }
            assert_eq!(replaced, told);
        }
    }

    #[test]
    fn closes_on_oversized_lines() {
        let mut huge = io::repeat(b'x').take(MAX_LINE_BYTES as u64 * 2);
        let error = read_message(&mut BufReader::new(&mut huge), &mut vec![]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(huge.limit() > 0, "no lee más allá del límite");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_directory_open_to_others() {
        use std::os::unix::fs::PermissionsExt;
        set_lang(Lang::Es);
        let (_dir, path) = socket();
        let _listener = Listener::bind(&path).unwrap();
        fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
        let (_link, rx) = start(path, None, no_launch);
        assert!(offline(&rx).contains("privado"));
    }

    #[test]
    fn launches_only_when_nobody_listens() {
        set_lang(Lang::Es);
        let (_dir, path) = socket();
        let launches = Arc::new(AtomicU32::new(0));
        let counter = launches.clone();
        let (_link, rx) = start(path.clone(), None, move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(offline(&rx), "stardustd no está en marcha");
        assert_eq!(launches.load(Ordering::Relaxed), 1);
        let listener = Listener::bind(&path).unwrap();
        let _connection = accept(&listener);
        until_online(&rx);
    }
}
