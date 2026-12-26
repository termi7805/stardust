use stardust_core::{Pause, QueueChange, Queued, SessionId, run::Outcome};

use super::*;
use crate::attachments::Attached;

impl<B: Backend> Engine<B> {
    pub(super) fn hear_person(
        &mut self,
        id: SessionId,
        text: String,
        mut attached: Attached,
    ) -> Result<()> {
        sessions::check_message(&text, attached.files().len())?;
        let record = &self.chat(id)?.record;
        if record.idle().is_ok() && !record.queue.is_going() {
            return self.say(id, text, attached);
        }
        attached.move_into(&self.attachments_of(id))?;
        let files = attached.files().to_vec();
        self.chat(id)?.record.queue.add(text, files)?;
        attached.keep();
        self.queue_changed(id);
        Ok(())
    }

    pub(super) fn change_queue(&mut self, id: SessionId, change: QueueChange) -> Result<()> {
        let queue = &mut self.chat(id)?.record.queue;
        match change {
            QueueChange::Edit { message, text } => {
                let kept = queue.messages().iter().find(|queued| queued.id == message);
                let files = kept.because(Problem::NotQueued)?.files.len();
                sessions::check_message(&text, files)?;
                queue.edit(message, text)?;
            }
            QueueChange::Remove { message } => {
                let gone = queue.remove(message)?;
                self.forget_files(id, gone);
            }
            QueueChange::Resume => {
                queue.resume();
                self.advance(id);
            }
        }
        self.queue_changed(id);
        Ok(())
    }

    fn forget_files(&self, id: SessionId, gone: Queued) {
        let own = self.attachments_of(id);
        let folders = gone.files.iter().filter_map(|file| file.path.parent());
        let folder = folders.into_iter().find(|folder| folder.parent() == Some(&own));
        let Some(folder) = folder.map(Path::to_path_buf) else { return };
        spawn_blocking(move || {
            if let Err(e) = fs::remove_dir_all(&folder)
                && e.kind() != ErrorKind::NotFound
            {
                eprintln!("stardustd: {}: {e}", folder.display());
            }
        });
    }

    pub(super) fn turn_over(&mut self, id: SessionId, outcome: Outcome) {
        let why = match outcome {
            Outcome::Done | Outcome::Skipped => return self.advance(id),
            _ if self.stopping => Pause::Closed,
            Outcome::Stopped => Pause::Stopped,
            Outcome::Limit => Pause::Limit,
            Outcome::Failed => Pause::Failed,
        };
        self.pause_queue(id, why);
    }

    pub(super) fn pause_queue(&mut self, id: SessionId, why: Pause) {
        if self.chat(id).is_ok_and(|chat| chat.record.queue.pause(why)) {
            self.queue_changed(id);
        }
    }

    pub(super) fn advance(&mut self, id: SessionId) {
        let stopping = self.stopping;
        let Ok(chat) = self.chat(id) else { return };
        if chat.record.idle().is_err() || !chat.record.queue.is_going() {
            return;
        }
        if stopping {
            return self.pause_queue(id, Pause::Closed);
        }
        let Some(next) = chat.record.queue.take() else { return };
        if let Err(e) = self.send_queued(id, &next) {
            let failure = sessions::shown(&failure(e));
            let Ok(chat) = self.chat(id) else { return };
            chat.record.queue.put_back(next);
            if !(chat.is_live() && failure.has(|p| *p == Problem::AgentClosing)) {
                self.event(id, EventKind::Fault, Notice::Failed(failure.clone()));
                self.pause_queue(id, Pause::NotSent { failure });
            }
        }
        self.queue_changed(id);
    }

    fn send_queued(&mut self, id: SessionId, next: &Queued) -> Result<()> {
        if let Some(lost) = next.files.iter().find(|file| !file.path.is_file()) {
            bail!(Problem::CannotAttach { name: lost.name.clone() });
        }
        self.say(id, next.text.clone(), Attached::kept(next.files.clone()))
    }

    fn queue_changed(&mut self, id: SessionId) {
        let Some(record) = self.sessions.record(id) else { return };
        let message = ServerMessage::Queue { run: id.into(), queue: record.queue.clone() };
        self.send_watchers(id.into(), &Id::chat(), &message);
        self.sessions.unsaved.insert(id);
        self.urgent = true;
    }
}
