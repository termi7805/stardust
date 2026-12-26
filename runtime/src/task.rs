use std::{
    collections::VecDeque,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Result, bail};
use stardust_core::{Problem, ProjectTask};
use stardust_system::process::{self, Pipe};
use tokio::{
    io::AsyncReadExt,
    sync::mpsc,
    time::{Instant, sleep, sleep_until},
};
use tokio_util::sync::CancellationToken;

use crate::{
    run::Limits,
    sandbox::{Quota, Running, SCRIPT, Sandbox, Tools},
    text::{self, Line, Lines},
};

const FLUSH_EVERY: Duration = Duration::from_millis(150);
const MAX_LINE: usize = 16 * 1024;
const MAX_BATCH: usize = 1000;

#[derive(Clone, Debug)]
pub struct TaskRequest {
    pub name: String,
    pub command: String,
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
    let mut sandbox = Sandbox::new(tools, &request.name, quota)?;
    sandbox.developer()?;
    if let Some(port) = request.port {
        sandbox.publish(port);
        sandbox.env(ProjectTask::PORT, port.to_string());
    }
    sandbox.file(request.command.as_bytes(), Path::new(SCRIPT))?;
    match &request.trees {
        Some(trees) => sandbox.checkout(&request.worktree, Some(trees)).await?,
        None => sandbox.worktree(&request.repo, &request.worktree, true).await?,
    }
    let (reader, writer) = std::io::pipe()?;
    let pipe = process::pipe(reader)?;
    let program: [OsString; 2] = ["/bin/sh".into(), SCRIPT.into()];
    let stdout = writer.try_clone()?.into();
    let mut running = sandbox.spawn(&program, Stdio::null(), stdout, writer.into()).await?;
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Problem::Cancelled.into()),
        () = sleep(Duration::from_secs(timeout_secs)) => {
            Err(Problem::TimedOut { secs: timeout_secs }.into())
        }
        result = follow(&mut running, pipe, &output) => result,
    };
    running.finish().await?;
    result
}

async fn follow(
    running: &mut Running,
    mut pipe: Pipe,
    output: &mpsc::Sender<Output>,
) -> Result<Option<i32>> {
    let (mut lines, mut buf, mut found) = (Lines::new(MAX_LINE, true), vec![0; 32 * 1024], vec![]);
    let (mut fresh, mut flush_at) = (Output::default(), None);
    loop {
        let n = tokio::select! {
            () = sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                flush_at = None;
                let _ = output.send(std::mem::take(&mut fresh)).await;
                continue;
            }
            n = pipe.read(&mut buf) => n?,
        };
        lines.feed(&buf[..n], &mut found);
        if n == 0 {
            lines.finish(&mut found);
        }
        for line in found.drain(..) {
            if let Line::Text(line) = line {
                fresh.push(shown(&line));
            }
        }
        if n == 0 {
            break;
        }
        if !fresh.is_empty() {
            flush_at.get_or_insert_with(|| Instant::now() + FLUSH_EVERY);
        }
    }
    if !fresh.is_empty() {
        let _ = output.send(fresh).await;
    }
    running.wait().await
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
