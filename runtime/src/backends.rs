use std::time::Duration;

use stardust_core::{Backend, Problem, protocol::BackendInfo};
use tokio::{task::spawn_blocking, time::timeout};

use crate::{Tools, engines, problem::failure};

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
    let mut all = vec![];
    for backend in Backend::ALL {
        let tools = tools.clone();
        let check = spawn_blocking(move || {
            [engines::check, engines::check_session]
                .map(|check| check(&tools, backend).err().map(failure))
        });
        let late = || Some(Problem::CheckTimedOut.into());
        let [problem, session_problem] = match timeout(Duration::from_secs(2), check).await {
            Ok(Ok(problems)) => problems,
            _ => [late(), late()],
        };
        all.push(BackendInfo { backend, problem, session_problem });
    }
    all
}
