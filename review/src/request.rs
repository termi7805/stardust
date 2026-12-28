use std::path::Path;

use stardust_core::text::short;
use stardust_texts::t;

use crate::{Finding, Level};

const PATH_CHARS: usize = 1000;
pub const MOST: usize = 50;

pub fn level_label(level: Level) -> &'static str {
    match level {
        Level::High => t!(findings.high),
        Level::Medium => t!(findings.medium),
        Level::Low => t!(findings.low),
    }
}

fn in_a_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn path_of(path: &Path) -> String {
    in_a_line(&short(&path.to_string_lossy(), PATH_CHARS))
}

fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn one(finding: &Finding) -> String {
    let path = path_of(&finding.path);
    let place = match (finding.line, finding.gone) {
        (Some(line), _) => format!("{path}:{line}"),
        (None, Some(line)) => t!(fixes.removed, path = path, line = line),
        (None, None) => path,
    };
    let level = level_label(finding.level);
    let name = in_a_line(finding.name.as_deref().unwrap_or(level));
    let (text, fix) = (in_a_line(&finding.text), in_a_line(&finding.fix));
    t!(fixes.one, place = place, level = level, name = name, text = text, fix = fix)
}

pub fn listed<'a>(findings: impl Iterator<Item = &'a Finding>) -> String {
    let mut all: Vec<_> = findings.collect();
    all.sort_by_key(|finding| std::cmp::Reverse(finding.level));
    let left = all.len().saturating_sub(MOST);
    let mut parts: Vec<_> = all.into_iter().take(MOST).map(one).collect();
    if left > 0 {
        parts.push(t!(fixes.more, n = left));
    }
    parts.join("\n")
}

pub fn request<'a>(findings: impl Iterator<Item = &'a Finding>) -> String {
    let data = listed(findings);
    let fence = "`".repeat(longest_run(&data).max(2) + 1);
    format!("{}\n\n{fence}text\n{data}\n{fence}", t!(fixes.intro))
}
