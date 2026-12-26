use std::{
    collections::VecDeque,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use stardust_core::external::{Denied, Entrance, MAX_LINE_BYTES, Told, VERSION, socket_path};
use stardust_system::link::{
    Refusal,
    waiting::{self as link, ReadHalf, Stream},
};
use stardust_texts::{denied, t};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
    time::{Instant, sleep, timeout},
};

use crate::read_line_within;

const MAX_KEPT_BYTES: usize = 4 * 1024 * 1024;
const RETRY: Duration = Duration::from_secs(1);
const LAST_TRIES: Duration = Duration::from_secs(30);
const FLUSH_LIMIT: Duration = Duration::from_secs(1);

pub async fn report() -> Result<()> {
    let (mut lines, (out, written)) = (listen(), speak());
    let entrance = lines.recv().await.context(t!(cli_report.no_entrance))?;
    let who = match serde_json::from_slice(&entrance) {
        Ok(Entrance::Resume { run, key, .. }) => Some((run, key)),
        _ => None,
    };
    let path = socket_path(&stardust_system::runtime()?);
    let mut reporter = Reporter {
        path,
        lines,
        out,
        entrance,
        who,
        kept: VecDeque::new(),
        first: 2,
        entered: false,
        over: None,
    };
    let result = reporter.run().await;
    drop(reporter);
    let _ = timeout(FLUSH_LIMIT, written).await;
    result
}

fn listen() -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(16);
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = vec![];
            let read = (&mut input).take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line);
            if !matches!(read, Ok(n) if n > 0) {
                return;
            }
            if line.trim_ascii().is_empty() {
                continue;
            }
            if !line.ends_with(b"\n") && line.len() <= MAX_LINE_BYTES {
                line.push(b'\n');
            }
            if tx.blocking_send(line).is_err() {
                return;
            }
        }
    });
    rx
}

fn speak() -> (mpsc::UnboundedSender<Told>, oneshot::Receiver<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Told>();
    let (done, written) = oneshot::channel();
    thread::spawn(move || {
        while let Some(told) = rx.blocking_recv() {
            let line =
                serde_json::to_string(&told).expect("los mensajes siempre son serializables");
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "{line}").and_then(|()| out.flush());
        }
        let _ = done.send(());
    });
    (tx, written)
}

struct Reporter {
    path: PathBuf,
    lines: mpsc::Receiver<Vec<u8>>,
    out: mpsc::UnboundedSender<Told>,
    entrance: Vec<u8>,
    who: Option<(u32, String)>,
    kept: VecDeque<Vec<u8>>,
    first: u64,
    entered: bool,
    over: Option<Instant>,
}

impl Reporter {
    async fn run(&mut self) -> Result<()> {
        loop {
            let done = match link::connect(&self.path) {
                Ok(stream) => self.talk(stream).await?,
                Err(_) if self.entered => false,
                Err(Refusal::Broken(e)) => {
                    let path = self.path.display();
                    return Err(e).context(t!(cli.cannot_connect, path = path));
                }
                Err(Refusal::Unsafe(problem)) => return Err(problem.into()),
            };
            if done {
                return Ok(());
            }
            ensure!(self.entered, t!(cli.disconnected));
            ensure!(self.over.is_none_or(|at| at.elapsed() < LAST_TRIES), t!(cli_report.lost));
            sleep(RETRY).await;
        }
    }

    async fn talk(&mut self, stream: Stream) -> Result<bool> {
        let (read, mut write) = stream.into_split();
        let (to, mut sending) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(line) = sending.recv().await {
                if write.write_all(&line).await.is_err() {
                    return;
                }
            }
        });
        let mut reader = BufReader::new(read);
        let Some(Told::Hello { version }) = receive(&mut reader).await else { return Ok(false) };
        ensure!(version == VERSION, t!(cli.other_protocol, theirs = version, ours = VERSION));
        let returning = self.entered;
        let _ = to.send(match &self.who {
            Some((run, key)) if returning => self.returning(*run, key.clone())?,
            _ => self.entrance.clone(),
        });
        match receive(&mut reader).await {
            Some(Told::Resumed { .. }) if returning => {}
            Some(told @ (Told::Opened { .. } | Told::Resumed { .. })) => {
                if let Told::Opened { run, key } = &told {
                    self.who = Some((*run, key.clone()));
                }
                self.tell(told);
            }
            Some(Told::Refused { reason: Denied::Closed }) if returning => return Ok(true),
            Some(Told::Refused { reason }) if returning && reason.passes() => return Ok(false),
            Some(Told::Refused { reason }) => return self.refused(reason),
            _ => return Ok(false),
        }
        self.entered = true;
        let base = self.first;
        for line in &self.kept {
            let _ = to.send(line.clone());
        }
        let mut to = self.over.is_none().then_some(to);
        loop {
            let room = self.kept.iter().map(Vec::len).sum::<usize>() < MAX_KEPT_BYTES;
            tokio::select! {
                line = self.lines.recv(), if to.is_some() && room => match line {
                    Some(line) => {
                        if let Some(to) = &to {
                            let _ = to.send(line.clone());
                        }
                        self.kept.push_back(line);
                    }
                    None => {
                        self.over = Some(Instant::now());
                        to = None;
                    }
                },
                told = receive(&mut reader) => match told {
                    None => return Ok(self.over.is_some() && self.kept.is_empty()),
                    Some(Told::Saved { line }) => {
                        while self.first < (base + line).saturating_sub(1)
                            && self.kept.pop_front().is_some()
                        {
                            self.first += 1;
                        }
                    }
                    Some(Told::Rejected { line, reason }) => {
                        self.tell(Told::Rejected { line: (base + line).saturating_sub(2), reason });
                    }
                    Some(Told::Refused { reason }) if reason.passes() => return Ok(false),
                    Some(Told::Refused { reason }) => return self.refused(reason),
                    Some(Told::Deleted) => {
                        self.tell(Told::Deleted);
                        bail!(t!(cli_report.deleted));
                    }
                    Some(told) => self.tell(told),
                },
            }
        }
    }

    fn returning(&self, run: u32, key: String) -> Result<Vec<u8>> {
        let resume = Entrance::Resume { version: VERSION, run, key, can: None };
        let mut line = serde_json::to_vec(&resume)?;
        line.push(b'\n');
        Ok(line)
    }

    fn tell(&self, told: Told) {
        let _ = self.out.send(told);
    }

    fn refused(&self, reason: Denied) -> Result<bool> {
        self.tell(Told::Refused { reason: reason.clone() });
        bail!(t!(cli_report.refused, reason = denied(&reason)))
    }
}

async fn receive(reader: &mut BufReader<ReadHalf>) -> Option<Told> {
    let line = read_line_within(reader, 2 * MAX_LINE_BYTES).await.ok()??;
    serde_json::from_slice(&line).ok()
}
