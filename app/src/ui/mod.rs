mod accounts;
mod activity;
mod answer;
mod changes;
mod clone_form;
mod comets;
mod commands;
mod composer;
mod context_menu;
mod conversation;
mod dag;
mod desk;
mod diff_list;
mod discard;
mod dismissal;
mod dock;
mod drag;
mod editor;
mod effort;
mod engine;
mod explorer;
mod external;
mod farewell;
mod file_changes;
mod file_view;
mod files_window;
mod finder;
mod folder_picker;
mod galaxy;
mod history;
mod home;
mod inline;
mod input;
mod levels;
mod limits;
mod log_view;
mod manager;
mod markdown;
mod menus;
mod modes;
mod monitor;
mod notify;
mod output_view;
mod own;
mod palette;
mod pane;
mod permits;
mod phases;
mod project;
mod project_list;
mod queue;
mod reviews;
mod run;
mod select;
mod service;
mod session_start;
mod settings;
mod setup;
mod shell;
mod shortcuts;
mod sidebar;
mod sign_in;
mod stardome;
mod supplies;
mod terminals;
mod titlebar;
mod tray;
mod watched;
mod welcome;
mod widgets;
mod work;

use gpui::{Action, App, Context, Entity, EventEmitter, actions};
use stardust_core::Backend;

use crate::model::{Changes, Model};

pub use notify::{answer as answer_alerts, watch as watch_alerts};
pub use shell::Root;

impl EventEmitter<Changes> for Model {}

pub fn act<R>(model: &Entity<Model>, cx: &mut App, f: impl FnOnce(&mut Model) -> R) -> R {
    model.update(cx, |model, cx| {
        let result = f(model);
        let changes = model.take_changes();
        if !changes.is_empty() {
            cx.emit(changes);
        }
        result
    })
}

fn watch<V: 'static>(model: &Entity<Model>, mask: Changes, cx: &mut Context<V>) {
    cx.subscribe(model, move |_, _, changes, cx| {
        if changes.intersects(mask) {
            cx.notify();
        }
    })
    .detach();
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = stardust, no_json)]
struct OpenSignIn(Backend);

actions!(
    stardust,
    [
        OpenPalette,
        NewSession,
        NewProject,
        ShowHome,
        ShowWork,
        ShowGraph,
        ShowSettings,
        ShowStardome,
        ShowFiles,
        FindFile,
        FindText,
        FindInTalk,
        ReplaceText,
        OpenWindow,
        OpenInEditor,
        OpenFolderInEditor,
        ReopenFile,
        ToggleEvents,
        ToggleProject,
        ToggleTerminal,
        TogglePanel,
        StartProject,
        StopProject,
        ReviewSession,
        FixFindings,
        ChooseSecurity,
        ToggleChanges,
        FocusNext,
        FocusPrevious,
        Dismiss,
        CloseWindow,
        Minimize,
        Zoom,
        ToggleFullScreen,
        LargerText,
        SmallerText,
        UsualText,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        SelectUp,
        SelectDown,
        Confirm,
    ]
);

pub fn init(cx: &mut App) {
    shortcuts::init(cx);
    menus::init(cx);
    desk::init(cx);
}
