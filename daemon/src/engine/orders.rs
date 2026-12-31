use stardust_core::{
    QueueChange,
    run::{Order, RunId},
};

use super::*;

impl<B: Backend> Engine<B> {
    pub(super) fn order(&mut self, respond: Responder, run: RunId, order: Order) {
        let done = match run {
            RunId::Session(id) => {
                let step = match &order {
                    Order::Say { step, .. }
                    | Order::Interrupt { step }
                    | Order::Decide { step, .. } => step,
                    _ => return respond.send(Err(Problem::CannotDo { run }.into())),
                };
                if let Err(e) = self.is_chat(id, step) {
                    return respond.send(Err(failure(e)));
                }
                match order {
                    Order::Say { text, files, .. } if !files.is_empty() => {
                        return self.attach_and_say(respond, id, (text, files));
                    }
                    Order::Say { text, .. } => self.hear_person(id, text, Default::default()),
                    Order::Decide { need, decision, .. } => {
                        self.decide_session(id, &need, decision)
                    }
                    _ => self.interrupt(id),
                }
            }
            RunId::Workflow(id) => match order {
                Order::Approve { step, need, commit } => {
                    let node = self.still_asks(id, &step, &need);
                    match node.and_then(|node| {
                        let changed = Problem::ContentChanged { node: node.clone() };
                        Ok((node, commit.because(changed)?))
                    }) {
                        Ok((node, commit)) => return self.approve(respond, id, node, &commit),
                        Err(e) => Err(e),
                    }
                }
                Order::Reject { step, need, reason } => {
                    let node = self.still_asks(id, &step, &need);
                    node.and_then(|node| self.reject(id, node, reason))
                }
                Order::Answer { step, need, text } => {
                    let node = self.still_asks(id, &step, &need);
                    node.and_then(|node| self.answer(id, node, text))
                }
                Order::Decide { step, need, decision } => {
                    node_id(&step).and_then(|node| self.decide_workflow(id, node, &need, decision))
                }
                Order::Retry { step } => node_id(&step).and_then(|node| self.retry(id, node)),
                Order::Cancel => self.cancel(id),
                Order::Say { .. } | Order::Interrupt { .. } => {
                    Err(anyhow!(Problem::CannotDo { run }))
                }
            },
            RunId::External(id) => self.order_external(id, order),
        };
        respond.send(done.map(|()| Reply::Done).map_err(failure));
    }

    pub(super) fn secure(&mut self, run: RunId, attempts: Option<u8>) -> Result<()> {
        let id = job(run)?;
        self.ensure_free(id)?;
        let record = self.record(id)?;
        for node in record.job.secure(attempts)? {
            record.node_bases.remove(&node);
            record.logs.remove(&node);
        }
        let node = record.job.security().map(|node| node.spec.id.clone());
        let notice = match attempts {
            Some(attempts) => Notice::Secured { attempts },
            None => Notice::Unsecured,
        };
        match &node {
            Some(node) => self.event((id, node), EventKind::Directive, notice),
            None => self.event(id, EventKind::Directive, notice),
        }
        self.touch(id);
        Ok(())
    }

    pub(super) fn secure_new(&mut self, id: JobId) -> Result<()> {
        let job = &self.record(id)?.job;
        let (repo, has_own) = (job.spec.repo.clone(), job.security().is_some());
        let Some(attempts) = self.security_of(&repo).attempts().filter(|_| !has_own) else {
            return Ok(());
        };
        if let Err(e) = self.secure(id.into(), Some(attempts)) {
            self.event(id, EventKind::Fault, Notice::Failed(failure(e)));
        }
        Ok(())
    }

    pub(super) fn rename(&mut self, run: RunId, title: &str) -> Result<()> {
        self.rename_session(session(run)?, title)
    }

    pub(super) fn archive(&mut self, run: RunId, archived: bool) -> Result<()> {
        self.archive_session(session(run)?, archived)
    }

    pub(super) fn queue(&mut self, run: RunId, change: QueueChange) -> Result<()> {
        self.change_queue(session(run)?, change)
    }

    pub(super) fn delete(&mut self, respond: Responder, run: RunId) {
        match run {
            RunId::Session(id) => self.delete_session(respond, id),
            RunId::Workflow(id) => self.discard(respond, id),
            RunId::External(id) => {
                let done = self.delete_external(id);
                respond.send(done.map(|()| Reply::Done).map_err(failure));
            }
        }
    }

    pub(super) fn choose_engine(
        &mut self,
        run: RunId,
        step: &Id,
        engine: stardust_core::Engine,
    ) -> Result<()> {
        let id = session(run)?;
        self.is_chat(id, step)?;
        self.set_engine(id, engine)
    }

    pub(super) fn instruct(&mut self, run: RunId, step: &Id, text: String) -> Result<()> {
        self.directive(job(run)?, node_id(step)?, text)
    }

    pub(super) fn phase(&self, run: RunId, step: &Id) -> Result<Key> {
        Ok((job(run)?, node_id(step)?))
    }

    fn is_chat(&mut self, id: SessionId, step: &Id) -> Result<()> {
        self.chat(id)?;
        if *step != Id::chat() {
            bail!(Problem::UnknownStep { step: step.to_string() });
        }
        Ok(())
    }

    fn still_asks(&mut self, id: JobId, step: &Id, need: &Id) -> Result<NodeId> {
        let node = node_id(step)?;
        let open = self.record(id)?.job.node(&node)?.need();
        if open.is_some_and(|open| open.id != *need) {
            bail!(Problem::ContentChanged { node });
        }
        Ok(node)
    }
}

fn session(run: RunId) -> Result<SessionId> {
    let RunId::Session(id) = run else { bail!(Problem::CannotDo { run }) };
    Ok(id)
}

fn job(run: RunId) -> Result<JobId> {
    let RunId::Workflow(id) = run else { bail!(Problem::CannotDo { run }) };
    Ok(id)
}

pub(super) fn node_id(step: &Id) -> Result<NodeId> {
    NodeId::try_from(step.as_str()).ok().because(Problem::UnknownStep { step: step.to_string() })
}
