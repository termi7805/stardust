use std::path::PathBuf;

use crate::spec::{
    Backend, Delivery, EdgeSpec, Engine, FixLoop, NodeId, NodeKind, NodeSpec, Role, WorkflowSpec,
};

/// Motores de un job, que pueden ser de herramientas distintas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Engines {
    /// Analizar, implementar y revisar.
    pub deep: Engine,
    /// Comprobar hallazgos y corregir fallos del gate.
    pub standard: Engine,
}

impl Engines {
    pub fn recommended() -> Self {
        Self {
            deep: Engine::new(Backend::Claude, Some("opus")),
            standard: Engine::new(Backend::Claude, Some("sonnet")),
        }
    }

    pub fn all(engine: Engine) -> Self {
        Self { deep: engine.clone(), standard: engine }
    }
}

/// Una tarea, de principio a fin.
#[derive(Clone, Debug)]
pub struct Job {
    pub name: String,
    pub repo: PathBuf,
    pub base_branch: String,
    pub task: String,
    /// Prepara el worktree, por ejemplo `pnpm install`. Vacío: no hay preflight.
    pub setup: String,
    /// La comprobación que decide si el trabajo vale, por ejemplo `pnpm check`.
    pub check: String,
    pub engines: Engines,
    pub delivery: Delivery,
}

const MAX_GATE_FIXES: u8 = 3;

impl Job {
    /// Contexto → Preflight → Implementar → Gate → Revisión → Ajustes → Gate final → Aprobación.
    pub fn spec(self) -> WorkflowSpec {
        let task = self.task.trim();
        let agent = |prompt: String, engine: &Engine, may_ask| NodeKind::Agent {
            prompt,
            engine: engine.clone(),
            may_ask,
        };
        let check = || NodeKind::Command {
            run: self.check.clone(),
            fix: Some(FixLoop {
                max_attempts: MAX_GATE_FIXES,
                engine: self.engines.standard.clone(),
            }),
        };
        let deep = &self.engines.deep;
        let mut steps = vec![(
            "contexto",
            "Contexto",
            Role::Planner,
            agent(
                format!(
                    "Lee la tarea y el código al que afecta, sin modificar nada. Responde con:\n\
                     1. Criterios de aceptación comprobables, sacados de la tarea; no inventes \
                     ninguno.\n\
                     2. Supuestos razonables donde la tarea no sea clara.\n\
                     3. Plan: qué cambiar y qué test demuestra cada criterio.\n\
                     4. Mapa del código: archivos y rangos de líneas que importan.\n\n\
                     Pregunta solo si falta una decisión que deba tomar una persona y que no tenga \
                     una respuesta por defecto razonable.\n\nTarea:\n{task}"
                ),
                deep,
                true,
            ),
        )];
        if !self.setup.trim().is_empty() {
            let run = self.setup.clone();
            let kind = NodeKind::Command { run, fix: None };
            steps.push(("preflight", "Preflight", Role::Schema, kind));
        }
        steps.extend([
            (
                "implementar",
                "Implementar",
                Role::Backend,
                agent(
                    format!(
                        "Implementa la tarea siguiendo el análisis recibido. Escribe primero el \
                         test de cada criterio y comprueba que falla por el motivo correcto. No \
                         relajes ni saltes tests, y no cambies nada que la tarea no pida: lo que \
                         encuentres fuera de alcance, cuéntalo en la respuesta. Termina con un \
                         resumen breve de qué cambia y por qué.\n\nTarea:\n{task}"
                    ),
                    deep,
                    false,
                ),
            ),
            ("gate", "Gate", Role::Verifier, check()),
            (
                "revision",
                "Revisión",
                Role::Verifier,
                agent(
                    format!(
                        "Revisa los cambios de esta rama frente a la tarea buscando lo que esté \
                         mal. No modifiques archivos: la comprobación ya pasó. Informa solo de lo \
                         que puedas señalar: un criterio sin cumplir, una entrada que lo rompe o un \
                         cambio que nadie pidió. Marca cada hallazgo como CRÍTICO o MEJORA, con \
                         archivo y línea. Si no hay ninguno, dilo.\n\nTarea:\n{task}"
                    ),
                    deep,
                    false,
                ),
            ),
            (
                "ajustes",
                "Ajustes",
                Role::Backend,
                agent(
                    format!(
                        "Has recibido una revisión de los cambios de esta rama. Intenta refutar \
                         cada hallazgo CRÍTICO leyendo el código. Corrige con un cambio mínimo solo \
                         los que confirmes, empezando por el test. Responde con tres listas: \
                         corregido, descartado con su motivo y en duda. No apliques las mejoras: \
                         enuméralas.\n\nTarea:\n{task}"
                    ),
                    &self.engines.standard,
                    false,
                ),
            ),
            ("gate-final", "Gate final", Role::Verifier, check()),
            ("aprobacion", "Aprobación", Role::Gate, NodeKind::Gate),
        ]);

        let id = |s: &str| NodeId::try_from(s).expect("id constante");
        let edges = steps
            .windows(2)
            .map(|w| EdgeSpec { from: id(w[0].0), to: id(w[1].0), label: String::new() })
            .collect();
        let nodes = steps
            .into_iter()
            .map(|(key, name, role, kind)| NodeSpec { id: id(key), name: name.into(), role, kind })
            .collect();
        WorkflowSpec {
            name: self.name,
            repo: self.repo,
            base_branch: self.base_branch,
            delivery: self.delivery,
            nodes,
            edges,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(setup: &str) -> Job {
        Job {
            name: "Tarea".into(),
            repo: "/repo".into(),
            base_branch: "main".into(),
            task: "haz algo".into(),
            setup: setup.into(),
            check: "pnpm check".into(),
            engines: Engines::recommended(),
            delivery: Delivery::PullRequest,
        }
    }

    #[test]
    fn job_is_valid_and_linear() {
        for (setup, nodes) in [("pnpm install", 8), ("", 7)] {
            let spec = job(setup).spec();
            assert_eq!(spec.validate(), Ok(()));
            assert_eq!((spec.nodes.len(), spec.edges.len()), (nodes, nodes - 1));
            assert_eq!(spec.nodes.last().unwrap().kind, NodeKind::Gate);
        }
    }
}
