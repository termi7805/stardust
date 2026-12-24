//! Conexión con `stardustd`. Todo el E/S va en hilos propios: la UI solo encola peticiones y
//! recibe mensajes por un canal acotado.

use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use stardust_core::protocol::{Command, MAX_LINE_BYTES, Request, ServerMessage, VERSION};

/// La suscripción la envía el propio cliente; el modelo numera desde 1.
pub const SUBSCRIBE_ID: u64 = 0;
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(10);
/// Cada cuánto mira, mientras espera, si han pedido reiniciar el daemon.
const STEP: Duration = Duration::from_millis(100);
/// Si la UI o el daemon se atascan, se para aquí en vez de acumular memoria.
const QUEUE: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Online,
    /// Con el motivo, para mostrarlo.
    Offline(String),
    /// El daemon es de otra versión: hay que reiniciarlo con [`Link::restart`].
    Outdated,
}

#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "casi todo son mensajes: una caja no ahorraría nada")]
pub enum Incoming {
    Status(Status),
    Message(ServerMessage),
}

/// Extremo de envío. Sobrevive a las reconexiones; sin conexión, enviar falla al momento.
#[derive(Clone, Default)]
pub struct Link {
    queue: Arc<Mutex<Option<SyncSender<Vec<u8>>>>>,
    restart: Arc<AtomicBool>,
}

impl Link {
    pub fn send(&self, id: u64, command: Command) -> Result<(), String> {
        let mut line = serde_json::to_vec(&Request { id, command }).map_err(|e| e.to_string())?;
        if line.len() > MAX_LINE_BYTES {
            return Err("la petición es demasiado grande".into());
        }
        line.push(b'\n');
        let queue = self.queue.lock().unwrap();
        let queue = queue.as_ref().ok_or("sin conexión con stardustd")?;
        queue.try_send(line).map_err(|_| "stardustd no responde".into())
    }

    /// Pide apagar el daemon de otra versión; al faltar, se arranca el de esta. Con el de la misma
    /// versión basta con enviar `Shutdown`.
    pub fn restart(&self) {
        self.restart.store(true, Ordering::Relaxed);
    }

    fn set(&self, queue: Option<SyncSender<Vec<u8>>>) {
        *self.queue.lock().unwrap() = queue;
    }

    #[cfg(test)]
    pub fn for_test() -> (Self, std::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = sync_channel(QUEUE);
        let link = Self::default();
        link.set(Some(tx));
        (link, rx)
    }
}

/// Mantiene la conexión hasta que se suelte el receptor. `launch` arranca el daemon y se llama
/// solo si no hay ninguno escuchando.
pub fn start(
    socket: impl AsRef<Path> + Send + 'static,
    launch: impl FnMut() -> Result<(), String> + Send + 'static,
) -> (Link, Receiver<Incoming>) {
    let (tx, rx) = async_channel::bounded(QUEUE);
    let link = Link::default();
    let thread_link = link.clone();
    thread::Builder::new()
        .name("stardustd".into())
        .spawn(move || run(socket.as_ref(), &thread_link, &tx, launch))
        .expect("no se pudo crear el hilo de conexión");
    (link, rx)
}

struct Failure {
    reason: String,
    /// No hay nadie escuchando: tiene sentido arrancar el daemon.
    absent: bool,
    was_online: bool,
    status: Option<Status>,
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self { reason, absent: false, was_online: false, status: None }
    }
}

fn run(
    socket: &Path,
    link: &Link,
    tx: &Sender<Incoming>,
    mut launch: impl FnMut() -> Result<(), String>,
) {
    let mut wait = MIN_RETRY;
    loop {
        let mut failure = session(socket, link, tx);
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

fn session(socket: &Path, link: &Link, tx: &Sender<Incoming>) -> Failure {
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
        // También despierta al lector si lo que falló fue la escritura.
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    link.set(Some(queue));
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
                }
                if tx.send_blocking(Incoming::Message(message)).is_err() {
                    break "la ventana se ha cerrado".into();
                }
            }
        }
    };
    link.set(None);
    let _ = reader.get_ref().shutdown(std::net::Shutdown::Both);
    let _ = writer.join();
    Failure { reason, absent: false, was_online, status: None }
}

fn connect(socket: &Path, link: &Link) -> Result<(BufReader<UnixStream>, UnixStream), Failure> {
    let uid = rustix::process::geteuid().as_raw();
    let io_failure = |e: io::Error| Failure {
        absent: matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused),
        reason: match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                "stardustd no está en marcha".into()
            }
            _ => format!("no se puede usar el socket: {e}"),
        },
        was_online: false,
        status: None,
    };
    let dir = socket.parent().unwrap_or(Path::new("/"));
    let meta = fs::symlink_metadata(dir).map_err(io_failure)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(format!("{} no es un directorio privado del usuario", dir.display()).into());
    }
    let meta = fs::symlink_metadata(socket).map_err(io_failure)?;
    if !meta.file_type().is_socket() || meta.uid() != uid {
        return Err(format!("{} no es un socket del usuario", socket.display()).into());
    }
    let stream = UnixStream::connect(socket).map_err(io_failure)?;
    let peer = rustix::net::sockopt::socket_peercred(&stream).map_err(|e| io_failure(e.into()))?;
    if peer.uid.as_raw() != uid {
        return Err("el socket lo atiende otro usuario".to_owned().into());
    }
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(io_failure)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).map_err(io_failure)?;
    let writer = stream.try_clone().map_err(io_failure)?;
    let mut reader = BufReader::new(stream);
    match read_message(&mut reader, &mut vec![]) {
        // Una petición de reinicio vieja no debe apagar luego otro daemon.
        Ok(ServerMessage::Hello { version: VERSION }) => {
            link.restart.store(false, Ordering::Relaxed);
        }
        Ok(ServerMessage::Hello { .. }) => {
            let status = if link.restart.swap(false, Ordering::Relaxed) {
                shut_down(reader, writer).map_err(io_failure)?;
                Status::Connecting
            } else {
                Status::Outdated
            };
            return Err(Failure { status: Some(status), ..String::new().into() });
        }
        Ok(_) => return Err("stardustd no ha saludado al conectar".to_owned().into()),
        Err(e) => return Err(describe(&e).into()),
    }
    reader.get_ref().set_read_timeout(None).map_err(io_failure)?;
    Ok((reader, writer))
}

