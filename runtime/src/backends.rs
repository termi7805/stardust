use std::time::Duration;

use stardust_core::{Backend, ModeSupport, PermissionMode, Problem, protocol::BackendInfo};
use tokio::{task::spawn_blocking, time::timeout};

use crate::{Tools, accounts, engines, problem::failure};

pub async fn available() -> Vec<BackendInfo> {
    match Tools::detect() {
        Ok(tools) => available_with(&tools).await,
        Err(error) => {
            let problem = Some(failure(error));
            let modes = |err: &stardust_core::Failure| {
                PermissionMode::ALL
                    .into_iter()
                    .map(|mode| ModeSupport::unsupported(mode, err.clone()))
                    .collect()
            };
            Backend::ALL
                .map(|backend| BackendInfo {
                    backend,
                    problem: problem.clone(),
                    session_problem: problem.clone(),
                    modes: problem.as_ref().map_or_else(Vec::new, modes),
                    shared_session: false,
                })
                .into()
        }
    }
}

pub async fn available_with(tools: &Tools) -> Vec<BackendInfo> {
    let [a, b, c, d] = Backend::ALL.map(|backend| state(tools, backend));
    let (a, b, c, d) = tokio::join!(a, b, c, d);
    vec![a, b, c, d]
}

async fn state(tools: &Tools, backend: Backend) -> BackendInfo {
    let check = spawn_blocking({
        let tools = tools.clone();
        move || {
            let problems = [engines::check, engines::check_session]
                .map(|check| check(&tools, backend).err().map(failure));
            let modes = engines::mode_support(&tools, backend);
            (problems, modes)
        }
    });
    let late = || Some(Problem::CheckTimedOut.into());
    let ([mut problem, mut session_problem], modes) =
        match timeout(Duration::from_secs(2), check).await {
            Ok(Ok(result)) => result,
            _ => ([late(), late()], vec![]),
        };
    if problem.is_none()
        && let Some(expired) = accounts::expired(tools, backend).await
    {
        problem = Some(expired.into());
        session_problem = problem.clone();
    }
    let shared_session = problem.is_none() && accounts::shared(tools, backend);
    BackendInfo { backend, problem, session_problem, modes, shared_session }
}
