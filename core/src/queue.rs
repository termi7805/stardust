use serde::{Deserialize, Serialize};

use crate::{Attachment, Failure, Problem};

pub const MAX_QUEUED: usize = 20;
pub const MAX_QUEUED_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: u32,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Attachment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Pause {
    Failed,
    Stopped,
    Limit,
    Closed,
    NotSent { failure: Failure },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QueueChange {
    Edit { message: u32, text: String },
    Remove { message: u32 },
    Resume,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    next: u32,
    messages: Vec<Queued>,
    paused: Option<Pause>,
}

impl Queue {
    pub fn next(&self) -> u32 {
        self.next
    }

    pub fn messages(&self) -> &[Queued] {
        &self.messages
    }

    pub fn paused(&self) -> Option<&Pause> {
        self.paused.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn is_going(&self) -> bool {
        !self.messages.is_empty() && self.paused.is_none()
    }

    pub fn add(&mut self, text: String, files: Vec<Attachment>) -> Result<(), Problem> {
        if self.messages.len() >= MAX_QUEUED {
            return Err(Self::full());
        }
        self.fits(self.bytes() + text.len())?;
        self.messages.push(Queued { id: self.next, text, files });
        self.next += 1;
        Ok(())
    }

    pub fn edit(&mut self, message: u32, text: String) -> Result<(), Problem> {
        let at = self.find(message)?;
        self.fits(self.bytes() - self.messages[at].text.len() + text.len())?;
        self.messages[at].text = text;
        Ok(())
    }

    pub fn remove(&mut self, message: u32) -> Result<Queued, Problem> {
        let at = self.find(message)?;
        Ok(self.drop_at(at))
    }

    pub fn take(&mut self) -> Option<Queued> {
        self.is_going().then(|| self.drop_at(0))
    }

    pub fn put_back(&mut self, message: Queued) {
        self.messages.insert(0, message);
    }

    pub fn pause(&mut self, why: Pause) -> bool {
        let pauses = self.is_going();
        if pauses {
            self.paused = Some(why);
        }
        pauses
    }

    pub fn resume(&mut self) {
        self.paused = None;
    }

    fn drop_at(&mut self, at: usize) -> Queued {
        let gone = self.messages.remove(at);
        if self.messages.is_empty() {
            self.paused = None;
        }
        gone
    }

    fn find(&self, message: u32) -> Result<usize, Problem> {
        let at = self.messages.iter().position(|queued| queued.id == message);
        at.ok_or(Problem::NotQueued)
    }

    fn bytes(&self) -> usize {
        self.messages.iter().map(|queued| queued.text.len()).sum()
    }

    fn fits(&self, bytes: usize) -> Result<(), Problem> {
        if bytes > MAX_QUEUED_BYTES { Err(Self::full()) } else { Ok(()) }
    }

    fn full() -> Problem {
        Problem::QueueFull { max: MAX_QUEUED as u32, max_kb: (MAX_QUEUED_BYTES / 1024) as u32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(texts: &[&str]) -> Queue {
        let mut queue = Queue::default();
        texts.iter().for_each(|text| queue.add((*text).into(), vec![]).unwrap());
        queue
    }

    fn texts(queue: &Queue) -> Vec<&str> {
        queue.messages().iter().map(|queued| &queued.text[..]).collect()
    }

    #[test]
    fn messages_keep_their_order_and_their_number() {
        let mut queue = queue(&["a", "b", "c"]);
        queue.edit(1, "B".into()).unwrap();
        assert_eq!(queue.remove(2).unwrap().text, "c");
        queue.add("d".into(), vec![]).unwrap();
        assert_eq!(texts(&queue), ["a", "B", "d"]);
        assert_eq!(queue.messages()[2].id, 3, "no reutiliza el número de otro");
        assert_eq!(queue.edit(2, "x".into()), Err(Problem::NotQueued));
        let first = queue.take().unwrap();
        assert_eq!((first.id, &first.text[..]), (0, "a"));
        queue.put_back(first);
        assert_eq!(texts(&queue), ["a", "B", "d"]);
    }

    #[test]
    fn a_paused_queue_waits_until_it_is_resumed_or_emptied() {
        let mut queue = queue(&["a", "b"]);
        assert!(queue.pause(Pause::Stopped));
        assert!(!queue.pause(Pause::Failed), "se queda el primer motivo");
        queue.add("c".into(), vec![]).unwrap();
        assert_eq!((queue.take(), queue.paused()), (None, Some(&Pause::Stopped)));
        queue.resume();
        assert!(queue.is_going() && queue.take().is_some());
        queue.pause(Pause::Limit);
        (1..3).for_each(|id| drop(queue.remove(id).unwrap()));
        assert_eq!(queue.paused(), None);
        assert!(!queue.pause(Pause::Failed), "vacía no hay nada que parar");
    }

    #[test]
    fn the_queue_has_a_limit() {
        let mut full = queue(&["a"; MAX_QUEUED]);
        assert!(matches!(full.add("b".into(), vec![]), Err(Problem::QueueFull { .. })));
        let long = "x".repeat(MAX_QUEUED_BYTES);
        assert!(matches!(full.edit(0, long.clone()), Err(Problem::QueueFull { .. })));
        assert_eq!(full.messages()[0].text, "a");
        let mut queue = queue(&[&long]);
        assert!(queue.add("b".into(), vec![]).is_err());
        queue.edit(0, "corto".into()).unwrap();
        queue.add("b".into(), vec![]).unwrap();
    }
}
