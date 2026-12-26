use gpui::{Context, Div, Entity, FocusHandle, Window, div, prelude::*, px};
use stardust_texts::t;

use super::{
    desk::{self, Post},
    file_view::{FileView, Touched},
    files_window::FilesWindow,
    terminals::Terminals,
    widgets::*,
};
use crate::{
    frame::{self, Which},
    theme::*,
};

const SHOWN_NAMES: usize = 5;

#[derive(Clone, Copy, PartialEq)]
enum Leaving {
    Asking,
    Saving,
}

pub struct Farewell {
    which: Which,
    files: Entity<FileView>,
    terminals: Option<Entity<Terminals>>,
    running: String,
    focus: FocusHandle,
    leaving: Option<Leaving>,
}

impl Farewell {
    pub fn new(
        which: Which,
        files: Entity<FileView>,
        terminals: Option<Entity<Terminals>>,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = Self { which, files, terminals, running: String::new(), focus, leaving: None };
        this.follow(&this.files, window, cx);
        this
    }

    pub fn follow(&self, files: &Entity<FileView>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(files, window, |this, _, _: &Touched, window, cx| this.saved(window, cx))
            .detach();
    }

    fn posts(&self, cx: &Context<Self>) -> Vec<Post> {
        let mut posts = desk::all(cx);
        posts.retain(|post| self.which == Which::Main || post.files == self.files);
        posts
    }

    fn unsaved(&self, cx: &Context<Self>) -> Vec<String> {
        self.posts(cx).iter().flat_map(|post| post.files.read(cx).unsaved()).collect()
    }

    pub fn may_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.terminals.as_ref().map(|all| all.read(cx).all_running(cx));
        self.running = running.unwrap_or_default().join(", ");
        if self.unsaved(cx).is_empty() && self.running.is_empty() {
            self.close_others(window, cx);
            return true;
        }
        self.leaving = Some(Leaving::Asking);
        window.focus(&self.focus, cx);
        window.activate_window();
        for post in self.others(window, cx) {
            let own = post.window.downcast::<FilesWindow>();
            own.map(|own| own.update(cx, |own, _, cx| own.stay(cx)));
        }
        cx.notify();
        false
    }

    pub fn stay(&mut self, cx: &mut Context<Self>) -> bool {
        let asked = self.leaving.take().is_some();
        if asked {
            cx.notify();
        }
        asked
    }

    fn others(&self, window: &Window, cx: &Context<Self>) -> Vec<Post> {
        let mut posts = self.posts(cx);
        posts.retain(|post| post.window != window.window_handle());
        posts
    }

    fn close_others(&self, window: &Window, cx: &mut Context<Self>) {
        for post in self.others(window, cx) {
            let _ = post.window.update(cx, |_, window, cx| frame::close(Which::Files, window, cx));
        }
    }

    pub fn leave(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_others(window, cx);
        frame::close(self.which, window, cx);
    }

    fn on(
        &self,
        post: &Post,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut FileView, &mut Window, &mut Context<FileView>),
    ) {
        if post.window == window.window_handle() {
            return post.files.update(cx, |files, cx| run(files, window, cx));
        }
        let _ = post.window.update(cx, |_, window, cx| {
            post.files.update(cx, |files, cx| run(files, window, cx));
        });
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leaving = Some(Leaving::Saving);
        for post in self.posts(cx) {
            self.on(&post, window, cx, |files, window, cx| files.save_all(window, cx));
        }
        self.saved(window, cx);
        cx.notify();
    }

    pub fn saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let posts = self.posts(cx);
        let saving = posts.iter().any(|post| post.files.read(cx).is_saving());
        if self.leaving != Some(Leaving::Saving) || saving {
            return;
        }
        self.leaving = None;
        let failed = posts.iter().find(|post| post.files.read(cx).has_failed());
        let unsaved = |post: &&Post| !post.files.read(cx).unsaved().is_empty();
        let Some(post) = failed.or(posts.iter().find(unsaved)) else {
            return self.leave(window, cx);
        };
        self.on(post, window, cx, |files, window, cx| {
            window.activate_window();
            files.show_unsaved(window, cx);
        });
    }

    pub fn asked(&self, cx: &mut Context<Self>) -> Option<Div> {
        let idle = self.leaving? == Leaving::Asking;
        let names = self.unsaved(cx);
        let n = names.len();
        let running = (!self.running.is_empty()).then(|| {
            let name = t!(terminal.busy, name = self.running);
            div().child(name).child(muted().child(t!(terminal.leaving)))
        });
        let mut shown = names.into_iter().take(SHOWN_NAMES).collect::<Vec<_>>().join(", ");
        if n > SHOWN_NAMES {
            shown.push('…');
        }
        let (leave, save) = match self.which {
            _ if n == 0 => (t!(terminal.leave), ""),
            Which::Main => (t!(viewer.leave_anyway), t!(viewer.save_and_leave)),
            Which::Files => (t!(viewer.close_anyway), t!(viewer.save_and_close)),
        };
        let look = Look::Solid(COLOR_ACCENT_CERENKOV);
        Some(
            floating()
                .w(px(520.))
                .p_4()
                .flex()
                .flex_col()
                .gap_4()
                .children((n > 0).then(|| t!(viewer.leaving, names = shown, n = n)))
                .children(running)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button("stay", t!(common.cancel), Look::Ghost, idle).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.stay(cx);
                            }),
                        ))
                        .child(
                            button("leave", leave, Look::Soft, idle).on_click(
                                cx.listener(|this, _, window, cx| this.leave(window, cx)),
                            ),
                        )
                        .children((n > 0).then(|| {
                            button("save-leave", save, look, idle)
                                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
                        })),
                ),
        )
    }
}
