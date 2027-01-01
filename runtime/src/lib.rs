#![cfg_attr(
    not(any(target_os = "linux", target_os = "macos", windows)),
    allow(dead_code, reason = "no sandbox backend on this platform")
)]

pub mod accounts;
mod acp;
mod ask;
pub mod backends;
pub mod clone;
mod engines;
pub mod git;
pub mod github;
mod keychain;
pub mod models;
pub mod problem;
mod query;
pub mod run;
mod sandbox;
pub mod session;
pub mod task;
mod text;
mod tool;
pub mod usage;

pub use engines::mode_support;
pub use sandbox::{
    CheckResult, Enforcement, ISOLATES, ISOLATION, Isolation, Program, Tools, cleanup_stale,
    run_self_check,
};
pub use tool::tool_kind;
