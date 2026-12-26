use std::{cell::Cell, io, rc::Rc, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use stardust_core::{
    Failure, Problem,
    protocol::{self, MAX_LINE_BYTES, Reply, Request, ServerMessage},
};
use stardust_system::link::waiting::{Listener, Stream, WriteHalf};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::engine::Msg;

pub const MAX_CONNECTIONS: usize = 32;
const MAX_IN_FLIGHT: usize = 8;
const MAX_QUEUED_LINES: usize = 1024;
const MAX_QUEUED_BYTES: usize = 4 * MAX_LINE_BYTES;

pub async fn accept<F: Future<Output = ()> + 'static>(
    mut door: Listener,
    max: usize,
    closing: CancellationToken,
    serve: impl Fn(Stream) -> F,
) {
    let mut connections = JoinSet::new();
    loop {
        let stream = tokio::select! {
            _ = closing.cancelled() => break,
            _ = connections.join_next(), if !connections.is_empty() => continue,
            accepted = door.accept() => match accepted {
                Ok(stream) => stream,
                Err(e) => {
                    eprintln!("stardustd: accept: {e}");
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
        };
        if connections.len() < max {
            connections.spawn_local(serve(stream));
        }
    }
    while connections.join_next().await.is_some() {}
}

pub async fn connection(stream: Stream, engine: mpsc::Sender<Msg>, closing: CancellationToken) {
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
                respond(id).send(Err(Problem::BadRequest { detail: e.to_string() }.into()));
            }
        }
    }
}

pub async fn read_line(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    read_line_within(reader, MAX_LINE_BYTES).await
}

pub async fn read_line_within(
    reader: &mut (impl AsyncBufRead + Unpin),
    max: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut line = vec![];
    let n = reader.take(max as u64 + 1).read_until(b'\n', &mut line).await?;
    match line.pop() {
        None => Ok(None),
        Some(b'\n') => Ok(Some(line)),
        Some(_) if n > max => Err(io::ErrorKind::FileTooLarge.into()),
        Some(_) => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

pub async fn write_lines(
    mut socket: WriteHalf,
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

    pub fn clone_state(&self) -> Rc<Cell<usize>> {
        self.queued.clone()
    }

    pub fn gone(&self) -> &CancellationToken {
        &self.gone
    }

    pub fn send(&self, message: &impl Serialize) -> bool {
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

pub fn encode(message: &impl Serialize) -> Arc<str> {
    let mut line = serde_json::to_string(message).expect("los mensajes siempre son serializables");
    line.push('\n');
    line.into()
}

pub struct Responder {
    outbox: Option<Outbox>,
    id: u64,
    _permit: OwnedSemaphorePermit,
}

impl Responder {
    pub fn outbox(&self) -> Option<&Outbox> {
        self.outbox.as_ref()
    }

    pub fn send(mut self, result: Result<Reply, Failure>) {
        self.reply(result);
    }

    fn reply(&mut self, result: Result<Reply, Failure>) {
        if let Some(outbox) = self.outbox.take() {
            outbox.send(&ServerMessage::Reply { id: self.id, result });
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.reply(Err(Problem::NoReply.into()));
    }
}
