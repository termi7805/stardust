//! Vistas. Todas leen del [`Model`] y ninguna guarda copias de su estado.

mod accounts;
mod answer;
mod clone_form;
mod dag;
mod diff_view;
mod discard;
mod dock;
mod home;
mod input;
mod job;
mod log_view;
mod palette;
mod phases;
mod project;
mod session;
mod session_start;
mod settings;
mod shell;
mod sidebar;
mod welcome;
mod widgets;
mod work;

use gpui::{App, Context, Entity, EventEmitter, KeyBinding, actions};

use crate::model::{Changes, Model};

pub use shell::Root;

impl EventEmitter<Changes> for Model {}

/// Cambia el modelo y avisa a las vistas de lo que haya cambiado.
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

/// Repinta la vista cuando cambie alguna de las partes de `mask`.
fn watch<V: 'static>(model: &Entity<Model>, mask: Changes, cx: &mut Context<V>) {
    cx.subscribe(model, move |_, _, changes, cx| {
        if changes.intersects(mask) {
            cx.notify();
        }
    })
    .detach();
}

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
        ToggleEvents,
        FocusNext,
        FocusPrevious,
        Dismiss,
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
        KeyBinding::new("ctrl-j", ToggleEvents, None),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("up", SelectUp, Some("Palette")),
        KeyBinding::new("down", SelectDown, Some("Palette")),
        KeyBinding::new("enter", Confirm, Some("Palette")),
        KeyBinding::new("ctrl-enter", Confirm, Some("Form")),
        // Solo en el campo: en una fila, Intro la elige.
        KeyBinding::new("enter", Confirm, Some("Menu > TextInput")),
    ]);
    input::init(cx);
    // Después de los del campo, para que Intro envíe en vez de saltar de línea.
    cx.bind_keys([
        KeyBinding::new("enter", session::Send, Some("Composer > TextArea")),
        KeyBinding::new("shift-enter", input::Newline, Some("Composer > TextArea")),
    ]);
}
