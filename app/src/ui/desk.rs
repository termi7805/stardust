use gpui::{
    AnyWindowHandle, App, Context, Div, Entity, Global, StyleRefinement, Window, WindowHandle, div,
    prelude::*,
};
use stardust_core::SessionId;

use super::{
    Root as MainWindow, act,
    explorer::{self, Explorer},
    file_view::{FileView, folder},
    files_window::FilesWindow,
    shell::{FRAME, center_width},
    titlebar,
};
use crate::{files::Root, model::Model, theme::px};

#[derive(Clone)]
pub struct Desk {
    pub model: Entity<Model>,
    own: Option<Root>,
}

impl Desk {
    pub fn main(model: Entity<Model>) -> Self {
        Self { model, own: None }
    }

    pub fn own(model: Entity<Model>, root: Root) -> Self {
        Self { model, own: Some(root) }
    }

    pub fn is_own(&self) -> bool {
        self.own.is_some()
    }

    pub fn shown(&self, cx: &App) -> bool {
        self.is_own() || self.model.read(cx).shows_files()
    }

    pub fn beside(&self, cx: &App) -> Option<SessionId> {
        self.model.read(cx).file_beside().filter(|_| !self.is_own())
    }

    pub fn folder(&self, cx: &App) -> Option<Root> {
        self.own.clone().or_else(|| folder(self.model.read(cx)))
    }

    pub fn at_hand(&self, cx: &App) -> Option<Root> {
        self.folder(cx).or_else(|| self.model.read(cx).repo().map(Root::new))
    }

    pub fn show(&self, cx: &mut App) {
        if !self.is_own() {
            act(&self.model, cx, Model::view_files);
        }
    }

    pub fn room(&self, window: &Window) -> f32 {
        match self.is_own() {
            true => titlebar::inner_width(window) - 2. * FRAME - 2.,
            false => center_width(window),
        }
    }

    pub fn width(&self, window: &Window) -> f32 {
        let room = self.room(window);
        room - explorer::width(room)
    }
}

#[derive(Clone)]
pub struct Post {
    pub desk: Desk,
    pub window: AnyWindowHandle,
    pub files: Entity<FileView>,
    pub explorer: Entity<Explorer>,
}

#[derive(Default)]
struct Posts {
    all: Vec<Post>,
    focused: Option<AnyWindowHandle>,
    told: Option<AnyWindowHandle>,
}

impl Global for Posts {}

pub fn init(cx: &mut App) {
    cx.set_global(Posts::default());
    cx.on_window_closed(|cx, id| {
        let posts = cx.global_mut::<Posts>();
        posts.all.retain(|post| post.window.window_id() != id);
        posts.focused.take_if(|focused| focused.window_id() == id);
        match main(cx) {
            Some(main) => drop(main.update(cx, |main, window, cx| main.one_less(window, cx))),
            None => {
                for own in all(cx) {
                    let own = own.window.downcast::<FilesWindow>();
                    own.map(|own| own.update(cx, |own, window, cx| own.close(window, cx)));
                }
            }
        }
    })
    .detach();
}

pub fn take(post: Post, cx: &mut App) {
    cx.global_mut::<Posts>().all.push(post);
    rouse(cx);
}

pub fn all(cx: &App) -> Vec<Post> {
    cx.global::<Posts>().all.clone()
}

pub fn views(cx: &App) -> impl Iterator<Item = &Entity<FileView>> {
    cx.global::<Posts>().all.iter().map(|post| &post.files)
}

pub fn main(cx: &App) -> Option<WindowHandle<MainWindow>> {
    cx.global::<Posts>().all.iter().find_map(|post| post.window.downcast())
}

pub fn own(root: &Root, cx: &App) -> Option<WindowHandle<FilesWindow>> {
    let mut all = cx.global::<Posts>().all.iter();
    all.find(|post| post.desk.own.as_ref() == Some(root))?.window.downcast()
}

pub fn on_each(
    cx: &mut App,
    mut run: impl FnMut(&mut FileView, &mut Window, &mut Context<FileView>),
) {
    for post in all(cx) {
        let _ = post.window.update(cx, |_, window, cx| {
            post.files.update(cx, |files, cx| run(files, window, cx));
        });
    }
}

pub fn focus(window: &Window, cx: &mut App) {
    let this = window.window_handle();
    let posts = cx.global_mut::<Posts>();
    match window.is_window_active() {
        true => posts.focused = Some(this),
        false => drop(posts.focused.take_if(|focused| *focused == this)),
    }
    rouse(cx);
}

fn rouse(cx: &mut App) {
    let focused = cx.global::<Posts>().focused;
    for post in all(cx) {
        let awake = focused.is_some_and(|focused| post.desk.is_own() || focused == post.window);
        post.files.update(cx, |files, cx| files.wake(awake, cx));
        post.explorer.update(cx, |explorer, cx| explorer.wake(awake, cx));
    }
}

pub fn is_main_focused(cx: &App) -> bool {
    let focused = cx.global::<Posts>().focused;
    focused.is_some_and(|focused| focused.downcast::<MainWindow>().is_some())
}

pub fn tell(cx: &mut App) {
    let posts = cx.global_mut::<Posts>();
    posts.told = posts.focused;
}

pub fn is_told(window: &Window, cx: &App) -> bool {
    let posts = cx.global::<Posts>();
    let there = |told: &AnyWindowHandle| posts.all.iter().any(|post| post.window == *told);
    let main = || main(cx).map(Into::into);
    posts.told.filter(there).or_else(main) == Some(window.window_handle())
}

pub fn bench(
    explorer: &Entity<Explorer>,
    files: &Entity<FileView>,
    window: &Window,
    cx: &App,
) -> Div {
    let fill = || StyleRefinement::default().size_full();
    let side = div().flex_none().w(px(explorer.read(cx).width(window))).h_full();
    div().size_full().flex().child(side.child(explorer.clone().cached(fill()))).child(
        div().flex_1().min_w_0().child(match explorer.read(cx).compared() {
            Some(changes) => changes.cached(fill()).into_any_element(),
            None => files.clone().cached(fill()).into_any_element(),
        }),
    )
}
