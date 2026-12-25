use stardust_core::{Backend, protocol::ModelInfo};

const LEVELS: &[&str] = Backend::Antigravity.traits().model_levels;
const USUAL_LEVEL: &str = "high";

pub fn read(output: &str) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = vec![];
    for (name, label) in output.lines().filter_map(|line| line.split_once('\t')) {
        let (name, label) = (name.trim(), label.trim());
        let (name, label, level) = match split_level(name, label) {
            Some((name, label, level)) => (name, label, Some(level)),
            None => (name, label, None),
        };
        let known = models.iter().position(|model| model.name == name);
        let at = known.unwrap_or_else(|| {
            models.push(ModelInfo::new(name, versioned(name, label), false));
            models.len() - 1
        });
        models[at].efforts.extend(level.map(Into::into));
    }
    for model in &mut models {
        model.efforts.sort_by_key(|effort| LEVELS.iter().position(|level| level == effort));
        model.efforts.dedup();
        let usual = model.efforts.iter().find(|effort| *effort == USUAL_LEVEL);
        model.default_effort = usual.or(model.efforts.last()).cloned();
    }
    models
}

fn split_level<'a>(name: &'a str, label: &'a str) -> Option<(&'a str, &'a str, &'static str)> {
    let (name, suffix) = name.rsplit_once('-')?;
    let (label, shown) = label.strip_suffix(')')?.rsplit_once(" (")?;
    let level = LEVELS.iter().copied().find(|level| *level == suffix)?;
    shown.eq_ignore_ascii_case(level).then_some((name, label, level))
}

fn versioned(name: &str, label: &str) -> String {
    let version = name.split('-').skip(1).take_while(|w| w.bytes().all(|b| b.is_ascii_digit()));
    let version = version.collect::<Vec<_>>().join(".");
    match label.split_once(' ') {
        Some((first, rest))
            if !version.is_empty() && !label.contains(|c: char| c.is_ascii_digit()) =>
        {
            format!("{first} {version} {rest}")
        }
        _ => label.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "Fetching available models...
gemini-4-neon-high\tGemini Neon (High)
gemini-4-neon-xhigh\tGemini Neon (XHigh)
gemini-4-neon-medium\tGemini Neon (Medium)
gemini-4-neon-low\tGemini Neon (Low)
gemini-4-carbon-medium\tGemini Carbon (Medium)
gemini-4-carbon-high\tGemini Carbon (High)
gemini-4-carbon-low\tGemini Carbon (Low)
gemini-helium-high\tGemini Helium (High)
gemini-helium-xhigh\tGemini Helium (XHigh)
gemini-helium-medium\tGemini Helium (Medium)
gemini-helium-low\tGemini Helium (Low)
gemini-4-hydrogen-high\tGemini Hydrogen (High)
gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)
gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)
gemini-4-hydrogen-low\tGemini Hydrogen (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
gemini-pro-orchestrator\tOrchestrator (Carbon)
claude-opus-5-5-low\tClaude Opus 5.5 (Low)
claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)
claude-opus-5-5-high\tClaude Opus 5.5 (High)
claude-sonnet-5-5-low\tClaude Sonnet 5.5 (Low)
claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)
claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)
";

    fn seen(output: &str) -> Vec<(String, String, String, Option<String>)> {
        let shown = |m: ModelInfo| (m.name, m.label, m.efforts.join(" "), m.default_effort);
        read(output).into_iter().map(shown).collect()
    }

    fn model(
        name: &str,
        label: &str,
        efforts: &str,
        usual: &str,
    ) -> (String, String, String, Option<String>) {
        let usual = (!usual.is_empty()).then(|| usual.into());
        (name.into(), label.into(), efforts.into(), usual)
    }

    #[test]
    fn each_model_appears_once_with_its_efforts() {
        let (three, four) = ("low medium high", "low medium high xhigh");
        let expected = [
            model("gemini-4-neon", "Gemini 4 Neon", four, "high"),
            model("gemini-4-carbon", "Gemini 4 Carbon", three, "high"),
            model("gemini-helium", "Gemini Helium", four, "high"),
            model("gemini-4-hydrogen", "Gemini 4 Hydrogen", four, "high"),
            model("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", "", ""),
            model("gemini-pro-orchestrator", "Orchestrator (Carbon)", "", ""),
            model("claude-opus-5-5", "Claude Opus 5.5", three, "high"),
            model("claude-sonnet-5-5", "Claude Sonnet 5.5", three, "high"),
        ];
        assert_eq!(seen(REAL), expected);
    }

    #[test]
    fn a_level_must_be_in_both_the_name_and_the_label() {
        let output = "a-high\tA (Low)\nb-high\tB\nc\tC (High)\nd-medium\tD (Medium)\n\
                      d-low\tD (Low)\nd-low\tD (Low)\n";
        let expected = [
            model("a-high", "A (Low)", "", ""),
            model("b-high", "B", "", ""),
            model("c", "C (High)", "", ""),
            model("d", "D", "low medium", "medium"),
        ];
        assert_eq!(seen(output), expected);
    }
}
