use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde::Deserialize;
use stardust_core::{
    Backend,
    watch::{Heard, MAX_LINE_BYTES, MAX_TEXT_BYTES, Moment, Origin, Process, socket_path},
};
use stardust_system::{lineage::Ancestor, link};

use crate::{engine::now_ms, text::clip};

mod antigravity;
mod claude;
mod codex;
mod opencode;
mod origin;

const LIMIT: Duration = Duration::from_millis(700);
const WRITE_LIMIT: Duration = Duration::from_millis(200);
const MAX_INPUT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_HEAD_BYTES: u64 = 4096;

struct Told {
    session: String,
    folder: PathBuf,
    model: Option<String>,
    name: Option<String>,
    moment: Moment,
}

struct Run {
    line: Vec<Ancestor>,
    headless: bool,
    service: bool,
}

struct Seen {
    process: Process,
    origin: Option<Origin>,
    headless: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Chosen {
    watch_texts: bool,
}

pub fn hook(agent: Option<&str>) {
    std::panic::set_hook(Box::new(|_| {}));
    let named = |name| Backend::ALL.into_iter().find(|backend| backend.program() == name);
    let Some(backend) = agent.map_or(Some(Backend::Claude), named) else { return };
    let (done, over) = mpsc::channel::<()>();
    let work = move || {
        let _ = tell(backend);
        drop(done);
    };
    if thread::Builder::new().spawn(work).is_ok() {
        let _ = over.recv_timeout(LIMIT);
    }
}

fn tell(backend: Backend) -> Option<()> {
    let mut at = now_ms();
    let mut input = vec![];
    io::stdin().lock().take(MAX_INPUT_BYTES).read_to_end(&mut input).ok()?;
    let (told, seen) = match backend {
        Backend::Claude => with(claude::told(&input, texts())?, &claude::run()?, backend)?,
        Backend::Codex => with(codex::told(&input, texts())?, &codex::run(&input)?, backend)?,
        Backend::Antigravity => {
            let run = antigravity::run()?;
            with(antigravity::told(&input, texts(), run.headless)?, &run, backend)?
        }
        Backend::Opencode => {
            let said = opencode::read(&input)?;
            at = said.at;
            let seen = opencode::seen(&said)?;
            (opencode::told(said, texts(), seen.headless)?, seen)
        }
    };
    drop(input);
    let heard = Heard {
        at,
        backend,
        origin: seen.origin,
        session: told.session,
        process: seen.process,
        headless: seen.headless,
        branch: branch(&told.folder),
        folder: told.folder,
        model: told.model,
        agent: told.name,
        moment: told.moment,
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

fn with(told: Told, run: &Run, backend: Backend) -> Option<(Told, Seen)> {
    let origin = match run.service {
        true => origin::service(&run.line, &told.session)?,
        false => origin::origin(&run.line, backend, run.headless)?,
    };
    let process = run.line.first()?.process.clone();
    Some((told, Seen { process, origin: Some(origin), headless: run.headless }))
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

fn text(text: Option<String>, wanted: bool) -> Option<String> {
    text.filter(|_| wanted).map(|text| clip(&text, MAX_TEXT_BYTES))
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
    use super::*;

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
