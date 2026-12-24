//! Qué herramientas de agente se pueden usar en este equipo.

use std::time::Duration;

use stardust_core::{Backend, protocol::BackendInfo};
use tokio::{task::spawn_blocking, time::timeout};

use crate::{Tools, engines};

/// Comprueba qué herramientas están instaladas y con sesión, sin ejecutarlas ni gastar cuota.
pub async fn available() -> Vec<BackendInfo> {
    match Tools::detect() {
        Ok(tools) => available_with(&tools).await,
        Err(error) => Backend::ALL
            .map(|backend| {
                let problem = Some(format!("{error:#}"));
                BackendInfo { backend, session_problem: problem.clone(), problem }
            })
            .into(),
    }
}

/// Como [`available`], con los programas indicados.
pub async fn available_with(tools: &Tools) -> Vec<BackendInfo> {
    let mut all = vec![];
    for backend in Backend::ALL {
        let tools = tools.clone();
        // Prepararla comprueba lo mismo que al ejecutarla. La carpeta personal puede estar en un
        // disco de red que no responde.
        let check = spawn_blocking(move || {
            [engines::check, engines::check_session]
                .map(|check| check(&tools, backend).err().map(|e| format!("{e:#}")))
        });
        let late = || Some("no se pudo comprobar a tiempo".to_owned());
        let [problem, session_problem] = match timeout(Duration::from_secs(2), check).await {
            Ok(Ok(problems)) => problems,
            _ => [late(), late()],
        };
        all.push(BackendInfo { backend, problem, session_problem });
    }
    all
}
