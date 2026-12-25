use std::ops::AddAssign;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

impl AddAssign for Spent {
    fn add_assign(&mut self, more: Self) {
        self.tokens = self.tokens.into_iter().chain(more.tokens).reduce(u64::saturating_add);
        self.cost_usd = self.cost_usd.into_iter().chain(more.cost_usd).reduce(|a, b| a + b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_unknown_is_never_taken_for_zero() {
        let mut all = Spent::default();
        all += Spent::default();
        assert_eq!(all, Spent::default());
        all += Spent { tokens: Some(5), cost_usd: None };
        all += Spent { tokens: None, cost_usd: Some(0.) };
        all += Spent { tokens: Some(u64::MAX), cost_usd: Some(0.5) };
        assert_eq!(all, Spent { tokens: Some(u64::MAX), cost_usd: Some(0.5) });
    }
}
