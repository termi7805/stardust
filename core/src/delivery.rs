use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryKind {
    #[default]
    Merge,
    PullRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub commit: String,
    pub at: u64,
    #[serde(default)]
    pub by: Option<String>,
    pub kind: DeliveryKind,
    pub result: String,
    pub state: DeliveryState,
}

impl Delivery {
    pub fn new(
        kind: DeliveryKind,
        commit: String,
        result: String,
        by: Option<String>,
        at: u64,
    ) -> Self {
        let state = match kind {
            DeliveryKind::Merge => DeliveryState::Merged,
            DeliveryKind::PullRequest => DeliveryState::Open,
        };
        Self { commit, at, by, kind, result, state }
    }

    pub fn follow(&mut self, state: DeliveryState) -> bool {
        let changes = self.kind == DeliveryKind::PullRequest
            && self.state != DeliveryState::Merged
            && self.state != state;
        if changes {
            self.state = state;
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_follows_github_until_it_is_merged() {
        use DeliveryState::*;
        let new = |kind| Delivery::new(kind, "c".into(), "u".into(), None, 0);
        let mut pull = new(DeliveryKind::PullRequest);
        assert_eq!(pull.state, Open);
        let steps = [(Open, false), (Closed, true), (Open, true), (Merged, true), (Closed, false)];
        for (state, changes) in steps {
            assert_eq!(pull.follow(state), changes, "{state:?}");
        }
        let mut merge = new(DeliveryKind::Merge);
        assert!(merge.state == Merged && !merge.follow(Closed));
    }
}
