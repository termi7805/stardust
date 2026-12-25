use anyhow::Result;
use stardust_core::{Backend, Billing, Usage, UsageNote};

use crate::{Tools, engines};

const GO: &str = "opencode-go";

pub async fn read(tools: &Tools) -> Result<Usage> {
    engines::check_session(tools, Backend::Opencode)?;
    let providers = engines::key_providers(tools)?;
    Ok(charged(providers.iter().map(String::as_str)))
}

fn charged<'a>(providers: impl Iterator<Item = &'a str>) -> Usage {
    let (go, paid): (Vec<_>, Vec<_>) = providers.partition(|provider| *provider == GO);
    let (plan, billing) = match (go.is_empty(), paid.is_empty()) {
        (false, true) => (Some("Go".into()), Billing::Subscription),
        (true, _) => (None, Billing::ApiKey),
        _ => (Some("Go".into()), Billing::Unknown),
    };
    Usage { plan, billing, windows: vec![], note: Some(UsageNote::NotTold) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_tell_who_charges() {
        let of = |keys: &[&'static str]| {
            let usage = charged(keys.iter().copied());
            (usage.plan, usage.billing)
        };
        assert_eq!(of(&["openai", "xai"]), (None, Billing::ApiKey));
        assert_eq!(of(&[GO]), (Some("Go".into()), Billing::Subscription));
        assert_eq!(of(&[GO, "openai"]), (Some("Go".into()), Billing::Unknown));
    }
}
