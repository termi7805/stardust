use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Failure;

pub const PERMISSION_WAIT: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Sandbox,
    Ask,
    Automatic,
    FullAccess,
}

impl PermissionMode {
    pub const ALL: [Self; 4] = [Self::Sandbox, Self::Ask, Self::Automatic, Self::FullAccess];

    pub const fn uses_sandbox(self) -> bool {
        matches!(self, Self::Sandbox)
    }

    pub const fn asks(self) -> bool {
        matches!(self, Self::Ask | Self::Automatic)
    }

    pub const fn resolve(session: Option<Self>, project: Option<Self>, system: Self) -> Self {
        match (session, project) {
            (Some(mode), _) => mode,
            (None, Some(mode)) => mode,
            (None, None) => system,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSupport {
    pub mode: PermissionMode,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Failure>,
}

impl ModeSupport {
    pub fn supported(mode: PermissionMode) -> Self {
        Self { mode, available: true, reason: None }
    }

    pub fn unsupported(mode: PermissionMode, reason: impl Into<Failure>) -> Self {
        Self { mode, available: false, reason: Some(reason.into()) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Problem;

    #[test]
    fn default_mode_is_sandbox() {
        assert_eq!(PermissionMode::default(), PermissionMode::Sandbox);
        assert!(PermissionMode::Sandbox.uses_sandbox());
        assert!(!PermissionMode::Sandbox.asks());
        assert!(!PermissionMode::Ask.uses_sandbox());
        assert!(PermissionMode::Ask.asks());
        assert!(!PermissionMode::Automatic.uses_sandbox());
        assert!(PermissionMode::Automatic.asks());
        assert!(!PermissionMode::FullAccess.uses_sandbox());
        assert!(!PermissionMode::FullAccess.asks());
    }

    #[test]
    fn resolve_prefers_session_then_project_then_system() {
        assert_eq!(
            PermissionMode::resolve(None, None, PermissionMode::Sandbox),
            PermissionMode::Sandbox
        );
        assert_eq!(PermissionMode::resolve(None, None, PermissionMode::Ask), PermissionMode::Ask);
        assert_eq!(
            PermissionMode::resolve(None, Some(PermissionMode::Automatic), PermissionMode::Ask),
            PermissionMode::Automatic
        );
        assert_eq!(
            PermissionMode::resolve(
                Some(PermissionMode::FullAccess),
                Some(PermissionMode::Automatic),
                PermissionMode::Sandbox,
            ),
            PermissionMode::FullAccess
        );
        assert_eq!(
            PermissionMode::resolve(
                Some(PermissionMode::Sandbox),
                Some(PermissionMode::FullAccess),
                PermissionMode::FullAccess,
            ),
            PermissionMode::Sandbox
        );
    }

    #[test]
    fn mode_and_decision_serialize_as_snake_case() {
        let modes: Vec<_> =
            PermissionMode::ALL.iter().map(|m| serde_json::to_string(m).unwrap()).collect();
        assert_eq!(modes, ["\"sandbox\"", "\"ask\"", "\"automatic\"", "\"full_access\""]);
        for mode in PermissionMode::ALL {
            let text = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<PermissionMode>(&text).unwrap(), mode);
        }
        for (decision, expected) in [
            (PermissionDecision::AllowOnce, "\"allow_once\""),
            (PermissionDecision::AllowSession, "\"allow_session\""),
            (PermissionDecision::Deny, "\"deny\""),
        ] {
            let text = serde_json::to_string(&decision).unwrap();
            assert_eq!(text, expected);
            assert_eq!(serde_json::from_str::<PermissionDecision>(&text).unwrap(), decision);
        }
        let support =
            ModeSupport::unsupported(PermissionMode::Automatic, Problem::OpencodeNoAutomatic);
        let round: ModeSupport =
            serde_json::from_str(&serde_json::to_string(&support).unwrap()).unwrap();
        assert_eq!(round, support);
    }
}
