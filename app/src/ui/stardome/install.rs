use std::{
    cmp::Ordering as Order,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{App, Context, Div, Stateful, Task, div, prelude::*};
use stardust_core::NodeStatus;
use stardust_texts::t;

use super::{StardomeView, WORDS, wide, words};
use crate::{
    history::History,
    install::{self, Fault, HOME, Release, Version},
    review::{self, MAX_TEXT, Trouble},
    rules::Place,
    supplies::{Progress, megabytes},
    text::clean,
    theme::*,
    ui::{
        reviews::reviews,
        supplies::{GLANCE, bar},
        widgets::*,
    },
};

#[derive(Default)]
pub struct Installed {
    brought: Option<PathBuf>,
    own: bool,
}

#[derive(Default)]
pub struct Getting {
    step: Step,
    task: Option<Task<()>>,
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    Asking(Arc<AtomicBool>),
    Unpublished,
    Found(Release),
    Working {
        progress: Progress,
        stop: Arc<AtomicBool>,
    },
    Failed(Fault, Option<Release>),
    Weighing,
    Leaving {
        kept: bool,
        erase: bool,
    },
    Removing,
    InUse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    New,
    Newer,
    Same,
    Older,
    Unknown,
}

impl Installed {
    pub fn look() -> Self {
        install::recover();
        Self { brought: review::brought(None), own: review::own_program().is_some() }
    }

    fn can_get(&self, standing: Standing) -> bool {
        self.brought.is_none() && !matches!(standing, Standing::Same | Standing::Older)
    }
}

impl Standing {
    fn of(version: Option<&Result<String, Trouble>>, last: Version) -> Self {
        let now = match version {
            None | Some(Err(Trouble::Missing)) => return Self::New,
            Some(Err(_)) => return Self::Unknown,
            Some(Ok(now)) => Version::read(now),
        };
        match now.map(|now| last.cmp(&now)) {
            None => Self::Unknown,
            Some(Order::Greater) => Self::Newer,
            Some(Order::Equal) => Self::Same,
            Some(Order::Less) => Self::Older,
        }
    }
}

fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    clean(path.strip_prefix(r"\\?\").unwrap_or(&path), MAX_TEXT)
}

impl StardomeView {
    fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.getting.step = step;
        cx.notify();
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let asked = stop.clone();
        let found = cx.background_spawn(async move { install::latest(&asked) });
        self.getting.task = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                let step = match found {
                    Ok(Some(release)) => Step::Found(release),
                    Ok(None) => Step::Unpublished,
                    Err(Fault::Stopped) => Step::Idle,
                    Err(fault) => Step::Failed(fault, None),
                };
                this.step(step, cx);
            });
        }));
        self.step(Step::Asking(stop), cx);
    }

    fn get(&mut self, release: Release, cx: &mut Context<Self>) {
        let standing = Standing::of(self.version.as_ref(), release.version);
        if !self.installed.can_get(standing) {
            return self.step(Step::Idle, cx);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, news) = async_channel::unbounded();
        let done = cx.background_spawn({
            let (stop, release) = (stop.clone(), release.clone());
            async move {
                install::install(&release, &stop, |progress| {
                    let _ = tell.send_blocking(progress);
                })
            }
        });
        self.getting.task = Some(cx.spawn(async move |this, cx| {
            while let Ok(mut now) = news.recv().await {
                while let Ok(newer) = news.try_recv() {
                    now = newer;
                }
                let _ = this.update(cx, |this, cx| {
                    if let Step::Working { progress, .. } = &mut this.getting.step {
                        *progress = now;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(GLANCE).await;
            }
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                let step = match done {
                    Ok(()) | Err(Fault::Stopped) => Step::Idle,
                    Err(fault) => Step::Failed(fault, Some(release)),
                };
                this.renew(cx);
                this.step(step, cx);
            });
        }));
        self.step(Step::Working { progress: Progress::default(), stop }, cx);
    }

    fn renew(&mut self, cx: &mut Context<Self>) {
        reviews(&self.model, cx).update(cx, |reviews, cx| reviews.set_up(cx));
        self.version = None;
        self.enter(cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        match &self.getting.step {
            Step::Asking(stop) | Step::Working { stop, .. } => {
                stop.store(true, Ordering::Relaxed);
                cx.notify();
            }
            _ => self.step(Step::Idle, cx),
        }
    }

    fn in_use(&self, cx: &Context<Self>) -> bool {
        let jobs = &self.model.read(cx).jobs;
        let mut nodes = jobs.iter().flat_map(|job| &job.nodes);
        let reviews =
            nodes.any(|node| node.spec.kind.is_security() && node.status == NodeStatus::Running);
        self.installed.brought.is_none() && (reviews || self.downloads.read(cx).is_working())
    }

    fn weigh(&mut self, cx: &mut Context<Self>) {
        if self.installed.brought.is_some() {
            return self.step(Step::Leaving { kept: false, erase: false }, cx);
        }
        let history = cx.background_spawn(async { History::read(&Place::Default) });
        self.getting.task = Some(cx.spawn(async move |this, cx| {
            let kept = history.await.is_ok_and(|history| history.any);
            let _ = this.update(cx, |this, cx| {
                this.step(Step::Leaving { kept, erase: false }, cx);
            });
        }));
        self.step(Step::Weighing, cx);
    }

    fn uninstall(&mut self, erase: bool, cx: &mut Context<Self>) {
        if self.in_use(cx) {
            return self.step(Step::InUse, cx);
        }
        let on = self.findings.on;
        let alone = self.installed.brought.is_none();
        if alone {
            self.set(|settings| settings.findings = false, cx);
            reviews(&self.model, cx).update(cx, |reviews, _| reviews.halt());
        }
        let done = cx.background_spawn(async move {
            if alone {
                review::rest();
            }
            install::remove(erase)
        });
        self.getting.task = Some(cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                let step = match done {
                    Ok(()) => Step::Idle,
                    Err(fault) => {
                        this.set(|settings| settings.findings = on, cx);
                        Step::Failed(fault, None)
                    }
                };
                this.renew(cx);
                this.step(step, cx);
            });
        }));
        self.step(Step::Removing, cx);
    }

    fn close(&self, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        button("close-getting", label, Look::Ghost, true)
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
    }

    fn asks(
        &self,
        id: &'static str,
        label: &'static str,
        look: Look,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        button(id, label, look, true).on_click(cx.listener(|this, _, _, cx| this.check(cx)))
    }

    fn leaves(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        button("remove-program", t!(install.remove), Look::Ghost, true)
            .on_click(cx.listener(|this, _, _, cx| this.weigh(cx)))
    }

    fn resting(&self, cx: &mut Context<Self>) -> Div {
        let accent = Look::Solid(COLOR_ACCENT_CERENKOV);
        let Installed { brought, own } = &self.installed;
        let about = match brought {
            Some(place) => t!(install.brought, place = shown(place)),
            None if *own => t!(install.own).to_owned(),
            None if !install::is_possible() => {
                let row = words(t!(install.name), Fault::NoSystem.to_string());
                return wide().child(row);
            }
            None => {
                let ask = self.asks("install-program", t!(install.install), accent, cx);
                return wide().child(words(t!(install.name), t!(install.about))).child(ask);
            }
        };
        wide()
            .child(words(t!(install.updates), about))
            .when(brought.is_none(), |row| row.child(self.leaves(cx)))
            .child(self.asks("check-updates", t!(install.check), Look::Soft, cx))
    }

    fn found(&self, release: &Release, cx: &mut Context<Self>) -> Vec<Div> {
        let Release { version, size } = release;
        let size = megabytes(*size);
        let brought = self.installed.brought.as_deref().map(shown);
        let standing = Standing::of(self.version.as_ref(), *version);
        let get = |label, cx: &mut Context<Self>| {
            let release = release.clone();
            button("get-program", label, Look::Solid(COLOR_ACCENT_CERENKOV), true)
                .on_click(cx.listener(move |this, _, _, cx| this.get(release.clone(), cx)))
        };
        let see = || {
            button("see-program", t!(install.see), Look::Soft, true).on_click(
                |_, _, cx: &mut App| cx.open_url(&format!("https://{HOME}/releases/latest")),
            )
        };
        let (title, about) = match (standing, brought) {
            (Standing::Same, _) => {
                let title = t!(install.current, version = version);
                return vec![self.settled(t!(install.updates), title, cx)];
            }
            (Standing::Older, _) => {
                let title = t!(install.ahead, version = version);
                return vec![self.settled(t!(install.updates), title, cx)];
            }
            (Standing::New, None) => {
                let folder = review::own_folder().as_deref().map(shown).unwrap_or_default();
                let about = t!(install.offer_note, from = HOME, folder = folder);
                let note = muted().text_size(SMALL).child(t!(install.unsigned));
                let row = wide()
                    .child(words(t!(install.offer, version = version, size = size), about))
                    .child(note.w_full())
                    .child(div().flex_1())
                    .child(self.close(t!(common.cancel), cx))
                    .child(get(t!(install.download), cx));
                return vec![row];
            }
            (Standing::Newer | Standing::New, Some(place)) => (
                t!(install.newer_brought, version = version),
                t!(install.newer_brought_note, place = place),
            ),
            (Standing::Unknown, Some(place)) => {
                (t!(install.last, version = version), t!(install.brought, place = place))
            }
            (Standing::Newer | Standing::Unknown, None) => {
                let title = t!(install.newer, version = version, size = size);
                let row = wide()
                    .child(words(title, t!(install.newer_note, from = HOME)))
                    .child(self.close(t!(common.cancel), cx))
                    .child(get(t!(install.update), cx));
                return vec![row];
            }
        };
        let close = self.close(t!(common.close), cx);
        vec![wide().child(words(title, about)).child(close).child(see())]
    }

    fn settled(&self, title: &'static str, text: String, cx: &mut Context<Self>) -> Div {
        wide().child(words(title, text)).child(self.close(t!(common.close), cx)).child(self.asks(
            "check-again",
            t!(install.again),
            Look::Soft,
            cx,
        ))
    }

    fn working(&self, progress: &Progress, stop: &AtomicBool, cx: &mut Context<Self>) -> Div {
        let stopping = stop.load(Ordering::Relaxed);
        let Progress { done, total, .. } = *progress;
        let told = match total {
            _ if stopping => t!(supplies.stopping).to_owned(),
            0 => t!(supplies.connecting).to_owned(),
            _ if done >= total => t!(install.checking).to_owned(),
            _ => t!(supplies.progress, done = done / 1_000_000, total = megabytes(total)),
        };
        let cancel = button("stop-getting", t!(common.cancel), Look::Soft, !stopping)
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)));
        wide().child(words("Stardome", told)).child(cancel).child(bar(progress).w_full())
    }

    fn failed(&self, fault: &Fault, release: Option<&Release>, cx: &mut Context<Self>) -> Div {
        let release = release.cloned();
        let removal = matches!(fault, Fault::NotRemoved(_));
        let again = button("retry-getting", t!(supplies.retry), Look::Soft, true).on_click(
            cx.listener(move |this, _, _, cx| match &release {
                _ if removal => this.weigh(cx),
                Some(release) => this.get(release.clone(), cx),
                None => this.check(cx),
            }),
        );
        let told = div().flex_1().min_w(px(WORDS)).text_color(COLOR_SEMANTIC_FAULT);
        wide()
            .child(told.text_size(SMALL).child(fault.to_string()))
            .child(self.close(t!(common.close), cx))
            .child(again)
    }

    fn leaving(&self, kept: bool, erase: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let options = [(false, t!(install.keep)), (true, t!(install.erase))];
        let options = options.map(|(one, label)| {
            tab(("erase-history", one as usize), label, one == erase).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.step(Step::Leaving { kept, erase: one }, cx);
                },
            ))
        });
        let history = kept.then(|| {
            wide()
                .child(words(t!(install.sure_history), t!(install.sure_history_note)))
                .child(div().flex_none().flex().gap_1().children(options))
        });
        let note = match self.installed.brought {
            Some(_) => t!(install.spare_note),
            None => t!(install.sure_note),
        };
        let remove = Look::Solid(COLOR_SEMANTIC_FAULT);
        let remove = button("really-remove", t!(install.remove), remove, true)
            .on_click(cx.listener(move |this, _, _, cx| this.uninstall(erase, cx)));
        let ask = wide()
            .child(words(t!(install.sure), note))
            .child(self.close(t!(common.cancel), cx))
            .child(remove);
        history.into_iter().chain([ask]).collect()
    }

    pub(super) fn getting(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let told = |text: &'static str| wide().child(words("Stardome", text));
        match &self.getting.step {
            Step::Idle if self.version.is_none() => vec![],
            Step::Idle => {
                let spare = (self.installed.brought.is_some() && self.installed.own).then(|| {
                    wide()
                        .child(words(t!(install.spare), t!(install.spare_note)))
                        .child(self.leaves(cx))
                });
                [self.resting(cx)].into_iter().chain(spare).collect()
            }
            Step::Asking(stop) => {
                let stopping = stop.load(Ordering::Relaxed);
                let text = if stopping { t!(supplies.stopping) } else { t!(install.asking) };
                let stop = button("stop-asking", t!(common.cancel), Look::Soft, !stopping);
                let stop = stop.on_click(cx.listener(|this, _, _, cx| this.cancel(cx)));
                vec![told(text).child(stop)]
            }
            Step::Unpublished => {
                let (title, text) = match self.version {
                    Some(Err(Trouble::Missing)) => (t!(install.name), t!(install.unpublished)),
                    _ => (t!(install.updates), t!(install.unpublished_now)),
                };
                vec![self.settled(title, text.to_owned(), cx)]
            }
            Step::Found(release) => self.found(release, cx),
            Step::Working { progress, stop } => vec![self.working(progress, stop, cx)],
            Step::Failed(fault, release) => vec![self.failed(fault, release.as_ref(), cx)],
            Step::Weighing => vec![told(t!(install.weighing))],
            Step::Leaving { kept, erase } => self.leaving(*kept, *erase, cx),
            Step::Removing => vec![told(t!(install.removing))],
            Step::InUse => {
                vec![told(t!(install.busy)).child(self.close(t!(common.close), cx))]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_there_is_is_compared_with_the_last_version() {
        let last = Version::read("0.2.0").unwrap();
        let of = |now: &str| Standing::of(Some(&Ok(now.to_owned())), last);
        assert_eq!(of("0.1.9"), Standing::Newer);
        assert_eq!(of("0.2.0-rc.1"), Standing::Newer);
        assert_eq!(of("0.2.0"), Standing::Same);
        assert_eq!(of("0.10.0"), Standing::Older);
        assert_eq!(of("dev"), Standing::Unknown);
        assert_eq!(Standing::of(Some(&Err(Trouble::Missing)), last), Standing::New);
        assert_eq!(Standing::of(Some(&Err(Trouble::OtherFormat)), last), Standing::Unknown);
    }

    #[test]
    fn a_copy_of_the_person_is_never_touched() {
        use Standing::*;
        let own = Installed { brought: None, own: true };
        assert_eq!([New, Newer, Unknown, Same, Older].map(|one| own.can_get(one)), {
            [true, true, true, false, false]
        });
        for own in [false, true] {
            let brought = Installed { brought: Some("/usr/bin/stardome".into()), own };
            assert!([New, Newer, Unknown, Same, Older].iter().all(|one| !brought.can_get(*one)));
        }
    }
}
