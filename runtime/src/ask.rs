use anyhow::{Result, ensure};
use stardust_core::Problem;

use crate::{problem::Because, run::Outcome, text};

const OPEN: &str = "<questions>";
const CLOSE: &str = "</questions>";
const MAX_QUESTIONS: usize = 5;
const MAX_QUESTION: usize = 1000;

pub fn instructions(prompt: &str) -> String {
    format!(
        "{prompt}\n\n---\nIf you cannot go on without a decision that only a person can make, do not \
         make it up: end your final answer with this block, with nothing after it and without \
         code quotes. Inside goes a JSON list of 1 to {MAX_QUESTIONS} short, complete questions, \
         in the language of the task.\n{OPEN}\n[\"First question?\", \"Second question?\"]\n{CLOSE}\n\
         If you can go on, do not write the block."
    )
}

pub fn parse(answer: &str) -> Result<Outcome> {
    let Some(start) = answer.lines().rev().find(|l| l.trim() == OPEN) else {
        return Ok(Outcome::Done(answer.into()));
    };
    let from = start.as_ptr() as usize - answer.as_ptr() as usize + start.len();
    let questions = answer[from..]
        .trim()
        .strip_suffix(CLOSE)
        .and_then(|list| serde_json::from_str::<Vec<String>>(list).ok())
        .because(Problem::QuestionFormat)?;
    let questions: Vec<String> = questions
        .iter()
        .map(|q| text::truncate(text::clean(q.trim()), MAX_QUESTION))
        .filter(|q| !q.is_empty())
        .collect();
    ensure!(
        (1..=MAX_QUESTIONS).contains(&questions.len()),
        Problem::QuestionCount { count: questions.len() as u32, max: MAX_QUESTIONS as u32 }
    );
    Ok(Outcome::Asks(questions))
}

#[test]
fn questions_are_strict_and_bounded() {
    let asks = |list: &[&str]| Outcome::Asks(list.iter().map(|q| (*q).to_owned()).collect());
    let block = |list: &str| format!("Dudo.\n{OPEN}\n{list}\n{CLOSE}\n");
    assert_eq!(parse(&block(r#"["¿A?", " ¿B\u202e? "]"#)).unwrap(), asks(&["¿A?", "¿B‹U+202E›?"]));
    let long = parse(&block(&format!("[\"{}\"]", "x".repeat(5000)))).unwrap();
    assert!(matches!(long, Outcome::Asks(q) if q[0].len() == MAX_QUESTION));
    for plain in ["Hecho", "uso <questions> en una frase </questions>", ""] {
        assert_eq!(parse(plain).unwrap(), Outcome::Done(plain.into()));
    }
    for bad in ["[]", "[\" \"]", "¿A?", "[1]", r#"["1","2","3","4","5","6"]"#] {
        assert!(parse(&block(bad)).is_err(), "{bad}");
    }
    assert!(parse(&format!("{}algo más", block(r#"["¿A?"]"#))).is_err());
    assert!(parse(&instructions("x")).is_err());
}
