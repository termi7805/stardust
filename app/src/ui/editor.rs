use std::path::PathBuf;

use gpui::{App, Entity};

use super::{act, desk, shell::Root as MainWindow};
use crate::{
    editors::{self, Ask},
    files::Root,
    model::Model,
    settings::Settings,
    text::live,
};

pub fn fences(model: &Model) -> Vec<PathBuf> {
    let projects = model.projects.iter().map(|project| project.repo.clone());
    projects.chain(model.worktrees.iter().map(|worktree| worktree.path.clone())).collect()
}

pub fn open(ask: Ask, model: &Entity<Model>, cx: &mut App) {
    let Some(choice) = editors::chosen(&Settings::load()) else {
        act(model, cx, |m| m.inform(live!(editor.choose_first)));
        return cx.defer(|cx| {
            if let Some(main) = desk::main(cx) {
                let _ = main.update(cx, MainWindow::choose_editor);
            }
        });
    };
    let mut fences = fences(model.read(cx));
    fences.push(ask.root.path().to_owned());
    let trouble = editors::open(ask, choice, fences);
    let model = model.clone();
    cx.spawn(async move |cx| {
        if let Ok(told) = trouble.recv().await {
            cx.update(|cx| act(&model, cx, |m| m.fail(told)));
        }
    })
    .detach();
}

pub fn open_place(ask: Option<Ask>, root: Option<Root>, model: &Entity<Model>, cx: &mut App) {
    match ask.or_else(|| root.map(Ask::folder)) {
        Some(ask) => open(ask, model, cx),
        None => act(model, cx, |m| m.inform(live!(editor.nothing))),
    }
}
