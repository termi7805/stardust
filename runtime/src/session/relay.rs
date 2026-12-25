use stardust_core::{Conversation, Entry, Notice};

use super::{Message, SessionEvent};

const MAX_BYTES: usize = 48 * 1024;

#[derive(Clone, Default)]
pub(super) struct Relay {
    text: String,
    speaking: bool,
}

pub fn history(conversation: &Conversation) -> String {
    let mut relay = Relay::default();
    let mut bytes = 0;
    let recent = conversation.entries.iter().rev().take_while(|entry| {
        let fits = bytes < MAX_BYTES;
        bytes += match entry {
            Entry::Person { text, .. } | Entry::Agent { text } => text.len(),
            _ => 0,
        };
        fits
    });
    let first = conversation.entries.len() - recent.count();
    for entry in conversation.entries.iter().skip(first) {
        match entry {
            Entry::Person { text, files } => {
                relay.asked(&Message { text: text.clone(), files: files.clone() });
            }
            Entry::Agent { text } => {
                relay.pause();
                relay.said(text);
            }
            Entry::Step(step) => relay.did(&step.call.tool, &step.call.detail),
            Entry::Note { notice } => relay.noticed(notice),
            Entry::Problem { .. } => {}
        }
    }
    relay.whole()
}

impl From<String> for Relay {
    fn from(text: String) -> Self {
        Self { text, speaking: false }
    }
}

impl Relay {
    pub fn whole(&self) -> String {
        match self.text.trim_end() {
            "" => String::new(),
            text => format!("{text}\n\n"),
        }
    }

    pub fn asked(&mut self, message: &Message) {
        self.note(&format!("Persona: {}\n\n", message.whole().trim_end()));
    }

    pub fn answered(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::Text(text) => self.said(text),
            SessionEvent::Step { tool, detail, .. } => self.did(tool, detail),
            _ => {}
        }
    }

    fn said(&mut self, text: &str) {
        if self.speaking {
            self.remember(text);
        } else if !text.trim().is_empty() {
            self.note(&format!("Agente: {}", text.trim_start()));
            self.speaking = true;
        }
    }

    fn did(&mut self, tool: &str, detail: &str) {
        self.note(&format!("[{tool}: {detail}]\n"));
    }

    fn noticed(&mut self, notice: &Notice) {
        let text = match notice {
            Notice::Merged { base, .. } => format!("Cambios fusionados en {base}."),
            Notice::PullRequest { url } => format!("Pull request abierto: {url}"),
            Notice::TurnStopped => "La persona ha parado aquí al agente.".into(),
            Notice::AgentReplaced => "Aquí empezó otro agente, que recibió lo hablado.".into(),
            Notice::Text { text } => text.clone(),
            _ => return,
        };
        self.note(&format!("[{text}]\n"));
    }

    fn note(&mut self, part: &str) {
        self.pause();
        self.remember(part);
    }

    fn pause(&mut self) {
        if std::mem::take(&mut self.speaking) {
            self.text.truncate(self.text.trim_end().len());
            self.remember("\n\n");
        }
    }

    fn remember(&mut self, part: &str) {
        let text = &mut self.text;
        text.push_str(part);
        if text.len() > MAX_BYTES {
            let cut = text.ceil_char_boundary(text.len() - MAX_BYTES);
            let line = text[cut..].find('\n').map_or(cut, |at| cut + at + 1);
            text.drain(..if line < text.len() { line } else { cut });
        }
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{Attachment, ToolCall, ToolStep, Update};

    use super::*;

    fn told(updates: impl IntoIterator<Item = Update>) -> String {
        let mut conversation = Conversation::default();
        updates.into_iter().for_each(|update| conversation.apply(update));
        history(&conversation)
    }

    fn step(detail: &str) -> Entry {
        let (tool, detail) = ("Bash".into(), detail.into());
        let call = ToolCall { tool, detail, ..ToolCall::default() };
        Entry::Step(ToolStep { id: "a".into(), call })
    }

    fn asked(text: &str, files: Vec<Attachment>) -> Update {
        Update::TurnStarted { text: text.into(), files, at: 0 }
    }

    #[test]
    fn a_saved_conversation_is_told_like_the_one_in_progress() {
        let file = Attachment { name: "a.png".into(), path: "/x/a.png".into(), bytes: 1 };
        let stopped = Entry::Note { notice: Notice::TurnStopped };
        let saved = told([
            asked("mira", vec![file.clone()]),
            Update::Text { text: "Voy.\n".into() },
            Update::Add { entry: step("ls") },
            Update::Text { text: "Hecho.".into() },
            Update::Add { entry: stopped },
            asked("sigue", vec![]),
        ]);
        let expected = "Persona: mira\n\nArchivos adjuntos, que puedes leer:\n- /x/a.png\n\n\
                        Agente: Voy.\n\n[Bash: ls]\nAgente: Hecho.\n\n\
                        [La persona ha parado aquí al agente.]\nPersona: sigue\n\n";
        assert_eq!(saved, expected);

        let mut live = Relay::default();
        live.asked(&Message { text: "mira".into(), files: vec![file] });
        live.answered(&SessionEvent::Text("Vo".into()));
        live.answered(&SessionEvent::Text("y.\n".into()));
        let did = |detail: &str| SessionEvent::Step {
            id: "a".into(),
            tool: "Bash".into(),
            detail: detail.into(),
        };
        live.answered(&did("ls"));
        live.answered(&SessionEvent::Text("Hecho.".into()));
        assert!(expected.starts_with(&live.whole()), "{}", live.whole());
        assert_eq!(told([]), "");
    }

    #[test]
    fn only_the_end_of_a_long_conversation_is_told() {
        let long = |n: usize| format!("{n} {}\n", "ñ".repeat(2000));
        let told = told((0..200).map(|n| asked(&long(n), vec![])));
        assert!(told.len() <= MAX_BYTES + 2 && told.len() > MAX_BYTES / 2);
        assert!(told.starts_with("Persona: ") || told.starts_with('\n'), "{}", &told[..40]);
        assert!(told.contains("Persona: 199 ") && !told.contains("Persona: 100 "));
    }
}
