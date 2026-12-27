mod grid;
mod view;

pub use view::{Close, New, Next, Previous, ScrollBy, ScrollTo};

use std::{collections::HashMap, path::Path};

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription, Window, prelude::*,
};
use stardust_system::shell::{Launch, launch};
use stardust_texts::t;

use super::{act, widgets::Look};
use crate::{
    model::{Changes, DockTab, Model, TerminalId},
    terminal,
    text::{NAME_CHARS, clean, live},
    theme::*,
};
use view::{TerminalView, Told};

pub struct Asks;

type Run = Box<dyn FnOnce(&mut Model)>;

enum Asked {
    Before(Vec<String>, Vec<TerminalId>, Run),
    Paste(TerminalId, Vec<u8>, usize),
}

pub struct Terminals {
    model: Entity<Model>,
    pub launch: fn(&Path) -> Launch,
    open: HashMap<TerminalId, (Entity<TerminalView>, Subscription)>,
    asked: Option<Asked>,
    back: Option<FocusHandle>,
}

impl EventEmitter<Asks> for Terminals {}

impl Terminals {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe_in(&model, window, |this, _, changes: &Changes, window, cx| {
            if changes.intersects(Changes::DOCK | Changes::VIEW) {
                this.sync(window, cx);
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            for (_, (view, _)) in this.open.drain() {
                view.update(cx, |view, _| view.end());
            }
            terminal::wait();
            async {}
        })
        .detach();
        Self { model, launch, open: HashMap::new(), asked: None, back: None }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let wanted: Vec<_> = model.terminals().iter().map(|t| (t.id, t.owner)).collect();
        let gone: Vec<_> = self
            .open
            .keys()
            .filter(|id| wanted.iter().all(|(own, _)| own != *id))
            .copied()
            .collect();
        for id in gone {
            let Some((view, _)) = self.open.remove(&id) else { continue };
            let focused = view.focus_handle(cx).is_focused(window);
            drop(view);
            if focused {
                self.settle(window, cx);
            }
        }
        for (id, owner) in wanted {
            if self.open.contains_key(&id) {
                continue;
            }
            let Some(folder) = self.model.read(cx).terminal_folder(owner) else { continue };
            let launch = (self.launch)(&folder);
            let view = cx.new(|cx| TerminalView::new(launch, window, cx));
            let told = cx.subscribe_in(&view, window, move |this, _, told: &Told, window, cx| {
                this.told(id, told, window, cx);
            });
            self.open.insert(id, (view, told));
        }
        let shown = self.shown(cx).map(|view| view.entity_id());
        let mut views = self.open.values().map(|(view, _)| view);
        if views.any(|v| Some(v.entity_id()) != shown && v.focus_handle(cx).is_focused(window)) {
            self.settle(window, cx);
        }
        cx.notify();
    }

    fn told(&mut self, id: TerminalId, told: &Told, _: &mut Window, cx: &mut Context<Self>) {
        match told {
            Told::Ended(failed) => {
                let failed = *failed;
                act(&self.model, cx, |m| {
                    if let Some(code) = failed {
                        m.fail(live!(terminal.ended_badly, code = code));
                    }
                    m.close_terminal(id);
                });
            }
            Told::Paste(bytes, lines) => {
                self.asked = Some(Asked::Paste(id, bytes.clone(), *lines));
                cx.emit(Asks);
            }
        }
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown(cx) {
            Some(view) => window.focus(&view.focus_handle(cx), cx),
            None => {
                if let Some(back) = self.back.take() {
                    window.focus(&back, cx);
                }
            }
        }
    }

    pub fn shown(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let Some(DockTab::Terminal(id)) = self.model.read(cx).dock() else { return None };
        self.open.get(&id).map(|(view, _)| view.clone())
    }

    fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.shown(cx) else { return };
        let mine = self.open.values().any(|(own, _)| own.focus_handle(cx).is_focused(window));
        if !mine {
            self.back = window.focused(cx);
        }
        window.focus(&view.focus_handle(cx), cx);
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if act(&self.model, cx, Model::open_terminal).is_some() {
            self.sync(window, cx);
            self.focus(window, cx);
        }
    }

    pub fn show(&mut self, id: TerminalId, window: &mut Window, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| m.show_dock(Some(DockTab::Terminal(id))));
        self.focus(window, cx);
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.shown(cx).is_some_and(|view| view.focus_handle(cx).is_focused(window));
        act(&self.model, cx, |m| m.show_dock(None));
        if focused {
            self.settle(window, cx);
        }
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown(cx) {
            Some(view) if view.focus_handle(cx).is_focused(window) => self.hide(window, cx),
            Some(_) => self.focus(window, cx),
            None => self.reveal(window, cx),
        }
    }

    pub fn switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown(cx) {
            Some(_) => self.hide(window, cx),
            None => self.reveal(window, cx),
        }
    }

    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.model.read(cx).latest_terminal() {
            Some(id) => self.show(id, window, cx),
            None => self.open(window, cx),
        }
    }

    pub fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).dock().is_some() {
            return self.hide(window, cx);
        }
        match act(&self.model, cx, Model::show_panel) {
            true => self.focus(window, cx),
            false => self.open(window, cx),
        }
    }

    pub fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        act(&self.model, cx, |m| m.next_terminal(by));
        self.focus(window, cx);
    }

    pub fn close_shown(&mut self, cx: &mut Context<Self>) {
        if let Some(DockTab::Terminal(id)) = self.model.read(cx).dock() {
            self.close(id, cx);
        }
    }

    pub fn close(&mut self, id: TerminalId, cx: &mut Context<Self>) {
        self.guard(vec![id], |_| {}, cx);
    }

    pub fn guard(
        &mut self,
        closing: Vec<TerminalId>,
        run: impl FnOnce(&mut Model) + 'static,
        cx: &mut Context<Self>,
    ) {
        let names = self.running(|id| closing.contains(&id), cx);
        if names.is_empty() {
            return self.finish(closing, Box::new(run), cx);
        }
        self.asked = Some(Asked::Before(names, closing, Box::new(run)));
        cx.emit(Asks);
    }

    fn finish(&mut self, closing: Vec<TerminalId>, run: Run, cx: &mut Context<Self>) {
        if closing.is_empty() {
            return act(&self.model, cx, run);
        }
        act(&self.model, cx, |m| closing.into_iter().for_each(|id| m.close_terminal(id)));
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async { terminal::wait() }).await;
            let _ = this.update(cx, |this, cx| act(&this.model, cx, run));
        })
        .detach();
    }

    fn running(&self, wanted: impl Fn(TerminalId) -> bool, cx: &App) -> Vec<String> {
        let open = self.open.iter().filter(|(id, _)| wanted(**id));
        let mut names: Vec<_> = open.flat_map(|(_, (view, _))| view.read(cx).running()).collect();
        names.iter_mut().for_each(|name| *name = clean(name, NAME_CHARS));
        names.sort();
        names.dedup();
        names
    }

    pub fn all_running(&self, cx: &App) -> Vec<String> {
        self.running(|_| true, cx)
    }

    pub fn question(&self) -> Option<(String, String, &'static str, Look)> {
        Some(match self.asked.as_ref()? {
            Asked::Before(names, ..) => (
                t!(terminal.busy, name = names.join(", ")),
                t!(terminal.busy_note).into(),
                t!(terminal.close_anyway),
                Look::Solid(COLOR_SEMANTIC_FAULT),
            ),
            Asked::Paste(_, _, lines) => (
                t!(terminal.paste_lines, n = *lines),
                t!(terminal.paste_note).into(),
                t!(terminal.paste_it),
                Look::Solid(COLOR_ACCENT_CERENKOV),
            ),
        })
    }

    pub fn is_paste(&self) -> bool {
        matches!(self.asked, Some(Asked::Paste(..)))
    }

    pub fn withdraw(&mut self) {
        self.asked = None;
    }

    pub fn accept(&mut self, cx: &mut Context<Self>) {
        match self.asked.take() {
            Some(Asked::Before(_, closing, run)) => self.finish(closing, run, cx),
            Some(Asked::Paste(id, bytes, _)) => {
                if let Some((view, _)) = self.open.get(&id) {
                    view.update(cx, |view, cx| view.send(bytes, cx));
                }
            }
            None => {}
        }
    }
}
