use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Task, Window, div, prelude::*,
};
use stardust_texts::t;

use super::{
    Dismiss,
    desk::Desk,
    diff_list::{DiffList, Owner, Shown},
    widgets::*,
};
use crate::{
    diff::DiffText,
    files::{Reach, Root},
    git,
    text::{NAME_CHARS, clean},
    theme::px,
};

pub struct Closed;

type Read = Result<(Rc<RefCell<DiffText>>, bool), String>;

pub struct FileChanges {
    focus: FocusHandle,
    desk: Desk,
    root: Root,
    path: PathBuf,
    list: Entity<DiffList>,
    read: Option<Read>,
    _reading: Task<()>,
}

impl EventEmitter<Closed> for FileChanges {}

impl Focusable for FileChanges {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileChanges {
    pub fn new(
        desk: Desk,
        root: Root,
        path: PathBuf,
        base: Option<String>,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (folder, file) = (root.clone(), path.clone());
        let read = cx.background_spawn(async move {
            let (text, cut) = git::changes(folder.path(), base.as_deref(), &file)?;
            if !text.is_empty() || !is_new {
                return Ok((text, cut));
            }
            let new = folder.read_now(&file, Reach::Project).map_err(|e| e.to_string())?;
            Ok(git::as_new(&file, &new.content))
        });
        let reading = cx.spawn_in(window, async move |this, cx| {
            let read: Result<(String, bool), String> = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let shown = |(text, cut): (String, bool)| {
                    (Rc::new(RefCell::new(DiffText::parse(&text))), cut)
                };
                this.read = Some(read.map(shown));
                if this.focus.is_focused(window) {
                    window.focus(&this.list.focus_handle(cx), cx);
                }
                cx.notify();
            });
        });
        Self {
            focus: cx.focus_handle(),
            list: cx.new(|cx| DiffList::new(desk.model.clone(), cx)),
            desk,
            root,
            path,
            read: None,
            _reading: reading,
        }
    }
}

impl Render for FileChanges {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.read {
            None => placeholder(t!(changes.loading)),
            Some(Err(why)) => placeholder(t!(changes.failed, error = clean(why, NAME_CHARS))),
            Some(Ok((text, _))) if text.borrow().lines() == 0 => placeholder(t!(changes.none)),
            Some(Ok((text, truncated))) => {
                let shown = Shown {
                    owner: Owner::File(self.path.clone()),
                    text: text.clone(),
                    truncated: *truncated,
                    root: Some(self.root.clone()),
                    findings: None,
                };
                let width = self.desk.width(window);
                self.list.update(cx, |list, cx| list.show(shown, width, window, cx));
                div().size_full().child(self.list.clone())
            }
        };
        let name = t!(explorer.changes_of, name = clean(&self.path.to_string_lossy(), NAME_CHARS));
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(Closed)))
            .child(
                div()
                    .h(px(46.))
                    .flex_none()
                    .pl_4()
                    .pr_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        dismiss("close-changes")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            )
            .child(div().flex_1().min_h_0().pb_2().child(body))
    }
}
