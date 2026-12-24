use std::{
    cell::Cell,
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use stardust_core::protocol::{self, MAX_LINE_BYTES, Reply, Request, ServerMessage};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream, unix::OwnedWriteHalf},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{config, engine::Msg};

const MAX_CONNECTIONS: usize = 32;
/// Peticiones sin responder por conexión.
const MAX_IN_FLIGHT: usize = 8;
const MAX_QUEUED_LINES: usize = 1024;
const MAX_QUEUED_BYTES: usize = 4 * MAX_LINE_BYTES;

pub struct Socket {
    listener: UnixListener,
    path: PathBuf,
    uid: u32,
    _lock: fs::File,
}

impl Socket {
    pub fn bind(runtime_dir: &Path) -> Result<Self> {
        let uid = config::own_uid()?;
        // Quien pueda escribir en el directorio padre podría sustituir el nuestro.
        let meta = fs::metadata(runtime_dir)
            .with_context(|| format!("no existe {}", runtime_dir.display()))?;
        ensure!(
            meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0,
            "{} debe ser un directorio del usuario en el que nadie más pueda escribir",
            runtime_dir.display()
        );
        let path = protocol::socket_path(runtime_dir);
        let dir = path.parent().context("ruta de socket sin directorio")?;
        config::private_dir(dir)?;
        let lock = config::lock(&dir.join("stardustd.lock"))?;
        // Con el bloqueo tomado, un socket existente solo puede ser de un daemon ya muerto.
        if let Ok(meta) = fs::symlink_metadata(&path) {
            ensure!(meta.file_type().is_socket(), "{} no es un socket", path.display());
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self { listener, path, uid, _lock: lock })
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub async fn accept(socket: Socket, engine: mpsc::Sender<Msg>, closing: CancellationToken) {
    let mut connections = JoinSet::new();
    loop {
        let stream = tokio::select! {
            _ = closing.cancelled() => break,
            _ = connections.join_next(), if !connections.is_empty() => continue,
            accepted = socket.listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(e) => {
                    // Sin descriptores libres, `accept` falla al instante: evita un bucle activo.
                    eprintln!("stardustd: accept: {e}");
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
        };
        let same_user = stream.peer_cred().is_ok_and(|c| c.uid() == socket.uid);
        if same_user && connections.len() < MAX_CONNECTIONS {
            connections.spawn_local(connection(stream, engine.clone(), closing.clone()));
        }
    }
    while connections.join_next().await.is_some() {}
}

async fn connection(stream: UnixStream, engine: mpsc::Sender<Msg>, closing: CancellationToken) {
    let (read, write) = stream.into_split();
    let (outbox, lines) = Outbox::new();
    outbox.send(&ServerMessage::Hello { version: protocol::VERSION });
    let mut writer = tokio::task::spawn_local(write_lines(write, lines, outbox.clone_state()));
    let flush = tokio::select! {
        _ = read_requests(BufReader::new(read), &outbox, engine) => false,
        _ = outbox.gone.cancelled() => false,
        _ = &mut writer => return,
        _ = closing.cancelled() => true,
    };
    if flush {
        drop(outbox);
        let _ = timeout(Duration::from_secs(1), &mut writer).await;
    }
    writer.abort();
}

async fn read_requests(
    mut reader: impl AsyncBufRead + Unpin,
    outbox: &Outbox,
    engine: mpsc::Sender<Msg>,
) {
    let slots = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    loop {
        let line = match read_line(&mut reader).await {
            Ok(Some(line)) => line,
            _ => return,
        };
        let Ok(permit) = slots.clone().acquire_owned().await else { return };
        let respond = |id| Responder { outbox: Some(outbox.clone()), id, _permit: permit };
        match serde_json::from_slice::<Request>(&line) {
            Ok(Request { id, command }) => {
                if engine.send(Msg::Request { respond: respond(id), command }).await.is_err() {
                    return;
                }
            }
            Err(e) => {
                #[derive(Default, Deserialize)]
                struct OnlyId {
                    id: u64,
                }
                let OnlyId { id } = serde_json::from_slice(&line).unwrap_or_default();
                respond(id).send(Err(format!("petición no válida: {e}")));
            }
        }
    }
}

/// `None` al cerrarse. Nunca acumula más de `MAX_LINE_BYTES`: una línea mayor es un error.
pub async fn read_line(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Vec<u8>>> {
    let mut line = vec![];
    let n = reader.take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    ensure!(line.pop() == Some(b'\n'), "línea incompleta o demasiado larga");
    Ok(Some(line))
}

async fn write_lines(
    mut socket: OwnedWriteHalf,
    mut lines: mpsc::Receiver<Arc<str>>,
    queued: Rc<Cell<usize>>,
) {
    while let Some(line) = lines.recv().await {
        if socket.write_all(line.as_bytes()).await.is_err() {
            return;
        }
        queued.set(queued.get() - line.len());
    }
}

/// Cola de salida acotada de una conexión. Enviar nunca espera: si el cliente no lee, se cierra.
#[derive(Clone)]
pub struct Outbox {
    lines: mpsc::Sender<Arc<str>>,
    queued: Rc<Cell<usize>>,
    gone: CancellationToken,
}

impl Outbox {
    pub fn new() -> (Self, mpsc::Receiver<Arc<str>>) {
        let (lines, rx) = mpsc::channel(MAX_QUEUED_LINES);
        (Self { lines, queued: Rc::default(), gone: CancellationToken::new() }, rx)
    }

    fn clone_state(&self) -> Rc<Cell<usize>> {
        self.queued.clone()
    }

    pub fn send(&self, message: &ServerMessage) -> bool {
        self.send_line(&encode(message))
    }

    pub fn send_line(&self, line: &Arc<str>) -> bool {
        let queued = self.queued.get() + line.len();
        let ok = line.len() <= MAX_LINE_BYTES
            && queued <= MAX_QUEUED_BYTES
            && self.lines.try_send(line.clone()).is_ok();
        if ok {
            self.queued.set(queued);
        } else {
            self.gone.cancel();
        }
        ok
    }

    pub fn is_open(&self) -> bool {
        !self.lines.is_closed() && !self.gone.is_cancelled()
    }

    pub fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.queued, &other.queued)
    }
}

pub fn encode(message: &ServerMessage) -> Arc<str> {
    let mut line = serde_json::to_string(message).expect("los mensajes siempre son serializables");
    line.push('\n');
    line.into()
}

/// Respuesta pendiente. Si se descarta sin contestar, el cliente recibe un error.
pub struct Responder {
    outbox: Option<Outbox>,
    id: u64,
    _permit: OwnedSemaphorePermit,
}

impl Responder {
    pub fn outbox(&self) -> Option<&Outbox> {
        self.outbox.as_ref()
    }

    pub fn send(mut self, result: Result<Reply, String>) {
        self.reply(result);
    }

    fn reply(&mut self, result: Result<Reply, String>) {
        if let Some(outbox) = self.outbox.take() {
            outbox.send(&ServerMessage::Reply { id: self.id, result });
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.reply(Err("error interno o daemon apagándose".into()));
    }
}
