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
mod dock;
mod effort;
mod engine;
mod explorer;
mod farewell;
mod file_changes;
mod file_view;
mod files_window;
mod folder_picker;
mod galaxy;
mod home;
mod inline;
mod input;
mod limits;
mod log_view;
mod manager;
mod markdown;
mod monitor;
mod notify;
mod palette;
mod pane;
mod phases;
mod project;
mod run;
mod select;
mod session_start;
mod settings;
mod shell;
mod sidebar;
mod sign_in;
mod titlebar;
mod tray;
mod welcome;
mod widgets;
mod work;

use gpui::{Action, App, Context, Entity, EventEmitter, KeyBinding, actions};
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
        ShowFiles,
        FindFile,
        OpenWindow,
        ToggleEvents,
        ToggleChanges,
        FocusNext,
        FocusPrevious,
        Dismiss,
        CloseWindow,
        SelectUp,
        SelectDown,
        Confirm,
    ]
);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-k", OpenPalette, None),
        KeyBinding::new("ctrl-n", NewSession, None),
        KeyBinding::new("ctrl-h", ShowHome, None),
        KeyBinding::new("ctrl-t", ShowWork, None),
        KeyBinding::new("ctrl-,", ShowSettings, None),
        KeyBinding::new("ctrl-g", ShowGraph, None),
        KeyBinding::new("ctrl-e", ShowFiles, None),
        KeyBinding::new("ctrl-p", FindFile, None),
        KeyBinding::new("ctrl-j", ToggleEvents, None),
        KeyBinding::new("ctrl-d", ToggleChanges, None),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("up", SelectUp, Some("Palette")),
        KeyBinding::new("down", SelectDown, Some("Palette")),
        KeyBinding::new("enter", Confirm, Some("Palette")),
        KeyBinding::new("ctrl-enter", Confirm, Some("Form")),
        KeyBinding::new("enter", Confirm, Some("Menu > TextInput")),
    ]);
    input::init(cx);
    file_view::init(cx);
    explorer::init(cx);
    context_menu::init(cx);
    sidebar::init(cx);
    desk::init(cx);
    cx.bind_keys([
        KeyBinding::new("ctrl-c", input::Copy, Some("Talk")),
        KeyBinding::new("up", SelectUp, Some("DiffList")),
        KeyBinding::new("down", SelectDown, Some("DiffList")),
        KeyBinding::new("pageup", explorer::PageUp, Some("DiffList")),
        KeyBinding::new("pagedown", explorer::PageDown, Some("DiffList")),
        KeyBinding::new("home", explorer::First, Some("DiffList")),
        KeyBinding::new("end", explorer::Last, Some("DiffList")),
        KeyBinding::new("enter", Confirm, Some("DiffList")),
        KeyBinding::new("enter", composer::Send, Some("Composer > TextArea")),
        KeyBinding::new("shift-enter", input::Newline, Some("Composer > TextArea")),
        KeyBinding::new("up", SelectUp, Some("Commands > TextArea")),
        KeyBinding::new("down", SelectDown, Some("Commands > TextArea")),
        KeyBinding::new("enter", Confirm, Some("Commands > TextArea")),
        KeyBinding::new("tab", Confirm, Some("Commands > TextArea")),
    ]);
}