/// Apaga un daemon de otra versión, que solo tiene que entender esta orden, y espera a que cierre.
fn shut_down(mut reader: BufReader<UnixStream>, mut writer: UnixStream) -> io::Result<()> {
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

fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => "stardustd ha cerrado la conexión".into(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "stardustd no responde".into(),
        _ => format!("conexión con stardustd perdida: {e}"),
    }
}

fn read_message(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<ServerMessage> {
    line.clear();
    line.shrink_to(64 * 1024);
    // El salto de línea no cuenta para el límite.
    reader.take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', line)?;
    if line.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if line.pop() != Some(b'\n') {
        return Err(if line.len() >= MAX_LINE_BYTES {
            io::Error::new(io::ErrorKind::InvalidData, "mensaje demasiado largo")
        } else {
            io::ErrorKind::UnexpectedEof.into()
        });
    }
    serde_json::from_slice(line).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    use stardust_core::protocol::{Reply, System, socket_path};

    use super::*;

    const SYSTEM: System =
        System { running: true, running_nodes: 0, max_running: 2, available_mb: 1, total_mb: 2 };

    /// Directorio de ejecución temporal con el socket donde lo espera el protocolo.
    fn socket() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path());
        let parent = path.parent().unwrap();
        fs::create_dir(parent).unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        (dir, path)
    }

    fn send(stream: &mut UnixStream, message: &ServerMessage) {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        stream.write_all(&line).unwrap();
    }

    fn receive(reader: &mut impl BufRead) -> Request {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn accept(listener: &UnixListener) -> (UnixStream, BufReader<UnixStream>) {
        let (mut stream, _) = listener.accept().unwrap();
        send(&mut stream, &ServerMessage::Hello { version: VERSION });
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let request = receive(&mut reader);
        assert_eq!(request.id, SUBSCRIBE_ID);
        assert!(matches!(request.command, Command::Subscribe));
        send(&mut stream, &ServerMessage::System { system: SYSTEM });
        (stream, reader)
    }

    fn no_launch() -> Result<(), String> {
        panic!("no debía arrancar el daemon")
    }

    fn offline(rx: &Receiver<Incoming>) -> String {
        loop {
            if let Incoming::Status(Status::Offline(reason)) = rx.recv_blocking().unwrap() {
                return reason;
            }
        }
    }

    fn until_online(rx: &Receiver<Incoming>) {
        while !matches!(rx.recv_blocking().unwrap(), Incoming::Status(Status::Online)) {}
    }

    #[test]
    fn subscribes_sends_and_reconnects() {
        let (_dir, path) = socket();
        let listener = UnixListener::bind(&path).unwrap();
        let (link, rx) = start(path, no_launch);
        let (mut stream, mut reader) = accept(&listener);
        until_online(&rx);
        assert!(matches!(
            rx.recv_blocking().unwrap(),
            Incoming::Message(ServerMessage::System { system: SYSTEM })
        ));

        link.send(7, Command::SetRunning { running: false }).unwrap();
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
        let listener = UnixListener::bind(&path).unwrap();
        let (launched, launches) = std::sync::mpsc::channel();
        let (link, rx) = start(path.clone(), move || {
            launched.send(()).unwrap();
            Ok(())
        });
        let old = || {
            let (mut stream, _) = listener.accept().unwrap();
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

    #[test]
    fn closes_on_oversized_lines() {
        let mut huge = io::repeat(b'x').take(MAX_LINE_BYTES as u64 * 2);
        let error = read_message(&mut BufReader::new(&mut huge), &mut vec![]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(huge.limit() > 0, "no lee más allá del límite");
    }

    #[test]
    fn refuses_a_directory_open_to_others() {
        let (_dir, path) = socket();
        let _listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
        let (_link, rx) = start(path, no_launch);
        assert!(offline(&rx).contains("privado"));
    }

    #[test]
    fn launches_only_when_nobody_listens() {
        let (_dir, path) = socket();
        let launches = Arc::new(AtomicU32::new(0));
        let counter = launches.clone();
        let (_link, rx) = start(path.clone(), move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(offline(&rx), "stardustd no está en marcha");
        assert_eq!(launches.load(Ordering::Relaxed), 1);
        let listener = UnixListener::bind(&path).unwrap();
        let _connection = accept(&listener);
        until_online(&rx);
    }
}
