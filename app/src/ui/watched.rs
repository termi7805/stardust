use gpui::Rgba;
use stardust_core::{
    Backend,
    watch::{State, Subagent},
};
use stardust_texts::t;

use crate::{text::clean, theme::*};

pub fn state_label(state: State) -> &'static str {
    match state {
        State::Working => t!(watched.working),
        State::Waiting => t!(watched.waiting),
        State::Done => t!(watched.done),
        State::Failed => t!(watched.failed),
        State::Cut => t!(watched.cut),
    }
}

pub fn state_color(state: State) -> Rgba {
    match state {
        State::Working => COLOR_ACCENT_CERENKOV,
        State::Waiting => COLOR_SEMANTIC_CHECKPOINT,
        State::Done => COLOR_SEMANTIC_VERIFIED,
        State::Failed => COLOR_SEMANTIC_FAULT,
        State::Cut => COLOR_TEXT_MUTED,
    }
}

pub fn subagent_name(subagent: &Subagent, chars: usize) -> String {
    match subagent.kind.trim().is_empty() {
        true => t!(watched.subagent).to_owned(),
        false => clean(&subagent.kind, chars),
    }
}

pub fn reason(agent: Backend, error: &str) -> String {
    let agent = agent.label();
    let known = match error {
        "rate_limit" => t!(watched.rate_limit),
        "authentication_failed" | "oauth_org_not_allowed" => {
            return t!(watched.not_signed_in, agent = agent);
        }
        "max_invocations" | "max_forced_invocations" => t!(watched.too_many_calls),
        "billing_error" => t!(watched.billing),
        "server_error" | "overloaded" => t!(watched.server),
        "request_failed" => t!(watched.request_failed),
        "unknown" | "" => return t!(watched.unknown, agent = agent),
        other => other,
    };
    known.to_owned()
}
