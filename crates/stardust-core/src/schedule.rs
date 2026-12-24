use crate::{
    spec::{NodeId, NodeKind},
    workflow::{NodeStatus, Workflow, WorkflowId},
};

#[derive(Clone, Copy, Debug)]
pub struct Capacity {
    pub max_running: usize,
    pub available_mb: u64,
    /// Memoria que siempre debe quedar libre para el resto del equipo.
    pub reserve_mb: u64,
    /// Estimación por nodo recién lanzado, que aún no se refleja en `available_mb`.
    pub per_node_mb: u64,
}

/// Nodos que se pueden lanzar ahora, por antigüedad de workflow. Los gates no consumen hueco
/// ni memoria de agente.
pub fn ready_nodes<'a>(
    workflows: impl IntoIterator<Item = &'a Workflow> + Clone,
    capacity: Capacity,
) -> Vec<(WorkflowId, NodeId)> {
    let is_gate = |kind: &NodeKind| *kind == NodeKind::Gate;
    let running = workflows
        .clone()
        .into_iter()
        .flat_map(|w| &w.nodes)
        .filter(|n| n.status == NodeStatus::Running && !is_gate(&n.spec.kind))
        .count();
    let by_memory =
        capacity.available_mb.saturating_sub(capacity.reserve_mb) / capacity.per_node_mb.max(1);
    let mut slots = capacity.max_running.saturating_sub(running).min(by_memory as usize);

    let mut workflows: Vec<_> = workflows.into_iter().collect();
    workflows.sort_by_key(|w| w.id);
    let mut ready = vec![];
    for wf in workflows {
        for node in wf.nodes.iter().filter(|n| wf.is_ready(&n.spec.id)) {
            if !is_gate(&node.spec.kind) {
                if slots == 0 {
                    continue;
                }
                slots -= 1;
            }
            ready.push((wf.id, node.spec.id.clone()));
        }
    }
    ready
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::WorkflowSpec;

    fn workflows(n: u32) -> Vec<Workflow> {
        (1..=n)
            .map(|i| {
                let spec = WorkflowSpec::standard("Demo", "/r".into(), "main", "x", "true");
                Workflow::new(WorkflowId(i), spec, 0).unwrap()
            })
            .collect()
    }

    const ROOMY: Capacity =
        Capacity { max_running: 8, available_mb: 32_000, reserve_mb: 1000, per_node_mb: 700 };

    #[test]
    fn respects_slots_and_counts_running() {
        let mut wfs = workflows(4);
        wfs[0].start(&"plan".try_into().unwrap(), 0).unwrap();
        let ready = ready_nodes(&wfs, Capacity { max_running: 3, ..ROOMY });
        let ids: Vec<_> = ready.iter().map(|(w, _)| w.0).collect();
        assert_eq!(ids, [2, 3]);
    }

    #[test]
    fn low_memory_limits_launches() {
        let wfs = workflows(4);
        let ready = |available_mb| ready_nodes(&wfs, Capacity { available_mb, ..ROOMY }).len();
        assert_eq!(ready(900), 0);
        assert_eq!(ready(2500), 2);
        assert_eq!(ready(32_000), 4);
    }
}
