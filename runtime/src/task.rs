use std::{
    collections::VecDeque,
    path::PathBuf,
    time::Duration,
};

use anyhow::{Result, bail};
use stardust_core::{PermissionMode, Problem, ProjectTask};
use stardust_system::process::{self, Pipe};
use tokio::{
    io::AsyncReadExt,
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    run::Limits,
    sandbox::{Quota, Runner, Stream, Tools, paths::SCRIPT_NAME},
    text::{self, Line, Lines},
};

const FLUSH_EVERY: Duration = Duration::from_millis(150);
const LAST_WORDS: Duration = Duration::from_secs(1);
const MAX_LINE: usize = 16 * 1024;
const MAX_BATCH: usize = 1000;

#[derive(Clone, Debug)]
pub struct TaskRequest {
    pub name: String,
    pub command: String,
    pub mode: PermissionMode,
    pub repo: PathBuf,
    pub worktree: PathBuf,
    pub trees: Option<PathBuf>,
    pub port: Option<u16>,
    pub limits: Limits,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub skipped: u64,
    pub lines: VecDeque<String>,
}

impl Output {
    pub fn push(&mut self, line: String) {
        if self.lines.len() == MAX_BATCH {
            self.lines.pop_front();
            self.skipped += 1;
        }
        self.lines.push_back(line);
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

pub async fn run(
    request: TaskRequest,
    output: mpsc::Sender<Output>,
    cancel: CancellationToken,
) -> Result<Option<i32>> {
    run_with(&Tools::detect()?, request, output, cancel).await
}

pub async fn run_with(
    tools: &Tools,
    request: TaskRequest,
    output: mpsc::Sender<Output>,
    cancel: CancellationToken,
) -> Result<Option<i32>> {
    if cancel.is_cancelled() {
        bail!(Problem::Cancelled);
    }
    let Limits { memory_mb, max_tasks, timeout_secs, .. } = request.limits;
    let quota = Quota { memory_mb, max_tasks, timeout_secs };
    let mut runner = Runner::new(request.mode, tools, &request.name, quota)?;
    runner.developer()?;
    if let Some(port) = request.port {
        let inner_port = runner.publish(port)?;
        runner.env(ProjectTask::PORT, inner_port.to_string());
    }
    let script = runner.stage_file(SCRIPT_NAME, request.command.as_bytes())?;
    match &request.trees {
        Some(trees) => runner.checkout(&request.worktree, Some(trees)).await?,
        None => runner.worktree(&request.repo, &request.worktree, true).await?,
    }
    let (reader, writer) = std::io::pipe()?;
    let pipe = process::pipe(reader)?;
    let program = runner.shell_file(&script);
    let stdout = Stream::Writer(writer.try_clone()?);
    let mut running =
        runner.spawn(&program, Stream::Null, stdout, Stream::Writer(writer)).await?;
    let mut reader = Reader::new(pipe, output);
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Problem::Cancelled.into()),
        () = sleep(Duration::from_secs(timeout_secs)) => {
            Err(Problem::TimedOut { secs: timeout_secs }.into())
        }
        result = async {
            reader.read().await?;
            running.wait().await
        } => result,
    };
    let finished = running.finish().await;
    let _ = timeout(LAST_WORDS, reader.read()).await;
    reader.flush().await;
    finished?;
    result
}

struct Reader {
    pipe: Pipe,
    output: mpsc::Sender<Output>,
    lines: Lines,
    fresh: Output,
    flush_at: Option<Instant>,
    ended: bool,
}

impl Reader {
    fn new(pipe: Pipe, output: mpsc::Sender<Output>) -> Self {
        let (lines, fresh) = (Lines::new(MAX_LINE, true), Output::default());
        Self { pipe, output, lines, fresh, flush_at: None, ended: false }
    }

    async fn read(&mut self) -> Result<()> {
        let (mut buf, mut found) = (vec![0; 32 * 1024], vec![]);
        while !self.ended {
            let n = tokio::select! {
                () = sleep_until(self.flush_at.unwrap_or_else(Instant::now)),
                    if self.flush_at.is_some() =>
                {
                    self.flush().await;
                    continue;
                }
                n = self.pipe.read(&mut buf) => n?,
            };
            self.lines.feed(&buf[..n], &mut found);
            if n == 0 {
                self.lines.finish(&mut found);
                self.ended = true;
            }
            for line in found.drain(..) {
                if let Line::Text(line) = line {
                    self.fresh.push(shown(&line));
                }
            }
            if !self.fresh.is_empty() {
                self.flush_at.get_or_insert_with(|| Instant::now() + FLUSH_EVERY);
            }
        }
        self.flush().await;
        Ok(())
    }

    async fn flush(&mut self) {
        if !self.fresh.is_empty()
            && let Ok(place) = self.output.reserve().await
        {
            place.send(std::mem::take(&mut self.fresh));
        }
        self.flush_at = None;
    }
}

fn shown(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    let last = line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default();
    text::truncate(text::clean(last), text::MAX_LINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_redraws_itself_only_keeps_its_last_state() {
        assert_eq!(shown(b"10%\r50%\r100%\r"), "100%");
        assert_eq!(shown("listo\r".as_bytes()), "listo");
    }

    #[test]
    fn a_flood_only_keeps_its_end() {
        let mut output = Output::default();
        (0..MAX_BATCH + 7).for_each(|n| output.push(n.to_string()));
        assert_eq!((output.skipped, output.lines.len()), (7, MAX_BATCH));
        assert_eq!(output.lines[0], "7");
    }
}
