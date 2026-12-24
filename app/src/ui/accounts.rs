//! La cuenta de cada agente: su propio programa la abre y la cierra en una terminal.

use std::time::Duration;

use gpui::{App, Entity};
use stardust_core::Backend;

use super::act;
use crate::{launch, model::Model};

/// Mientras la persona está en la terminal: diez minutos.
const CHECKS: u32 = 200;
const EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Login,
    Logout,
}

/// Como la llama `stardust login`. OpenCode no usa cuentas aquí, solo claves de API.
pub fn tool(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::Claude => Some("claude"),
        Backend::Codex => Some("codex"),
        Backend::Antigravity => Some("agy"),
        Backend::Opencode => None,
    }
}

/// Abre la terminal y se entera solo de cuándo ha terminado; entonces llama a `done`.
pub fn change(
    model: &Entity<Model>,
    backend: Backend,
    change: Change,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let Some(tool) = tool(backend) else { return };
    let order = if change == Change::Login { "login" } else { "logout" };
    if let Err(e) = launch::account(order, tool) {
        return act(model, cx, |m| m.fail(e));
    }
    let model = model.downgrade();
    cx.spawn(async move |cx| {
        for _ in 0..CHECKS {
            cx.background_executor().timer(EVERY).await;
            let Some(model) = model.upgrade() else { return };
            let changed = cx.update(|cx| {
                let ready = model.read(cx).problem(backend).is_none();
                let changed = ready == (change == Change::Login);
                if !changed {
                    act(&model, cx, Model::read_backends);
                }
                changed
            });
            if changed {
                return cx.update(done);
            }
        }
    })
    .detach();
}
