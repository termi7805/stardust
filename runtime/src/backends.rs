use std::time::Duration;

use stardust_core::{Backend, Problem, protocol::BackendInfo};
use tokio::{task::spawn_blocking, time::timeout};

use crate::{Tools, accounts, engines, problem::failure};

pub async fn available() -> Vec<BackendInfo> {
    match Tools::detect() {
        Ok(tools) => available_with(&tools).await,
        Err(error) => {
            let problem = Some(failure(error));
            Backend::ALL
                .map(|backend| BackendInfo {
                    backend,
                    problem: problem.clone(),
                    session_problem: problem.clone(),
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
            [engines::check, engines::check_session]
                .map(|check| check(&tools, backend).err().map(failure))
        }
    });
    let late = || Some(Problem::CheckTimedOut.into());
    let [mut problem, mut session_problem] = match timeout(Duration::from_secs(2), check).await {
        Ok(Ok(problems)) => problems,
        _ => [late(), late()],
    };
    if problem.is_none()
        && let Some(expired) = accounts::expired(tools, backend).await
    {
        problem = Some(expired.into());
        session_problem = problem.clone();
    }
    BackendInfo { backend, problem, session_problem }
}
