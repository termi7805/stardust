use gpui::{Context, Entity, FocusHandle, Subscription, Window, div, prelude::*};

use super::{
    CloseWindow, Dismiss, FindFile, FindText, FocusNext, FocusPrevious, OpenInEditor, ReopenFile,
    ReplaceText, ShowFiles, act,
    desk::{self, Desk, Post},
    editor,
    explorer::{Explorer, OpenFolder, Restaged, ShowInTree},
    farewell::Farewell,
    file_view::{FileView, Moving, OpenFile, findings::AskAgent},
    shell::{FRAME, notice, overlay, sheet},
    titlebar::{self, Side},
    tray::BringFiles,
    watch,
};
use crate::{
    files::Root,
    frame::{self, Which},
    model::{Changes, Model},
    text::live,
    theme::*,
};

pub struct FilesWindow {
    model: Entity<Model>,
    root: Root,
    focus: FocusHandle,
    files: Entity<FileView>,
    explorer: Entity<Explorer>,
    farewell: Entity<Farewell>,
    title: String,
    _focus_lost: Subscription,
}

impl FilesWindow {
    pub fn new(
        model: Entity<Model>,
        root: Root,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        watch(&model, Changes::NOTICE, cx);
        frame::remember(Which::Files, window, cx, |this, window, cx| !this.may_leave(window, cx));
        cx.observe_window_activation(window, |_, window, cx| desk::focus(window, cx)).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let focus = this.focus.clone();
            window.focus(&focus, cx);
        });
        let desk = Desk::own(model.clone(), root.clone());
        let files = cx.new(|cx| FileView::new(desk.clone(), cx));
        let explorer = cx.new(|cx| Explorer::new(desk, files.clone(), window, cx));
        cx.subscribe(&explorer, |_, _, _: &Restaged, cx| cx.notify()).detach();
        cx.observe(&explorer, |_, _, cx| cx.notify()).detach();
        let farewell = cx
            .new(|cx| Farewell::new(Which::Files, files.clone(), None, focus.clone(), window, cx));
        cx.observe(&farewell, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            root,
            focus,
            files,
            explorer,
            farewell,
            title: String::new(),
            _focus_lost: focus_lost,
        }
    }

    pub fn receive(&mut self, moving: Moving, window: &mut Window, cx: &mut Context<Self>) {
        let post = Post {
            desk: Desk::own(self.model.clone(), self.root.clone()),
            window: window.window_handle(),
            files: self.files.clone(),
            explorer: self.explorer.clone(),
        };
        desk::take(post, cx);
        self.explorer.update(cx, |explorer, cx| explorer.go(&self.root, cx));
        self.files.update(cx, |files, cx| files.receive(moving, window, cx));
        if self.files.read(cx).is_empty() {
            self.explorer.update(cx, |explorer, cx| explorer.enter(window, cx));
        }
    }

    pub fn files(&self) -> &Entity<FileView> {
        &self.files
    }

    pub fn explorer(&self) -> &Entity<Explorer> {
        &self.explorer
    }

    pub fn open(&mut self, ask: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        self.files.update(cx, |files, cx| files.open(ask, None, window, cx));
    }

    fn reopen(&mut self, _: &ReopenFile, window: &mut Window, cx: &mut Context<Self>) {
        match self.files.update(cx, |files, _| files.last_closed()) {
            Some((ask, place)) => {
                self.open(&ask, window, cx);
                self.files.update(cx, |files, cx| files.return_to(&ask, place, cx));
            }
            None => act(&self.model, cx, |m| m.inform(live!(viewer.nothing_closed))),
        }
    }

    pub fn stay(&mut self, cx: &mut Context<Self>) -> bool {
        self.farewell.update(cx, |farewell, cx| farewell.stay(cx))
    }

    fn may_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.farewell.update(cx, |farewell, cx| farewell.may_leave(window, cx))
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_leave(window, cx) {
            frame::close(Which::Files, window, cx);
        }
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stay(cx)
            && !self.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx))
            && desk::is_told(window, cx)
        {
            act(&self.model, cx, Model::dismiss_notice);
        }
    }

    fn name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.explorer.read(cx).title(cx).unwrap_or_default();
        if self.title != title {
            window.set_window_title(&titlebar::title(&title));
            self.title = title;
        }
    }
}

impl Render for FilesWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name(window, cx);
        let farewell = self.farewell.update(cx, |farewell, cx| farewell.asked(cx));
        let question = self.explorer.update(cx, |explorer, cx| explorer.asked(cx));
        let away = cx.listener(|this, _, window, cx| {
            this.explorer.update(cx, |explorer, cx| explorer.withdraw(window, cx));
        });
        let modal = farewell.or(question).map(|asked| overlay(asked, window, away));
        let told = desk::is_told(window, cx).then(|| notice(&self.model, cx)).flatten();
        let bar = titlebar::bar(window, cx)
            .h(px(LAYOUT_TITLEBAR_HEIGHT_PX))
            .flex_none()
            .gap_3()
            .children(titlebar::controls(Side::Left, window, cx))
            .child(titlebar::signature())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(COLOR_TEXT_MUTED)
                    .child(self.title.clone()),
            )
            .children(titlebar::controls(Side::Right, window, cx));
        let content = div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, ask: &OpenFile, window, cx| this.open(ask, window, cx)))
            .on_action(|ask: &BringFiles, window, cx| {
                let ask = ask.clone();
                if let Some(main) = desk::main(cx) {
                    window.defer(cx, move |_, cx| {
                        let _ = main.update(cx, |main, window, cx| {
                            window.activate_window();
                            main.bring_files(&ask, window, cx);
                        });
                    });
                }
            })
            .on_action(|ask: &AskAgent, window, cx| {
                let ask = ask.clone();
                if let Some(main) = desk::main(cx) {
                    window.defer(cx, move |_, cx| {
                        let _ = main.update(cx, |main, window, cx| {
                            window.activate_window();
                            main.ask_from(&ask, &ask.root, window, cx);
                        });
                    });
                }
            })
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::reopen))
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| {
                let file = this.files.read(cx).in_editor();
                editor::open_place(file, Some(this.root.clone()), &this.model, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.enter(window, cx))
            }))
            .on_action(cx.listener(|this, _: &FindFile, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.find_file(window, cx))
            }))
            .on_action(cx.listener(|this, _: &FindText, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.find_text(window, cx))
            }))
            .on_action(cx.listener(|this, _: &ReplaceText, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.replace_text(window, cx))
            }))
            .on_action(cx.listener(|this, ask: &OpenFolder, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.open_folder(ask, window, cx))
            }))
            .on_action(cx.listener(|this, ask: &ShowInTree, window, cx| {
                this.explorer.update(cx, |explorer, cx| explorer.show_file(ask, window, cx))
            }))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(COLOR_SURFACE_VOID)
            .text_color(COLOR_TEXT_PRIMARY)
            .text_size(TEXT)
            .line_height(LINE)
            .font_family(sans())
            .child(bar)
            .child(div().flex_1().min_h_0().px(px(FRAME)).pb(px(FRAME)).flex().child(
                sheet().flex_1().min_w_0().child(desk::bench(
                    &self.explorer,
                    &self.files,
                    window,
                    cx,
                )),
            ))
            .children(told)
            .children(modal);
        titlebar::framed(content, window)
    }
}
