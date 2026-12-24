//! Crear un proyecto clonando de GitHub. Lo hace el daemon: aquí solo se sigue cómo va.

use super::*;

/// La clonación que se ha pedido desde esta ventana.
pub struct Cloning {
    pub dest: PathBuf,
    /// En qué va y su porcentaje. `None` hasta que git empieza a contarlo.
    pub progress: Option<(CloneStage, u8)>,
    pub cancelling: bool,
}

impl Model {
    pub fn clone_project(&mut self, name: String, source: String, dest: PathBuf) {
        if self.creating == Create::Sending {
            return;
        }
        let command = Command::CloneProject { name, source, dest: dest.clone() };
        self.creating = match self.request(command, Pending::CloneProject) {
            Ok(()) => {
                self.cloning = Some(Cloning { dest, progress: None, cancelling: false });
                Create::Sending
            }
            Err(e) => Create::Failed(e),
        };
        self.changes |= Changes::PROJECTS;
    }

    pub fn cancel_clone(&mut self) {
        let Some(cloning) = self.cloning.as_mut().filter(|c| !c.cancelling) else { return };
        cloning.cancelling = true;
        let dest = cloning.dest.clone();
        // Si ya había acabado, lo dirá la otra respuesta.
        if let Err(e) = self.request(Command::CancelClone { dest }, Pending::CancelClone) {
            self.fail(e);
        }
        self.changes |= Changes::PROJECTS;
    }

    pub(super) fn clone_progress(&mut self, dest: &Path, stage: CloneStage, percent: u8) {
        if let Some(cloning) = self.cloning.as_mut().filter(|c| c.dest == dest) {
            cloning.progress = Some((stage, percent.min(100)));
            self.changes |= Changes::PROJECTS;
        }
    }

    /// Quien se haya ido a otra página se queda en ella: se lo dice un aviso.
    pub(super) fn cloned(&mut self, result: Result<Reply, String>) {
        let cancelled = self.cloning.take().is_some_and(|c| c.cancelling);
        let here = self.view == View::NewProject;
        self.creating = match result {
            Ok(Reply::ProjectCreated { project }) => {
                if here {
                    self.show(View::Project(project));
                } else {
                    let name = self.project(project).map_or("", |p| &p.name);
                    self.inform(format!("Repositorio clonado: ya tienes el proyecto «{name}»"));
                }
                Create::Created
            }
            Err(_) if cancelled => {
                self.inform("Clonación cancelada".into());
                Create::Idle
            }
            Ok(_) => Create::Failed("respuesta inesperada de stardustd".into()),
            Err(e) => {
                if !here {
                    let reason = e.lines().next().unwrap_or_default();
                    self.fail(format!("No se ha clonado el repositorio: {reason}"));
                }
                Create::Failed(e)
            }
        };
        self.changes |= Changes::PROJECTS;
    }

    pub(super) fn clone_lost(&mut self) {
        self.cloned(Err(
            "se perdió la conexión mientras se clonaba\nSi stardustd sigue en marcha, \
                         terminará solo y el proyecto aparecerá en la lista."
                .into(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tests::*, *};

    fn start(model: &mut Model) {
        model.show(View::NewProject);
        model.clone_project("x".into(), "ana/x".into(), "/p/x".into());
        assert_eq!(model.creating, Create::Sending);
    }

    fn progress(model: &mut Model, dest: &str) {
        let (dest, stage) = (dest.into(), CloneStage::Downloading);
        model.receive(Incoming::Message(ServerMessage::Cloning { dest, stage, percent: 42 }));
    }

    #[test]
    fn a_clone_is_followed_and_opens_its_project() {
        let (mut model, rx) = model(at_gate("aaa1"));
        sent(&rx);
        start(&mut model);
        let asked = sent(&rx);
        progress(&mut model, "/otra");
        assert_eq!(model.cloning.as_ref().unwrap().progress, None);
        progress(&mut model, "/p/x");
        let shown = model.cloning.as_ref().unwrap().progress;
        assert_eq!(shown, Some((CloneStage::Downloading, 42)));
        let project = ProjectId(7);
        reply(&mut model, asked[0].id, Ok(Reply::ProjectCreated { project }));
        assert_eq!((model.view, &model.creating), (View::Project(project), &Create::Created));
        assert!(model.cloning.is_none());
    }

    #[test]
    fn leaving_the_page_does_not_lose_the_result() {
        for ok in [true, false] {
            let (mut model, rx) = model(at_gate("aaa1"));
            sent(&rx);
            start(&mut model);
            let asked = sent(&rx);
            model.show(View::Work);
            let project = ProjectId(7);
            let result =
                if ok { Ok(Reply::ProjectCreated { project }) } else { Err("x\ny".into()) };
            reply(&mut model, asked[0].id, result);
            assert_eq!(model.view, View::Work, "no se le mueve de donde está");
            assert_eq!(model.notice.as_ref().unwrap().error, !ok);
        }
    }

    #[test]
    fn a_clone_can_be_cancelled_or_lose_the_connection() {
        let (mut model, rx) = model(at_gate("aaa1"));
        sent(&rx);
        start(&mut model);
        model.cancel_clone();
        model.cancel_clone();
        let asked = sent(&rx);
        assert_eq!(asked.len(), 2, "solo se pide una vez");
        assert!(matches!(asked[1].command, Command::CancelClone { .. }));
        reply(&mut model, asked[1].id, Ok(Reply::Done));
        reply(&mut model, asked[0].id, Err("clonación cancelada".into()));
        assert_eq!((&model.creating, model.cloning.is_none()), (&Create::Idle, true));

        start(&mut model);
        model.receive(Incoming::Status(Status::Offline("cerrado".into())));
        let Create::Failed(e) = &model.creating else { panic!("{:?}", model.creating) };
        assert!(e.contains("se perdió la conexión") && model.cloning.is_none());
    }
}
