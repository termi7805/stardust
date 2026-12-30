use std::time::Duration;

use stardust_core::{
    text::clean,
    watch::{Heard, MAX_LINE_BYTES},
};
use stardust_system::link::waiting::Stream;
use tokio::{io::BufReader, sync::mpsc, time::timeout};

use crate::{
    engine::{Msg, now_ms},
    server::read_line_within,
    text::clip,
};

pub const MAX_CONNECTIONS: usize = 128;
const LINE_LIMIT: Duration = Duration::from_secs(2);

pub async fn connection(stream: Stream, engine: mpsc::Sender<Msg>) {
    let (read, _write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let line = timeout(LINE_LIMIT, read_line_within(&mut reader, MAX_LINE_BYTES)).await;
    let Ok(Ok(Some(line))) = line else { return };
    if let Some(heard) = read_heard(&line) {
        let _ = engine.send(Msg::Heard(Box::new(heard))).await;
    }
}

fn read_heard(line: &[u8]) -> Option<Heard> {
    let heard: Heard = serde_json::from_slice(line).ok()?;
    heard.fitted(now_ms(), |text, max| clip(&clean(text), max))
}
