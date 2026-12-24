//! Las herramientas de agente admitidas. Contrato inicial.

use stardust_core::{Backend, protocol::BackendInfo};

/// Comprueba qué herramientas están instaladas y con sesión, sin gastar cuota.
pub async fn available() -> Vec<BackendInfo> {
    let problem = |b| (b != Backend::Claude).then(|| "aún no está disponible".to_owned());
    Backend::ALL.map(|backend| BackendInfo { backend, problem: problem(backend) }).into()
}
