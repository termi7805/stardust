use gpui::{Context, Div, SharedString, div, prelude::*};
use stardust_core::SecurityDefault::{self, Off, UpTo};
use stardust_texts::t;

use super::{Picked, StardomeView, default_value, plain, shape, wide, words};
use crate::ui::{
    act,
    settings::{lines, section},
};

const CHOICES: [SecurityDefault; 6] = [Off, UpTo(0), UpTo(1), UpTo(2), UpTo(3), UpTo(5)];

fn label(security: SecurityDefault) -> String {
    match security {
        Off => t!(stardome.off).into(),
        UpTo(0) => t!(security.review_only).into(),
        UpTo(n) => t!(security.up_to, n = n),
    }
}

fn about(security: SecurityDefault) -> SharedString {
    match security {
        Off => t!(security.default_off).into(),
        UpTo(0) => t!(security.reviews).into(),
        UpTo(n) => t!(security.default_fixes, n = n).into(),
    }
}

impl StardomeView {
    pub(super) fn phase_is_used(&self, cx: &Context<Self>) -> bool {
        let model = self.model.read(cx);
        let own = model.projects.iter().filter_map(|project| project.defaults.security);
        own.chain([model.security]).any(|security| security != Off)
    }

    pub(super) fn phase(&self, chooses: bool, cx: &mut Context<Self>) -> Div {
        let model = self.model.read(cx);
        let can = model.online();
        let general = model.security;
        let project = self.project.and_then(|id| model.project(id));
        let own = project.map_or(Some(general), |project| project.defaults.security);
        let id = project.map(|project| project.id);
        let note = match project {
            None => t!(security.new_workflows_note).to_owned(),
            Some(project) => t!(security.project_note, name = project.name),
        };
        let apart = model.projects.iter().filter(|p| p.defaults.security.is_some());
        let apart: Vec<_> = apart.map(|project| project.name.clone()).collect();
        let usual = id.map(|_| {
            let state = if own.is_none() { Picked::Yes } else { Picked::No };
            (t!(stardome.default).to_owned(), default_value(&label(general)), state, None)
        });
        let each = CHOICES.map(|one| {
            let state = Picked::of(own.unwrap_or(general) == one, own.is_none());
            (label(one), about(one), state, Some(one))
        });
        let options = usual.into_iter().chain(each).enumerate();
        let options = options.map(|(ix, (label, about, state, choice))| {
            shape(("phase", ix), label, Some(about), state, can).on_click(cx.listener(
                move |this, _, _, cx| {
                    if can && state != Picked::Yes {
                        act(&this.model, cx, |m| m.secure_new(id, choice));
                    }
                },
            ))
        });
        let options = div().flex().flex_wrap().gap_1().children(options);
        let row = wide().child(words(t!(security.phase), t!(security.phase_note))).child(options);
        let apart = (id.is_none() && !apart.is_empty())
            .then(|| plain(t!(stardome.different, names = apart.join(", "))));
        let projects = chooses.then(|| self.projects(cx));
        let all = [projects, Some(row), apart].into_iter().flatten().collect();
        section(t!(security.new_workflows), note, lines(all))
    }
}
