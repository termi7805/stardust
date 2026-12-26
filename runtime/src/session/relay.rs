use stardust_core::{
    Notice,
    run::{Content, Transcript},
};

use super::{Message, SessionEvent};

const MAX_BYTES: usize = 48 * 1024;

#[derive(Clone, Default)]
pub(super) struct Relay {
    text: String,
    speaking: bool,
}

pub fn history(talk: &Transcript) -> String {
    let mut relay = Relay::default();
    let mut bytes = 0;
    let recent = talk.entries.iter().rev().take_while(|entry| {
        let fits = bytes < MAX_BYTES;
        bytes += match &entry.content {
            Content::Person { text, .. } | Content::Agent { text } => text.len(),
            _ => 0,
        };
        fits
    });
    let first = talk.entries.len() - recent.count();
    for entry in talk.entries.iter().skip(first) {
        match &entry.content {
            Content::Person { text, files } => {
                relay.asked(&Message { text: text.clone(), files: files.clone() });
            }
            Content::Agent { text } => {
                relay.pause();
                relay.said(text);
            }
            Content::Tool(call) => relay.did(&call.tool, &call.detail),
            Content::Note { notice } => relay.noticed(notice),
            Content::Problem { .. } => {}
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
        self.note(&format!("Person: {}\n\n", message.whole().trim_end()));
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
            self.note(&format!("Agent: {}", text.trim_start()));
            self.speaking = true;
        }
    }

    fn did(&mut self, tool: &str, detail: &str) {
        self.note(&format!("[{tool}: {detail}]\n"));
    }

    fn noticed(&mut self, notice: &Notice) {
        let text = match notice {
            Notice::Merged { base, .. } => format!("Changes merged into {base}."),
            Notice::PullRequest { url } => format!("Pull request opened: {url}"),
            Notice::TurnStopped => "The person stopped the agent here.".into(),
            Notice::AgentReplaced => {
                "Another agent started here, and was given what had been said.".into()
            }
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
    use stardust_core::{Attachment, ToolCall};

    use super::*;

    enum Did {
        Asked(String, Vec<Attachment>),
        Said(&'static str),
        Added(Content),
    }

    fn told(all: impl IntoIterator<Item = Did>) -> String {
        let mut talk = Transcript::default();
        for did in all {
            let writes = match did {
                Did::Asked(text, files) => vec![talk.adding(Content::Person { text, files })],
                Did::Said(text) => talk.saying(text),
                Did::Added(content) => vec![talk.adding(content)],
            };
            for write in writes {
                talk.write(write).unwrap();
            }
        }
        history(&talk)
    }

    #[test]
    fn a_saved_conversation_is_told_like_the_one_in_progress() {
        let file = Attachment { name: "a.png".into(), path: "/x/a.png".into(), bytes: 1 };
        let stopped = Content::Note { notice: Notice::TurnStopped };
        let call = ToolCall { tool: "Bash".into(), detail: "ls".into(), ..ToolCall::default() };
        let saved = told([
            Did::Asked("mira".into(), vec![file.clone()]),
            Did::Said("Voy.\n"),
            Did::Added(Content::Tool(call)),
            Did::Said("Hecho."),
            Did::Added(stopped),
            Did::Asked("sigue".into(), vec![]),
        ]);
        let expected = "Person: mira\n\nAttached files, which you can read:\n- /x/a.png\n\n\
                        Agent: Voy.\n\n[Bash: ls]\nAgent: Hecho.\n\n\
                        [The person stopped the agent here.]\nPerson: sigue\n\n";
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
        let told = told((0..200).map(|n| Did::Asked(long(n), vec![])));
        assert!(told.len() <= MAX_BYTES + 2 && told.len() > MAX_BYTES / 2);
        assert!(told.starts_with("Person: ") || told.starts_with('\n'), "{}", &told[..40]);
        assert!(told.contains("Person: 199 ") && !told.contains("Person: 100 "));
    }
}
