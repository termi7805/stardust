use std::{io::ErrorKind, time::Duration};

use serde::de::DeserializeOwned;
use serde_json::Value;
use stardust_core::{
    external::{Denied, Entrance, MAX_LINE_BYTES, Told, VERSION, admitted},
    run::{Rejected, Report},
    text::clean,
};
use stardust_system::link::waiting::Stream;
use tokio::{
    io::{AsyncBufRead, BufReader},
    sync::{mpsc, oneshot},
    task::spawn_local,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    engine::{Msg, now_ms},
    server::{Outbox, read_line_within, write_lines},
};

pub const MAX_CONNECTIONS: usize = 32;
const ENTRANCE_LIMIT: Duration = Duration::from_secs(10);
const FLUSH_LIMIT: Duration = Duration::from_secs(1);
const BURST: f64 = 200.;
const PER_SECOND: f64 = 50.;
const BYTES_PER_TOKEN: f64 = 4096.;

pub enum ExternalMsg {
    Enter { entrance: Entrance, line: Line, entered: oneshot::Sender<bool> },
    Report { from: Outbox, line: u64, bytes: usize, report: Result<Report, Rejected> },
    Gone { from: Outbox, done: oneshot::Sender<()> },
}

#[derive(Clone)]
pub struct Line {
    pub outbox: Outbox,
    pub over: CancellationToken,
}

pub async fn connection(stream: Stream, engine: mpsc::Sender<Msg>, closing: CancellationToken) {
    let (read, write) = stream.into_split();
    let (outbox, lines) = Outbox::new();
    outbox.send(&Told::Hello { version: VERSION });
    let mut writer = spawn_local(write_lines(write, lines, outbox.clone_state()));
    let line = Line { outbox: outbox.clone(), over: CancellationToken::new() };
    let over = line.over.clone();
    let listening = tokio::select! {
        _ = listen(BufReader::new(read), line, &engine) => true,
        _ = over.cancelled() => true,
        _ = closing.cancelled() => true,
        _ = outbox.gone().cancelled() => false,
        _ = &mut writer => false,
    };
    let (done, told) = oneshot::channel();
    let gone = Msg::External(ExternalMsg::Gone { from: outbox.clone(), done });
    if engine.send(gone).await.is_ok() {
        let _ = told.await;
    }
    drop(outbox);
    if listening {
        let _ = timeout(FLUSH_LIMIT, &mut writer).await;
    }
    writer.abort();
}

async fn listen(mut reader: impl AsyncBufRead + Unpin, line: Line, engine: &mpsc::Sender<Msg>) {
    let outbox = line.outbox.clone();
    let refuse = |reason| {
        outbox.send(&Told::Refused { reason });
    };
    let first = timeout(ENTRANCE_LIMIT, read_line_within(&mut reader, MAX_LINE_BYTES)).await;
    let entrance = match first {
        Err(_) => return refuse(Denied::TooLate),
        Ok(Err(e)) if e.kind() == ErrorKind::FileTooLarge => return refuse(too_long()),
        Ok(Ok(Some(first))) => enters(&first),
        Ok(_) => return,
    };
    let entrance = match entrance {
        Ok(entrance) => entrance,
        Err(reason) => return refuse(reason),
    };
    let (entered, answer) = oneshot::channel();
    let enter = ExternalMsg::Enter { entrance, line, entered };
    if engine.send(Msg::External(enter)).await.is_err() || !answer.await.unwrap_or(false) {
        return;
    }
    let mut pace = Pace::new();
    for number in 2.. {
        let line = match read_line_within(&mut reader, MAX_LINE_BYTES).await {
            Ok(Some(line)) => line,
            Err(e) if e.kind() == ErrorKind::FileTooLarge => return refuse(too_long()),
            _ => return,
        };
        pace.wait(line.len()).await;
        let report = read(&line)
            .map_err(|()| Rejected::BadMessage)
            .and_then(|report| admitted(report, now_ms()));
        let kept = report.as_ref().ok().and_then(|report| serde_json::to_string(report).ok());
        let bytes = kept.map_or(0, |kept| kept.len());
        let from = outbox.clone();
        let report = ExternalMsg::Report { from, line: number, bytes, report };
        if engine.send(Msg::External(report)).await.is_err() {
            return;
        }
    }
}

fn too_long() -> Denied {
    Denied::TooLong { max: MAX_LINE_BYTES as u32 }
}

fn enters(line: &[u8]) -> Result<Entrance, Denied> {
    let value: Value = serde_json::from_slice(line).map_err(|_| Denied::BadMessage)?;
    let version = value.get("version").and_then(Value::as_u64).ok_or(Denied::BadMessage)?;
    if version != u64::from(VERSION) {
        return Err(Denied::Version { expected: VERSION });
    }
    cleaned(value).map_err(|()| Denied::BadMessage)
}

fn read<T: DeserializeOwned>(line: &[u8]) -> Result<T, ()> {
    cleaned(serde_json::from_slice(line).map_err(drop)?)
}

fn cleaned<T: DeserializeOwned>(mut value: Value) -> Result<T, ()> {
    fn walk(value: &mut Value) {
        match value {
            Value::String(text) => *text = clean(text),
            Value::Array(all) => all.iter_mut().for_each(walk),
            Value::Object(all) => all.values_mut().for_each(walk),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    walk(&mut value);
    serde_json::from_value(value).map_err(drop)
}

struct Pace {
    left: f64,
    at: Instant,
}

impl Pace {
    fn new() -> Self {
        Self { left: BURST, at: Instant::now() }
    }

    async fn wait(&mut self, bytes: usize) {
        let cost = 1. + bytes as f64 / BYTES_PER_TOKEN;
        let now = Instant::now();
        let earned = now.duration_since(self.at).as_secs_f64() * PER_SECOND;
        self.left = (self.left + earned).min(BURST) - cost;
        self.at = now;
        if self.left < 0. {
            sleep(Duration::from_secs_f64(-self.left / PER_SECOND)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::run::Abilities;

    use super::*;

    #[test]
    fn an_entrance_says_its_version_first() {
        let expected = Denied::Version { expected: VERSION };
        for later in [r#"{"version":2}"#, r#"{"version":9,"type":"otra","x":[]}"#] {
            assert_eq!(enters(later.as_bytes()), Err(expected.clone()));
        }
        for bad in ["", "hola", "[]", "{}", r#"{"type":"open"}"#, r#"{"version":1,"type":"x"}"#] {
            assert_eq!(enters(bad.as_bytes()), Err(Denied::BadMessage), "{bad}");
        }
        let open = br#"{"type":"open","version":1,"program":"\u001b[31mci\u202e","title":"x"}"#;
        let can = Abilities::default();
        let (program, title) = ("ci‹U+202E›".into(), "x".into());
        assert_eq!(enters(open), Ok(Entrance::Open { version: 1, program, title, can }));
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_goes_too_fast_waits() {
        let mut pace = Pace::new();
        let start = Instant::now();
        for _ in 0..BURST as usize {
            pace.wait(0).await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        for _ in 0..PER_SECOND as usize * 10 {
            pace.wait(0).await;
        }
        assert!(start.elapsed() >= Duration::from_secs(9), "{:?}", start.elapsed());
        let start = Instant::now();
        for _ in 0..10 {
            pace.wait(MAX_LINE_BYTES).await;
        }
        assert!(start.elapsed() >= Duration::from_secs(9), "{:?}", start.elapsed());
    }
}
