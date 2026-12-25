use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    #[default]
    Unknown,
    Included,
    Paid,
    Blocked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    #[default]
    Unknown,
    Subscription,
    Credits,
    ApiKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageNote {
    NotTold,
    Outdated,
    Unread,
    Blocked,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub minutes: Option<u32>,
    pub scope: Option<String>,
    pub used: Option<u16>,
    pub resets_at: Option<u64>,
}

impl UsageWindow {
    pub fn used_at(&self, now: u64) -> Option<u16> {
        self.used.filter(|_| self.resets_at.is_none_or(|reset| reset > now))
    }

    fn covers(&self, model: &str) -> bool {
        let words = self.scope.iter().flat_map(|scope| scope.split(|c: char| !c.is_alphanumeric()));
        words.map(str::to_lowercase).any(|word| word.len() > 2 && model.contains(&word))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub plan: Option<String>,
    pub billing: Billing,
    pub windows: Vec<UsageWindow>,
    pub note: Option<UsageNote>,
}

impl Usage {
    pub fn tightest(&self, model: Option<&str>, now: u64) -> Option<u16> {
        let model = model.unwrap_or_default().to_lowercase();
        let whole = |w: &&UsageWindow| w.scope.is_none();
        let own = |w: &&UsageWindow| w.covers(&model);
        let all = || self.windows.iter();
        let chosen: Vec<_> = if all().any(|w| whole(&w)) {
            all().filter(whole).collect()
        } else if all().any(|w| own(&w)) {
            all().filter(own).collect()
        } else {
            all().collect()
        };
        chosen.into_iter().filter_map(|w| w.used_at(now)).max()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRead {
    pub at: u64,
    pub usage: Usage,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(scope: Option<&str>, used: u16, resets_at: Option<u64>) -> UsageWindow {
        UsageWindow { minutes: None, scope: scope.map(Into::into), used: Some(used), resets_at }
    }

    #[test]
    fn the_preview_is_the_limit_that_stops_this_model_first() {
        let of = |windows: Vec<UsageWindow>| Usage { windows, ..Usage::default() };
        let claude = of(vec![
            window(None, 62, Some(100)),
            window(None, 24, None),
            window(Some("Fable"), 100, None),
        ]);
        assert_eq!(claude.tightest(Some("claude-fable-5-2"), 50), Some(62));
        assert_eq!(claude.tightest(None, 100), Some(24));

        let agy = of(vec![window(Some("Gemini"), 88, None), window(Some("Claude, GPT"), 10, None)]);
        assert_eq!(agy.tightest(Some("gemini-4-neon"), 0), Some(88));
        assert_eq!(agy.tightest(Some("claude-opus-5-5"), 0), Some(10));
        assert_eq!(agy.tightest(None, 0), Some(88));
        assert_eq!(Usage::default().tightest(None, 0), None);
    }
}
