use gpui::Rgba;
use stardust_core::Backend;

use crate::theme::COLOR_TEXT_PRIMARY;

pub struct Agent {
    pub logo: &'static str,
    pub tint: Option<Rgba>,
    pub sign_in_hosts: &'static [&'static str],
    pub device_flag: Option<&'static str>,
    pub early_models: bool,
    pub limits: Limits,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Limits {
    Glanced,
    Looked,
    Slow,
}

pub fn agent(backend: Backend) -> Agent {
    match backend {
        Backend::Claude => Agent {
            logo: "logo-claude",
            tint: Some(gpui::rgb(0xd97757)),
            sign_in_hosts: &[
                "claude.ai",
                "claude.com",
                "platform.claude.com",
                "console.anthropic.com",
            ],
            device_flag: None,
            early_models: true,
            limits: Limits::Glanced,
        },
        Backend::Codex => Agent {
            logo: "logo-codex",
            tint: None,
            sign_in_hosts: &["auth.openai.com"],
            device_flag: Some("--device-auth"),
            early_models: false,
            limits: Limits::Glanced,
        },
        Backend::Opencode => Agent {
            logo: "logo-opencode",
            tint: Some(COLOR_TEXT_PRIMARY),
            sign_in_hosts: &[],
            device_flag: None,
            early_models: false,
            limits: Limits::Looked,
        },
        Backend::Antigravity => Agent {
            logo: "logo-antigravity",
            tint: None,
            sign_in_hosts: &["accounts.google.com"],
            device_flag: None,
            early_models: false,
            limits: Limits::Slow,
        },
    }
}
