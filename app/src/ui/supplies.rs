use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{App, Context, Div, Entity, Global, Task, div, prelude::*, relative};
use stardust_texts::t;

use super::{act, widgets::*};
use crate::{
    model::Model,
    settings::Settings,
    supplies::{self, Fault, Progress, megabytes},
    text::live,
    theme::*,
};

pub const GLANCE: Duration = Duration::from_millis(150);

pub struct Downloads {
    pub hint: bool,
    pub step: Step,
    last: Option<(PathBuf, Vec<String>)>,
    pub finished: usize,
    succeeded: bool,
}

pub enum Step {
    Idle,
    Working { progress: Progress, stop: Arc<AtomicBool>, _task: Task<()> },
    Failed(String),
}

struct Shared(Entity<Downloads>);

impl Global for Shared {}

pub fn downloads(cx: &mut App) -> Entity<Downloads> {
    if let Some(Shared(downloads)) = cx.try_global() {
        return downloads.clone();
    }
    let hint = !Settings::load().supplies_hint_off;
    let new =
        cx.new(|_| Downloads { hint, step: Step::Idle, last: None, finished: 0, succeeded: false });
    cx.set_global(Shared(new.clone()));
    new
}

impl Downloads {
    pub fn is_working(&self) -> bool {
        matches!(self.step, Step::Working { .. })
    }

    pub fn is_stopping(&self) -> bool {
        matches!(&self.step, Step::Working { stop, .. } if stop.load(Ordering::Relaxed))
    }

    pub fn start(&mut self, folder: PathBuf, kinds: Vec<String>, cx: &mut Context<Self>) {
        if self.is_working() {
            return;
        }
        self.last = Some((folder.clone(), kinds.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, progress) = async_channel::unbounded();
        let done = cx.background_spawn({
            let stop = stop.clone();
            async move {
                supplies::fetch(&folder, &kinds, &stop, |progress| {
                    let _ = tell.send_blocking(progress);
                })
            }
        });
        let task = cx.spawn(async move |this, cx| {
            while let Ok(mut now) = progress.recv().await {
                while let Ok(newer) = progress.try_recv() {
                    now = newer;
                }
                let _ = this.update(cx, |this, cx| {
                    if let Step::Working { progress, .. } = &mut this.step {
                        *progress = now;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(GLANCE).await;
            }
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                (this.finished, this.succeeded) = (this.finished + 1, done.is_ok());
                this.step = match done {
                    Ok(()) | Err(Fault::Stopped) => Step::Idle,
                    Err(Fault::Failed(reason)) => Step::Failed(reason),
                };
                cx.notify();
            });
        });
        self.step = Step::Working { progress: Progress::default(), stop, _task: task };
        cx.notify();
    }

    pub fn brought(&self, wanted: &[String]) -> bool {
        let brought = self.last.as_ref().filter(|_| self.succeeded && !self.is_working());
        brought.is_some_and(|(_, kinds)| wanted.iter().all(|kind| kinds.contains(kind)))
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some((folder, kinds)) = self.last.clone() {
            self.start(folder, kinds, cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Step::Working { stop, .. } = &self.step {
            stop.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    pub fn show_hint(&mut self, on: bool, model: &Entity<Model>, cx: &mut Context<Self>) {
        self.hint = on;
        let settings = Settings { supplies_hint_off: !on, ..Settings::load() };
        if let Err(e) = settings.save() {
            act(model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
        }
        cx.notify();
    }

    pub fn renew(&mut self, cx: &mut Context<Self>) {
        (self.finished, self.succeeded) = (self.finished + 1, false);
        cx.notify();
    }

    pub fn forget(&mut self, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Failed(_)) {
            self.step = Step::Idle;
            cx.notify();
        }
    }

    pub fn told(&self) -> Option<String> {
        let Step::Working { progress, .. } = &self.step else { return None };
        Some(match progress.total {
            _ if self.is_stopping() => t!(supplies.stopping).to_owned(),
            0 => t!(supplies.connecting).to_owned(),
            total => {
                t!(supplies.progress, done = progress.done / 1_000_000, total = megabytes(total))
            }
        })
    }

    pub fn bar(&self) -> Option<Div> {
        let Step::Working { progress, .. } = &self.step else { return None };
        Some(bar(progress))
    }
}

pub fn bar(progress: &Progress) -> Div {
    let fill =
        div().h_full().w(relative(progress.share())).rounded_full().bg(COLOR_ACCENT_CERENKOV);
    div().h(px(4.)).rounded_full().bg(veil(0.1)).overflow_hidden().child(fill)
}
