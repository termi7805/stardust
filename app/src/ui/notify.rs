use gpui::{App, Entity, SharedString, SystemNotification, WindowHandle};
use stardust_core::{JobId, SessionId};
use stardust_texts::t;

use super::{Root, act, desk};
use crate::{
    comments::Comments,
    model::{Alert, Changes, Model, Reason, Target},
    settings::Settings,
    text::live,
};

fn tag(target: Target) -> SharedString {
    match target {
        Target::Session(SessionId(id)) => format!("session-{id}"),
        Target::Job(JobId(id)) => format!("job-{id}"),
        Target::External(id) => format!("external-{id}"),
    }
    .into()
}

fn target(tag: &str) -> Option<Target> {
    let (kind, id) = tag.split_once('-')?;
    let id = id.parse().ok()?;
    match kind {
        "session" => Some(Target::Session(SessionId(id))),
        "job" => Some(Target::Job(JobId(id))),
        "external" => Some(Target::External(id)),
        _ => None,
    }
}

fn body(reason: Reason) -> &'static str {
    match reason {
        Reason::Turn => t!(notify.turn),
        Reason::Failed => t!(notify.failed),
        Reason::Limit => t!(notify.limit),
        Reason::Unprepared => t!(notify.unprepared),
        Reason::Decide => t!(notify.decide),
        Reason::Review => t!(notify.review),
        Reason::Finished => t!(notify.finished),
        Reason::Permission => t!(notify.permission),
    }
}

pub fn watch(model: &Entity<Model>, cx: &mut App) {
    cx.set_app_identity("dev.stardust.app", "Stardust");
    act(model, cx, |m| {
        let Settings { attended, usage, .. } = Settings::load();
        m.attended = attended;
        m.remember_usage(usage);
        m.recall(Comments::load());
    });
    cx.subscribe(model, |model, changes, cx| {
        if changes.intersects(Changes::ATTENDED) {
            let attended = model.read(cx).attended.clone();
            if let Err(e) = (Settings { attended, ..Settings::load() }).save() {
                act(&model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
            }
        }
        if changes.intersects(Changes::COMMENTS)
            && let Err(e) = model.read(cx).comments().save()
        {
            act(&model, cx, |m| m.fail(live!(comments.not_saved, error = e)));
        }
        if changes.intersects(Changes::USAGE) {
            let usage = model.read(cx).usage_reads();
            let settings = Settings::load();
            if usage != settings.usage
                && let Err(e) = (Settings { usage, ..settings }).save()
            {
                act(&model, cx, |m| m.fail(live!(settings.not_saved, error = e)));
            }
        }
        if changes.intersects(Changes::ALERTS) {
            let alerts = model.update(cx, |m, _| std::mem::take(&mut m.alerts));
            if desk::is_main_focused(cx) || Settings::load().notifications_off {
                return;
            }
            for Alert { target, title, reason } in alerts {
                cx.show_system_notification(SystemNotification {
                    tag: tag(target),
                    title: title.into(),
                    body: body(reason).into(),
                    actions: vec![],
                });
            }
        }
    })
    .detach();
}

pub fn answer(model: &Entity<Model>, window: WindowHandle<Root>, cx: &mut App) {
    let model = model.clone();
    cx.on_system_notification_response(move |response, cx| {
        let Some(target) = target(&response.tag) else { return };
        act(&model, cx, |m| match target {
            Target::Session(id) if m.session(id).is_some() => m.open_session(id),
            Target::Job(id) => m.open_job(id),
            Target::External(id) if m.external(id).is_some() => m.open_external(id),
            Target::Session(_) | Target::External(_) => {}
        });
        let _ = window.update(cx, |_, window, _| window.activate_window());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_leads_back_to_what_it_is_about() {
        for about in [Target::Session(SessionId(7)), Target::Job(JobId(3)), Target::External(2)] {
            assert_eq!(target(&tag(about)), Some(about));
        }
        assert_eq!(target("otra-cosa"), None);
    }
}
