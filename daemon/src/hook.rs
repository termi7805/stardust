use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde::{Deserialize, de::IgnoredAny};
use stardust_core::watch::{Heard, MAX_LINE_BYTES, MAX_TEXT_BYTES, Moment, socket_path};
use stardust_system::{lineage, link};

use crate::{engine::now_ms, text::clip};

mod origin;

const LIMIT: Duration = Duration::from_millis(700);
const WRITE_LIMIT: Duration = Duration::from_millis(200);
const MAX_INPUT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_HEAD_BYTES: u64 = 4096;

#[derive(Deserialize)]
struct Said {
    session_id: String,
    hook_event_name: String,
    cwd: PathBuf,
    model: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    tool_name: Option<String>,
    error: Option<String>,
    background_tasks: Option<Vec<IgnoredAny>>,
    prompt: Option<String>,
    last_assistant_message: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Chosen {
    watch_texts: bool,
}

pub fn hook() {
    std::panic::set_hook(Box::new(|_| {}));
    let (done, over) = mpsc::channel::<()>();
    let work = move || {
        let _ = tell();
        drop(done);
    };
    if thread::Builder::new().spawn(work).is_ok() {
        let _ = over.recv_timeout(LIMIT);
    }
}

fn tell() -> Option<()> {
    let at = now_ms();
    let mut input = vec![];
    io::stdin().lock().take(MAX_INPUT_BYTES).read_to_end(&mut input).ok()?;
    let said: Said = serde_json::from_slice(&input).ok()?;
    drop(input);
    let own = env::var("CLAUDE_PID").ok().and_then(|pid| pid.parse().ok());
    let line = origin::claude(own.unwrap_or_else(lineage::parent))?;
    let entry = env::var("CLAUDE_CODE_ENTRYPOINT").unwrap_or_default();
    let headless = entry.starts_with("sdk");
    let origin = origin::origin(&line, headless)?;
    let heard = Heard {
        at,
        session: said.session_id.clone(),
        process: line[0].process.clone(),
        origin,
        headless,
        branch: branch(&said.cwd),
        folder: said.cwd.clone(),
        model: said.model.clone().filter(|_| said.agent_id.is_none()),
        agent: said.agent_type.clone().filter(|_| said.agent_id.is_none()),
        moment: moment(said, texts())?,
    };
    let mut told = serde_json::to_vec(&heard).ok()?;
    told.push(b'\n');
    if told.len() > MAX_LINE_BYTES {
        return None;
    }
    let mut stream = link::connect(&socket_path(&runtime()?)).ok()?;
    stream.set_write_timeout(Some(WRITE_LIMIT)).ok()?;
    stream.write_all(&told).ok()
}

fn runtime() -> Option<PathBuf> {
    let known = stardust_system::runtime().ok();
    #[cfg(target_os = "linux")]
    let known = known.or_else(|| {
        let user = std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").ok()?);
        Some(PathBuf::from(format!("/run/user/{user}")))
    });
    known
}

fn texts() -> bool {
    let read = || {
        let path = stardust_system::state().ok()?.join("app.json");
        serde_json::from_slice::<Chosen>(&fs::read(path).ok()?).ok()
    };
    read().unwrap_or_default().watch_texts
}

fn moment(said: Said, texts: bool) -> Option<Moment> {
    let text = |text: Option<String>| text.filter(|_| texts).map(|t| clip(&t, MAX_TEXT_BYTES));
    let (id, kind) = (said.agent_id, said.agent_type.unwrap_or_default());
    Some(match said.hook_event_name.as_str() {
        "SessionStart" => Moment::Started,
        "UserPromptSubmit" => Moment::Asked { text: text(said.prompt) },
        "PreToolUse" => Moment::Tool { name: said.tool_name? },
        "SubagentStart" => Moment::SubagentStarted { id: id?, kind },
        "SubagentStop" => Moment::SubagentEnded { id: id?, kind },
        "Notification" => Moment::Waits,
        "Stop" => Moment::Answered {
            text: text(said.last_assistant_message),
            busy: said.background_tasks.is_some_and(|tasks| !tasks.is_empty()),
        },
        "StopFailure" => Moment::Failed { error: said.error.unwrap_or_default() },
        "SessionEnd" => Moment::Ended,
        _ => return None,
    })
}

fn branch(folder: &Path) -> Option<String> {
    let git = folder.ancestors().map(|folder| folder.join(".git")).find(|git| git.exists())?;
    let read = |path: &Path| {
        let mut text = String::new();
        fs::File::open(path).ok()?.take(MAX_HEAD_BYTES).read_to_string(&mut text).ok()?;
        Some(text)
    };
    let real = match git.is_dir() {
        true => git,
        false => git.parent()?.join(read(&git)?.strip_prefix("gitdir:")?.trim()),
    };
    Some(read(&real.join("HEAD"))?.strip_prefix("ref: refs/heads/")?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn said(event: &str, more: Value) -> Said {
        let mut said = json!({
            "session_id": "s", "hook_event_name": event, "cwd": "/r", "transcript_path": "/t",
            "prompt": "SECRETO", "last_assistant_message": "SECRETO",
            "tool_input": { "command": "SECRETO" }, "message": "SECRETO",
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(said).unwrap()
    }

    #[test]
    fn texts_are_left_out_unless_the_person_wants_them() {
        for event in ["SessionStart", "UserPromptSubmit", "Notification", "Stop", "SessionEnd"] {
            let told = moment(said(event, json!({})), false).unwrap();
            assert!(!serde_json::to_string(&told).unwrap().contains("SECRETO"), "{event}");
        }
        let tool = json!({ "tool_name": "Bash" });
        for texts in [false, true] {
            let told = moment(said("PreToolUse", tool.clone()), texts).unwrap();
            assert_eq!(told, Moment::Tool { name: "Bash".into() });
            let error = json!({ "error": "rate_limit", "error_details": "SECRETO" });
            let told = moment(said("StopFailure", error), texts).unwrap();
            assert_eq!(told, Moment::Failed { error: "rate_limit".into() });
        }
        let told = moment(said("UserPromptSubmit", json!({})), true).unwrap();
        assert_eq!(told, Moment::Asked { text: Some("SECRETO".into()) });
        assert_eq!(moment(said("Otro", json!({})), true), None);
    }

    #[test]
    fn an_answer_with_work_behind_is_not_the_end() {
        let busy = |tasks: Value| match moment(
            said("Stop", json!({ "background_tasks": tasks })),
            false,
        ) {
            Some(Moment::Answered { busy, .. }) => busy,
            other => panic!("{other:?}"),
        };
        assert!(busy(json!([{ "id": "a", "type": "subagent" }])));
        assert!(!busy(json!([])) && !busy(Value::Null));
    }

    #[test]
    fn the_branch_is_read_without_running_git() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, tree) = (dir.path().join("repo"), dir.path().join("tree"));
        let real = repo.join(".git/worktrees/tree");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(repo.join("src/a")).unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(real.join("HEAD"), "ref: refs/heads/feat/cart\n").unwrap();
        fs::write(tree.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
        assert_eq!(branch(&repo.join("src/a")).as_deref(), Some("main"));
        assert_eq!(branch(&tree).as_deref(), Some("feat/cart"));
        fs::write(repo.join(".git/HEAD"), "4f1c9a7be2d0\n").unwrap();
        assert_eq!(branch(&repo), None);
    }
}
