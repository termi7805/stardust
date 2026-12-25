use stardust_core::protocol::ModelInfo;

const ALL: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const WITHOUT_XHIGH: &[&str] = &["low", "medium", "high", "max"];

type Known = (&'static str, &'static str, &'static [&'static str], Option<&'static str>);

const CURRENT: &[Known] = &[
    ("", "", ALL, Some("medium")),
    ("Fable 5.2", "claude-fable-5-2", ALL, Some("medium")),
    ("Opus 5.6", "claude-opus-5-6", ALL, Some("medium")),
    ("Sonnet 5.6", "claude-sonnet-5-6", ALL, Some("medium")),
    ("Haiku 5.5", "claude-haiku-5-5", ALL, Some("medium")),
];

const OLDER: &[Known] = &[
    ("Fable 5.1", "claude-fable-5-1", ALL, Some("high")),
    ("Fable 5", "claude-fable-5", ALL, Some("high")),
    ("Opus 5.5", "claude-opus-5-5", ALL, Some("medium")),
    ("Opus 5", "claude-opus-5", ALL, Some("high")),
    ("Opus 4.8", "claude-opus-4-8", ALL, Some("high")),
    ("Opus 4.7", "claude-opus-4-7", ALL, Some("xhigh")),
    ("Opus 4.6", "claude-opus-4-6", WITHOUT_XHIGH, Some("high")),
    ("Sonnet 5.5", "claude-sonnet-5-5", ALL, Some("medium")),
    ("Sonnet 5", "claude-sonnet-5", ALL, Some("high")),
    ("Sonnet 4.6", "claude-sonnet-4-6", WITHOUT_XHIGH, Some("high")),
    ("Haiku 4.5", "claude-haiku-4-5", &[], None),
];

pub fn known() -> Vec<ModelInfo> {
    let info = |older| {
        move |&(label, name, efforts, default): &Known| ModelInfo {
            efforts: efforts.iter().map(|&effort| effort.into()).collect(),
            default_effort: default.map(Into::into),
            ..ModelInfo::new(name, label, older)
        }
    };
    CURRENT.iter().map(info(false)).chain(OLDER.iter().map(info(true))).collect()
}
