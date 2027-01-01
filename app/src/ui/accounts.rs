use std::time::Duration;

use gpui::{App, AsyncApp, Div, Entity, Stateful, prelude::*};
use stardust_core::{Backend, Failure};
use stardust_texts::t;

use super::{OpenSignIn, act, widgets::*};
use crate::{
    launch,
    model::Model,
    sign_in::{Output, Process},
    text::{explain, live},
    theme::*,
};

const LOGOUT_LIMIT: Duration = Duration::from_secs(30);

pub fn tool(backend: Backend) -> Option<&'static str> {
    backend.traits().signs_in.then(|| backend.program())
}

pub fn sign_in(failure: &Failure) -> Option<Stateful<Div>> {
    let backend = failure.signed_out().or(failure.sandbox_needs_account());
    let backend = backend.filter(|backend| tool(*backend).is_some())?;
    Some(
        button("sign-in", t!(account.login), Look::Solid(COLOR_ACCENT_CERENKOV), true).on_click(
            move |_, window, cx| window.dispatch_action(Box::new(OpenSignIn(backend)), cx),
        ),
    )
}

pub fn has_another_session(backend: Backend) -> bool {
    cfg!(target_os = "macos") && backend == Backend::Claude
}

pub fn failed(failure: &Failure) -> Div {
    fault(&explain(failure)).children(sign_in(failure))
}

pub async fn settled(
    model: &Entity<Model>,
    backend: Backend,
    signed_in: bool,
    (checks, every): (u32, Duration),
    cx: &mut AsyncApp,
) -> bool {
    for _ in 0..checks {
        cx.update(|cx| act(model, cx, Model::read_backends));
        cx.background_executor().timer(every).await;
        let missing = cx.update(|cx| {
            let model = model.read(cx);
            let missing = model.problem(backend).is_some_and(|p| p.needs_sign_in());
            model.online().then(|| missing || model.shares_session(backend))
        });
        if missing == Some(!signed_in) {
            return true;
        }
    }
    false
}

pub fn login_in_terminal(model: &Entity<Model>, backend: Backend, cx: &mut App) {
    let Some(tool) = tool(backend) else { return };
    if let Err(e) = launch::login_in_terminal(tool) {
        return act(model, cx, |m| m.fail(e));
    }
    let model = model.clone();
    cx.spawn(async move |cx| {
        settled(&model, backend, true, (200, Duration::from_secs(3)), cx).await;
    })
    .detach();
}

pub fn logout(
    model: &Entity<Model>,
    backend: Backend,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let Some(tool) = tool(backend) else { return };
    let started = launch::beside("stardust").and_then(|stardust| {
        Process::start(backend, &stardust, &["logout", tool])
            .map_err(|e| live!(sign_in.cannot_start, error = e))
    });
    let model = model.clone();
    cx.spawn(async move |cx| {
        let error = match started {
            Err(e) => Some(e),
            Ok((process, output)) => {
                let limit = cx.background_executor().timer(LOGOUT_LIMIT);
                let ended = cx.background_executor().spawn(async move {
                    while let Ok(output) = output.recv().await {
                        if let Output::Ended { ok } = output {
                            return ok;
                        }
                    }
                    false
                });
                cx.background_executor()
                    .spawn(async move {
                        limit.await;
                        drop(process);
                    })
                    .detach();
                ended.await;
                let gone = settled(&model, backend, false, (10, Duration::from_millis(600)), cx);
                (!gone.await).then(|| live!(sign_in.logout_failed, tool = backend.label()))
            }
        };
        cx.update(|cx| {
            act(&model, cx, |m| match error {
                Some(e) => m.fail(e),
                None => {
                    m.forget_usage(backend);
                    m.inform(live!(sign_in.logged_out, tool = backend.label()));
                }
            });
            done(cx);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stardust_signs_in_to_every_agent_with_an_account() {
        let tools = Backend::ALL.map(tool);
        assert_eq!(tools, [Some("claude"), Some("codex"), Some("agy"), None]);
    }
}
