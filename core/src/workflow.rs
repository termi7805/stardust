use serde::{Deserialize, Serialize};

use crate::spec::{Backend, EdgeSpec, Engine, FixLoop, NodeId, NodeKind, NodeSpec, Role};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Engines {
    pub deep: Engine,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowOrigin {
    Builtin,
    #[default]
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub name: String,
    #[serde(default)]
    pub origin: WorkflowOrigin,
    pub nodes: Vec<NodeSpec>,
    pub edges: Vec<EdgeSpec>,
}

const TASK: &str = "{tarea}";
const MAX_GATE_FIXES: u8 = 3;

impl Workflow {
    pub fn standard(setup: &str, check: &str, engines: &Engines) -> Self {
        let agent = |prompt: &str, engine: &Engine, may_ask| NodeKind::Agent {
            prompt: prompt.into(),
            engine: engine.clone(),
            may_ask,
        };
        let verify = || NodeKind::Command {
            run: check.into(),
            fix: Some(FixLoop { max_attempts: MAX_GATE_FIXES, engine: engines.standard.clone() }),
        };
        let deep = &engines.deep;
        let mut steps = vec![(
            "contexto",
            "Contexto",
            Role::Planner,
            agent(
                "Lee la tarea y el código al que afecta, sin modificar nada. Responde con:\n\
                     1. Criterios de aceptación comprobables, sacados de la tarea; no inventes \
                     ninguno.\n\
                     2. Supuestos razonables donde la tarea no sea clara.\n\
                     3. Plan: qué cambiar y qué test demuestra cada criterio.\n\
                     4. Mapa del código: archivos y rangos de líneas que importan.\n\n\
                     Pregunta solo si falta una decisión que deba tomar una persona y que no tenga \
                     una respuesta por defecto razonable.\n\nTarea:\n{tarea}",
                deep,
                true,
            ),
        )];
        if !setup.trim().is_empty() {
            let run = setup.into();
            let kind = NodeKind::Command { run, fix: None };
            steps.push(("preflight", "Preflight", Role::Schema, kind));
        }
        steps.extend([
            (
                "implementar",
                "Implementar",
                Role::Backend,
                agent(
"Implementa la tarea siguiendo el análisis recibido. Escribe primero el \
                         test de cada criterio y comprueba que falla por el motivo correcto. No \
                         relajes ni saltes tests, y no cambies nada que la tarea no pida: lo que \
                         encuentres fuera de alcance, cuéntalo en la respuesta. Termina con un \
                         resumen breve de qué cambia y por qué.\n\nTarea:\n{tarea}",
                    deep,
                    false,
                ),
            ),
            ("gate", "Gate", Role::Verifier, verify()),
            (
                "revision",
                "Revisión",
                Role::Verifier,
                agent(
"Revisa los cambios de esta rama frente a la tarea buscando lo que esté \
                         mal. No modifiques archivos: la comprobación ya pasó. Informa solo de lo \
                         que puedas señalar: un criterio sin cumplir, una entrada que lo rompe o un \
                         cambio que nadie pidió. Marca cada hallazgo como CRÍTICO o MEJORA, con \
                         archivo y línea. Si no hay ninguno, dilo.\n\nTarea:\n{tarea}",
                    deep,
                    false,
                ),
            ),
            (
                "ajustes",
                "Ajustes",
                Role::Backend,
                agent(
"Has recibido una revisión de los cambios de esta rama. Intenta refutar \
                         cada hallazgo CRÍTICO leyendo el código. Corrige con un cambio mínimo solo \
                         los que confirmes, empezando por el test. Responde con tres listas: \
                         corregido, descartado con su motivo y en duda. No apliques las mejoras: \
                         enuméralas.\n\nTarea:\n{tarea}",
                    &engines.standard,
                    false,
                ),
            ),
            ("gate-final", "Gate final", Role::Verifier, verify()),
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
        Self { name: "Estándar".into(), origin: WorkflowOrigin::Builtin, nodes, edges }
    }

    pub fn for_task(self, task: &str) -> Self {
        let mut workflow = self;
        for node in &mut workflow.nodes {
            if let NodeKind::Agent { prompt, .. } = &mut node.kind {
                *prompt = prompt.replace(TASK, task.trim());
            }
        }
        workflow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_workflow_is_valid_and_linear() {
        for (setup, nodes) in [("pnpm install", 8), ("", 7)] {
            let workflow = Workflow::standard(setup, "pnpm check", &Engines::recommended());
            assert_eq!(workflow.validate(), Ok(()));
            assert_eq!((workflow.nodes.len(), workflow.edges.len()), (nodes, nodes - 1));
            assert_eq!(workflow.nodes.last().unwrap().kind, NodeKind::Gate);
        }
    }

    #[test]
    fn the_task_reaches_every_agent() {
        let workflow = Workflow::standard("", "true", &Engines::recommended());
        let agents = |w: &Workflow, text: &str| {
            let has = |n: &&NodeSpec| matches!(&n.kind, NodeKind::Agent { prompt, .. } if prompt.contains(text));
            w.nodes.iter().filter(has).count()
        };
        assert_eq!(agents(&workflow, TASK), 4);
        let job = workflow.for_task("  arregla {tarea} \n");
        assert_eq!(agents(&job, "arregla {tarea}"), 4);
    }
}
