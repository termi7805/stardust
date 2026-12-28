use stardust_core::{Failure, PathText, Problem, Verdict, Warning};
use stardust_review::{Finding, Review, Trouble, listed};

use crate::text::{clip, visible_line};

const MAX_WARNINGS: usize = 50;
const MAX_TEXT_BYTES: usize = 300;
const MAX_PATH_BYTES: usize = 300;

pub enum Judged {
    Done(Review),
    Blocks(Review, String),
    Trouble(Failure),
}

impl From<Result<Review, Trouble>> for Judged {
    fn from(answer: Result<Review, Trouble>) -> Self {
        let review = match answer {
            Ok(review) => review,
            Err(trouble) => return Self::Trouble(Problem::from(trouble).into()),
        };
        let blocking = || review.findings.iter().filter(|finding| finding.blocks);
        match blocking().next() {
            Some(_) => {
                let list = listed(blocking());
                Self::Blocks(review, list)
            }
            None => Self::Done(review),
        }
    }
}

pub fn verdict(review: &Review) -> Verdict {
    let mut found: Vec<&Finding> = review.findings.iter().collect();
    found.sort_by_key(|finding| std::cmp::Reverse((finding.blocks, finding.level)));
    let left = found.len().saturating_sub(MAX_WARNINGS) + review.more;
    let warning = |finding: &&Finding| Warning {
        level: finding.level,
        blocks: finding.blocks,
        name: finding.name.clone(),
        path: PathText::from(clip(&finding.path.to_string_lossy(), MAX_PATH_BYTES)),
        line: finding.line.and_then(|line| line.try_into().ok()),
        text: clip(&visible_line(&finding.text), MAX_TEXT_BYTES),
    };
    let note = review.note.clone().unwrap_or_default();
    Verdict {
        trouble: (!review.whole).then(|| Problem::ReviewIncomplete { note }.into()),
        findings: found.iter().take(MAX_WARNINGS).map(warning).collect(),
        more: left.try_into().unwrap_or(u32::MAX),
    }
}
