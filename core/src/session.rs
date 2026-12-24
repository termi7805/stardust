//! Sesión: una conversación continua con un agente que trabaja en su propio worktree.

use std::{collections::VecDeque, fmt, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{DiffStat, Engine, ProjectId};

/// Lo que ocupa como mucho una conversación; al pasarse se olvida lo más antiguo. JSON puede
/// sextuplicar el texto al escaparlo, y aun así cabe en un mensaje del protocolo.
const MAX_BYTES: usize = 512 * 1024;
/// Una entrada mayor se parte: si no, olvidar «lo más antiguo» podría vaciar la conversación.
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const ENTRY_OVERHEAD: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u32);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S-{:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Le toca escribir a la persona.
    Waiting,
    Working,
    /// Se están entregando sus cambios.
    Delivering,
}

/// Lo que se ve de una sesión sin abrirla.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    /// `None`: es independiente.
    #[serde(default)]
    pub project: Option<ProjectId>,
    pub repo: PathBuf,
    pub base_branch: String,
    /// Rama propia de la sesión, que vive en su worktree.
    #[serde(default)]
    pub branch: String,
    /// Aparece al preparar el primer turno.
    #[serde(default)]
    pub worktree: PathBuf,
    pub engine: Engine,
    pub status: SessionStatus,
    /// El modelo que dice estar usando el agente.
    pub model: Option<String>,
    pub cost_usd: f64,
    /// Cambios sin entregar, guardados al final del último turno.
    pub diff: DiffStat,
    pub commit: Option<String>,
    /// Última entrega: el commit fusionado o la dirección del pull request.
    pub delivered: Option<String>,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entry {
    Person {
        text: String,
    },
    Agent {
        text: String,
    },
    Step {
        id: String,
        tool: String,
        detail: String,
        /// `None` mientras corre.
        failed: Option<bool>,
    },
    Problem {
        text: String,
    },
    /// Algo que ha hecho Stardust: parar el turno, entregar los cambios.
    Note {
        text: String,
    },
}

impl Entry {
    fn len(&self) -> usize {
        ENTRY_OVERHEAD
            + match self {
                Self::Person { text }
                | Self::Agent { text }
                | Self::Problem { text }
                | Self::Note { text } => text.len(),
                Self::Step { id, tool, detail, .. } => id.len() + tool.len() + detail.len(),
            }
    }
}

/// Cambio en una conversación. El daemon y sus clientes lo aplican igual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update {
    Add {
        entry: Entry,
    },
    /// Continúa lo que está diciendo el agente.
    Text {
        text: String,
    },
    StepEnded {
        id: String,
        failed: bool,
    },
    /// Nada sigue corriendo.
    StepsStopped,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub entries: VecDeque<Entry>,
    /// Entradas antiguas que ya no están.
    pub forgotten: u64,
}

impl Conversation {
    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Add { entry: Entry::Agent { text } } => self.speak(&text, true),
            Update::Add { entry } => self.entries.push_back(entry),
            Update::Text { text } => {
                let speaking = matches!(self.entries.back(), Some(Entry::Agent { .. }));
                // Los saltos entre párrafos no empiezan nada.
                if !speaking && text.trim().is_empty() {
                    return;
                }
                self.speak(if speaking { &text } else { text.trim_start() }, !speaking);
            }
            Update::StepEnded { id: ended, failed } => {
                let step = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Step { id, failed, .. } if *id == ended && failed.is_none() => {
                        Some(failed)
                    }
                    _ => None,
                });
                if let Some(step) = step {
                    *step = Some(failed);
                }
                return;
            }
            Update::StepsStopped => {
                for entry in &mut self.entries {
                    if let Entry::Step { failed: failed @ None, .. } = entry {
                        *failed = Some(true);
                    }
                }
                return;
            }
        }
        self.trim();
    }

    /// Añade lo que dice el agente en entradas de `MAX_ENTRY_BYTES` como mucho.
    fn speak(&mut self, mut text: &str, mut new: bool) {
        loop {
            let used = match self.entries.back() {
                Some(Entry::Agent { text }) if !new => text.len(),
                _ => {
                    self.entries.push_back(Entry::Agent { text: String::new() });
                    0
                }
            };
            let (now, rest) = split_text(text, MAX_ENTRY_BYTES.saturating_sub(used));
            if let Some(Entry::Agent { text }) = self.entries.back_mut() {
                text.push_str(now);
            }
            if rest.is_empty() {
                return;
            }
            (text, new) = (rest, true);
        }
    }

    /// Una conversación guardada antes de que hubiera tope por entrada, ya dentro de él.
    pub fn refit(&mut self) {
        let long = |e: &Entry| e.len() > ENTRY_OVERHEAD + MAX_ENTRY_BYTES;
        if self.entries.iter().any(long) {
            for entry in std::mem::take(&mut self.entries) {
                self.apply(Update::Add { entry });
            }
        }
    }

    fn trim(&mut self) {
        let mut bytes: usize = self.entries.iter().map(Entry::len).sum();
        while bytes > MAX_BYTES
            && self.entries.len() > 1
            && let Some(old) = self.entries.pop_front()
        {
            bytes -= old.len();
            self.forgotten += 1;
        }
    }

    /// El final de la conversación como texto, para ponerla al día a un agente recién arrancado.
    pub fn transcript(&self, max: usize) -> String {
        let (mut parts, mut bytes) = (vec![], 0);
        for entry in self.entries.iter().rev() {
            let part = match entry {
                Entry::Person { text } => format!("Persona: {text}\n\n"),
                Entry::Agent { text } => format!("Agente: {}\n\n", text.trim_end()),
                Entry::Step { tool, detail, .. } => format!("[{tool}: {detail}]\n"),
                Entry::Note { text } => format!("[{text}]\n"),
                Entry::Problem { .. } => continue,
            };
            bytes += part.len();
            if bytes > max {
                break;
            }
            parts.push(part);
        }
        parts.reverse();
        parts.concat()
    }
}

