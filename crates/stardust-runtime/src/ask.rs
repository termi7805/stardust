//! Preguntas de un agente a la persona, igual para todas las herramientas: un bloque al final de
//! su respuesta.

use anyhow::{Context, Result, ensure};

use crate::{run::Outcome, text};

const OPEN: &str = "<preguntas>";
const CLOSE: &str = "</preguntas>";
const MAX_QUESTIONS: usize = 5;
const MAX_QUESTION: usize = 1000;

/// Añade a la tarea cómo preguntar.
pub fn instructions(prompt: &str) -> String {
    format!(
        "{prompt}\n\n---\nSi no puedes continuar sin una decisión que solo puede tomar una \
         persona, no la inventes: termina tu respuesta final con este bloque, sin nada detrás y \
         sin comillas de código. Dentro va una lista JSON de 1 a {MAX_QUESTIONS} preguntas \
         breves y completas.\n{OPEN}\n[\"¿Primera pregunta?\", \"¿Segunda pregunta?\"]\n{CLOSE}\n\
         Si puedes continuar, no escribas el bloque."
    )
}

/// Separa las preguntas del final de la respuesta. Un bloque a medias es un error: el agente
/// quería preguntar y seguir sin respuesta sería peor.
pub fn parse(answer: &str) -> Result<Outcome> {
    let Some(start) = answer.lines().rev().find(|l| l.trim() == OPEN) else {
        return Ok(Outcome::Done(answer.into()));
    };
    // `start` es un trozo de `answer`.
    let from = start.as_ptr() as usize - answer.as_ptr() as usize + start.len();
    let questions = answer[from..]
        .trim()
        .strip_suffix(CLOSE)
        .and_then(|list| serde_json::from_str::<Vec<String>>(list).ok())
        .context("el agente quiso preguntar algo, pero no con el formato pedido")?;
    let questions: Vec<String> = questions
        .iter()
        .map(|q| text::truncate(text::clean(q.trim()), MAX_QUESTION))
        .filter(|q| !q.is_empty())
        .collect();
    ensure!(
        (1..=MAX_QUESTIONS).contains(&questions.len()),
        "el agente hizo {} preguntas; el máximo es {MAX_QUESTIONS}",
        questions.len()
    );
    Ok(Outcome::Asks(questions))
}

#[test]
fn questions_are_strict_and_bounded() {
    let asks = |list: &[&str]| Outcome::Asks(list.iter().map(|q| (*q).to_owned()).collect());
    let block = |list: &str| format!("Dudo.\n{OPEN}\n{list}\n{CLOSE}\n");
    assert_eq!(parse(&block(r#"["¿A?", " ¿B\u202e? "]"#)).unwrap(), asks(&["¿A?", "¿B⟨U+202E⟩?"]));
    let long = parse(&block(&format!("[\"{}\"]", "x".repeat(5000)))).unwrap();
    assert!(matches!(long, Outcome::Asks(q) if q[0].len() == MAX_QUESTION));
    for plain in ["Hecho", "uso <preguntas> en una frase </preguntas>", ""] {
        assert_eq!(parse(plain).unwrap(), Outcome::Done(plain.into()));
    }
    for bad in ["[]", "[\" \"]", "¿A?", "[1]", r#"["1","2","3","4","5","6"]"#] {
        assert!(parse(&block(bad)).is_err(), "{bad}");
    }
    assert!(parse(&format!("{}algo más", block(r#"["¿A?"]"#))).is_err());
    // El ejemplo de las instrucciones no debe confundirse con una respuesta.
    assert!(parse(&instructions("x")).is_err());
}