/// Los primeros `max` bytes, mejor hasta un salto de línea, y el resto.
pub fn split_text(text: &str, max: usize) -> (&str, &str) {
    if text.len() <= max {
        return (text, "");
    }
    let end = text.floor_char_boundary(max);
    let line = text[..end].rfind('\n').map(|at| at + 1).filter(|at| *at > end / 2);
    text.split_at(line.unwrap_or(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Update {
        Update::Text { text: text.into() }
    }

    fn step(id: &str) -> Update {
        let (tool, detail) = ("Bash".into(), "ls".into());
        Update::Add { entry: Entry::Step { id: id.into(), tool, detail, failed: None } }
    }

    #[test]
    fn text_continues_until_something_else_happens() {
        let mut c = Conversation::default();
        for update in
            [text("\n\n"), text("\n\nho"), text("la"), step("a"), text("\n\n"), text("ya")]
        {
            c.apply(update);
        }
        c.apply(step("b"));
        c.apply(Update::StepEnded { id: "a".into(), failed: false });
        c.apply(Update::StepsStopped);
        let agent = |text: &str| Entry::Agent { text: text.into() };
        assert_eq!((&c.entries[0], &c.entries[2]), (&agent("hola"), &agent("ya")));
        let failed = |i: usize| match c.entries[i] {
            Entry::Step { failed, .. } => failed,
            _ => panic!(),
        };
        assert_eq!((failed(1), failed(3)), (Some(false), Some(true)));
        assert_eq!(c.transcript(1000), "Agente: hola\n\n[Bash: ls]\nAgente: ya\n\n[Bash: ls]\n");
        assert_eq!(c.transcript(20), "[Bash: ls]\n");
    }

    #[test]
    fn a_huge_text_is_split_and_the_end_is_kept() {
        let huge = format!("{}fin", "ñ línea\n".repeat(200_000));
        let mut c = Conversation::default();
        c.apply(step("a"));
        c.apply(text(&huge));
        let said = |c: &Conversation| {
            let all = c.entries.iter().filter_map(|e| match e {
                Entry::Agent { text } if text.len() <= MAX_ENTRY_BYTES => Some(text.as_str()),
                _ => None,
            });
            all.collect::<String>()
        };
        assert!(c.forgotten > 0 && said(&c).len() > MAX_BYTES * 3 / 4);
        assert!(huge.ends_with(&said(&c)));

        let mut old = Conversation::default();
        old.entries.push_back(Entry::Agent { text: huge.clone() });
        old.refit();
        assert!(old.entries.len() > 2 && huge.ends_with(&said(&old)));
    }

    #[test]
    fn the_worst_conversation_fits_in_a_message() {
        let mut c = Conversation::default();
        for _ in 0..200 {
            c.apply(text(&"\u{1}".repeat(10_000)));
            c.apply(step("x"));
        }
        assert!(c.forgotten > 0 && c.entries.len() > 10);
        assert!(serde_json::to_string(&c).unwrap().len() < crate::protocol::MAX_LINE_BYTES);
    }
}
