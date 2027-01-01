use std::path::{Path, PathBuf};

use serde::Deserialize;
use stardust_core::{
    Backend,
    watch::{Moment, Origin, Process},
};
use stardust_system::{
    files,
    lineage::{self, Ancestor},
};

use super::{Seen, Told, origin, text};

const PRINTS: &str = "run";
const USUAL_AGENT: &str = "build";
const VALUES: [&str; 13] = [
    "--session",
    "-s",
    "--model",
    "-m",
    "--agent",
    "--format",
    "--file",
    "-f",
    "--title",
    "--server",
    "--log-level",
    "--prompt",
    "-p",
];
const OTHERS: [&str; 19] = [
    "serve",
    "web",
    "acp",
    "service",
    "api",
    "debug",
    "auth",
    "mcp",
    "plugin",
    "models",
    "stats",
    "session",
    "reload",
    "machine",
    "pair",
    "upgrade",
    "update",
    "uninstall",
    "daemon",
];

#[derive(Deserialize)]
pub struct Said {
    pub at: u64,
    event: String,
    session: String,
    folder: PathBuf,
    server: u32,
    shared: bool,
    #[serde(default)]
    asked: bool,
    typed: Option<bool>,
    prompt: Option<String>,
    child: Option<String>,
    agent: Option<String>,
    name: Option<String>,
    answer: Option<String>,
    error: Option<String>,
    #[serde(default)]
    busy: bool,
}

#[derive(Debug, PartialEq)]
enum Work {
    Run(String),
    Terminal,
    Other,
    Unknown,
}

struct Client {
    line: Vec<Ancestor>,
    folder: Option<PathBuf>,
}

pub fn read(input: &[u8]) -> Option<Said> {
    serde_json::from_slice(input).ok()
}

pub fn told(said: Said, texts: bool, headless: bool) -> Option<Told> {
    let (inside, kind) = (said.child.is_some(), said.agent.clone().unwrap_or_default());
    let id = said.child.unwrap_or_default();
    let mut model = None;
    let moment = match said.event.as_str() {
        "started" if inside => Moment::SubagentStarted { id, kind },
        "succeeded" | "failed" | "interrupted" if inside => Moment::SubagentEnded { id, kind },
        "started" => Moment::Asked { text: text(said.prompt, texts) },
        "step" if inside => return None,
        "step" => {
            model = said.name;
            Moment::Resumed
        }
        "tool" => Moment::Tool { name: said.name? },
        "asks" if headless => return None,
        "asks" => Moment::Waits,
        "answered" => Moment::Resumed,
        "succeeded" => Moment::Answered { text: text(said.answer, texts), busy: said.busy },
        "failed" => Moment::Failed { error: reason(&said.error.unwrap_or_default()) },
        "interrupted" => Moment::Interrupted,
        _ => return None,
    };
    Some(Told {
        session: said.session,
        folder: said.folder,
        model,
        name: said.agent.filter(|name| !inside && name != USUAL_AGENT),
        moment,
    })
}

pub fn seen(said: &Said) -> Option<Seen> {
    let line = lineage::ancestry(said.server);
    let process = line.first()?.process.clone();
    let unknown = Seen { process, origin: None, headless: false };
    if !said.asked {
        return Some(unknown);
    }
    if !said.shared {
        return alone(&line, said.typed).unwrap_or(Some(unknown));
    }
    if said.child.is_some() || !matches!(said.event.as_str(), "started" | "step") {
        return Some(unknown);
    }
    let ours =
        |one: &Ancestor| one.process.pid != said.server && origin::named(one, Backend::Opencode);
    let lines: Vec<_> =
        lineage::named(ours).into_iter().filter(|line| work(&line[0]) != Work::Other).collect();
    let pids: Vec<_> = lines.iter().map(|line| line[0].process.pid).collect();
    let folders = lineage::folders(&pids);
    let clients: Vec<_> =
        lines.into_iter().zip(folders).map(|(line, folder)| Client { line, folder }).collect();
    match clients.is_empty() {
        true => Some(unknown),
        false => shared(said, &clients, unknown),
    }
}

fn alone(line: &[Ancestor], typed: Option<bool>) -> Result<Option<Seen>, ()> {
    let [server, above @ ..] = line else { return Err(()) };
    let client = above.first().filter(|client| origin::named(client, Backend::Opencode));
    let headless = match work(client.ok_or(())?) {
        Work::Run(_) => true,
        Work::Unknown => typed == Some(false),
        _ => false,
    };
    let origin = origin::origin(above, Backend::Opencode, headless);
    let own = |origin| Seen { process: server.process.clone(), origin: Some(origin), headless };
    Ok(origin.map(own))
}

fn shared(said: &Said, clients: &[Client], unknown: Seen) -> Option<Seen> {
    let found = asked(said, clients);
    let Some(last) = found.iter().max_by_key(|client| client.line[0].process.pid) else {
        return Some(unknown);
    };
    let headless = match work(&last.line[0]) {
        Work::Run(_) => true,
        Work::Unknown => said.typed == Some(false),
        _ => false,
    };
    if !headless {
        let origin = origin::origin(&last.line, Backend::Opencode, false)?;
        let process = last.line[0].process.clone();
        return Some(Seen { process, origin: Some(origin), headless });
    }
    let origins: Vec<_> =
        found.iter().map(|client| origin::origin(&client.line, Backend::Opencode, true)).collect();
    let origin = match origins.iter().all(|origin| *origin == origins[0]) {
        true => origins.into_iter().next()??,
        false if origins.contains(&None) => return None,
        false => {
            let process = Process { born: said.session.clone(), ..unknown.process.clone() };
            Origin { program: None, process }
        }
    };
    Some(Seen { process: unknown.process, origin: Some(origin), headless })
}

fn asked<'a>(said: &Said, clients: &'a [Client]) -> Vec<&'a Client> {
    let prompt = words(said.prompt.as_deref().unwrap_or_default());
    let here =
        |client: &&Client| client.folder.as_ref().is_none_or(|folder| same(folder, &said.folder));
    let runs = |fits: &dyn Fn(&str) -> bool| -> Vec<&Client> {
        let fit = |client: &&Client| match work(&client.line[0]) {
            Work::Run(message) => fits(&message),
            _ => false,
        };
        clients.iter().filter(fit).collect()
    };
    if said.typed == Some(true) {
        let terminal =
            |client: &&Client| matches!(work(&client.line[0]), Work::Terminal | Work::Unknown);
        return clients.iter().filter(terminal).filter(here).collect();
    }
    let close = |found: Vec<&'a Client>| {
        let near: Vec<_> = found.iter().copied().filter(here).collect();
        if near.is_empty() { found } else { near }
    };
    let whole = close(runs(&|message| !prompt.is_empty() && message == prompt));
    if !whole.is_empty() {
        return whole;
    }
    let start =
        |message: &str| prompt.strip_prefix(message).is_some_and(|rest| rest.starts_with(' '));
    let start = close(runs(&|message| !message.is_empty() && start(message)));
    if !start.is_empty() {
        return start;
    }
    let silent: Vec<_> = runs(&|message| message.is_empty()).into_iter().filter(here).collect();
    let unread = |client: &&Client| work(&client.line[0]) == Work::Unknown;
    if silent.is_empty() { clients.iter().filter(unread).filter(here).collect() } else { silent }
}

fn work(client: &Ancestor) -> Work {
    let Some(args) = &client.args else { return Work::Unknown };
    let mut words = vec![];
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next() {
        if VALUES.contains(&arg.as_str()) {
            args.next();
        } else if arg == "--" {
            words.extend(args.by_ref());
        } else if !arg.starts_with('-') || arg == "-" {
            words.push(arg);
        }
    }
    match words.split_first() {
        Some((first, message)) if *first == PRINTS => {
            let message: Vec<_> = message.iter().map(|word| word.as_str()).collect();
            Work::Run(self::words(&message.join(" ")))
        }
        Some((first, _)) if OTHERS.contains(&first.as_str()) => Work::Other,
        _ => Work::Terminal,
    }
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn same(one: &Path, other: &Path) -> bool {
    one == other || files::real(one).is_ok_and(|one| files::real(other).is_ok_and(|o| o == one))
}

fn reason(error: &str) -> String {
    let known = match error.strip_prefix("provider.").unwrap_or(error) {
        "rate-limit"
        | "quota"
        | "go-limit"
        | "free-limit"
        | "chatgpt-limit"
        | "chatgpt-workspace-limit" => "rate_limit",
        "auth" => "authentication_failed",
        "budget-limit" | "model-budget-limit" => "billing_error",
        "internal" => "server_error",
        "error" | "invalid-request" | "no-route" | "timeout" | "transport" => "request_failed",
        other => return other.replace(['-', '.'], "_"),
    };
    known.to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn said(event: &str, more: Value) -> Said {
        let mut said = json!({
            "event": event, "at": 7, "session": "ses_1", "folder": "/work", "server": 1,
            "shared": true, "asked": true, "typed": false, "prompt": "fix the cart", "busy": false,
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        read(&serde_json::to_vec(&said).unwrap()).unwrap()
    }

    fn moment(event: &str, more: Value, texts: bool, headless: bool) -> Option<Moment> {
        told(said(event, more), texts, headless).map(|told| told.moment)
    }

    #[test]
    fn texts_are_dropped_unless_they_are_wanted() {
        let secret = json!({ "prompt": "SECRETO", "answer": "SECRETO" });
        for event in ["started", "step", "succeeded"] {
            let told = moment(event, secret.clone(), false, true).unwrap();
            assert!(!format!("{told:?}").contains("SECRETO"), "{event}");
        }
        let text = Some("SECRETO".to_owned());
        let asked = moment("started", secret.clone(), true, true);
        assert_eq!(asked, Some(Moment::Asked { text: text.clone() }));
        let answered = moment("succeeded", secret, true, true);
        assert_eq!(answered, Some(Moment::Answered { text, busy: false }));
    }

    #[test]
    fn each_event_says_what_the_run_is_doing() {
        let step = told(said("step", json!({ "name": "m1", "agent": "build" })), false, true);
        let step = step.unwrap();
        assert_eq!((step.moment, step.model.as_deref()), (Moment::Resumed, Some("m1")));
        assert_eq!(step.name, None, "el agente de siempre no se nombra");
        let named = told(said("started", json!({ "agent": "review" })), false, true).unwrap();
        assert_eq!(named.name.as_deref(), Some("review"));
        let tool = moment("tool", json!({ "name": "shell" }), false, true);
        assert_eq!(tool, Some(Moment::Tool { name: "shell".into() }));
        assert_eq!(moment("asks", json!({}), false, false), Some(Moment::Waits));
        assert_eq!(moment("asks", json!({}), false, true), None, "nadie puede contestar");
        assert_eq!(moment("answered", json!({}), false, false), Some(Moment::Resumed));
        assert_eq!(moment("interrupted", json!({}), false, true), Some(Moment::Interrupted));
        assert_eq!(moment("other", json!({}), false, true), None);
        for (error, reason) in [
            ("provider.auth", "authentication_failed"),
            ("provider.rate-limit", "rate_limit"),
            ("provider.internal", "server_error"),
            ("provider.content-filter", "content_filter"),
            ("", ""),
        ] {
            let failed = moment("failed", json!({ "error": error }), false, true);
            assert_eq!(failed, Some(Moment::Failed { error: reason.into() }));
        }
    }

    #[test]
    fn a_session_inside_another_is_a_subagent() {
        let child = json!({ "child": "ses_2", "agent": "explore", "name": "m1" });
        let (id, kind) = ("ses_2".to_owned(), "explore".to_owned());
        let started = told(said("started", child.clone()), true, true).unwrap();
        assert_eq!((started.name, started.session.as_str()), (None, "ses_1"));
        let moment = |event| moment(event, child.clone(), true, true);
        assert_eq!(started.moment, Moment::SubagentStarted { id: id.clone(), kind: kind.clone() });
        for event in ["succeeded", "failed", "interrupted"] {
            let ended = Moment::SubagentEnded { id: id.clone(), kind: kind.clone() };
            assert_eq!(moment(event), Some(ended));
        }
        assert_eq!(moment("step"), None);
    }

    fn one(pid: u32, args: &[&str]) -> Ancestor {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let name = args[0].clone();
        Ancestor { process: Process { pid, born: "1".into() }, parent: 1, name, args: Some(args) }
    }

    #[test]
    fn what_a_client_does_is_read_from_its_arguments() {
        let work = |args: &[&str]| work(&one(1, &[&["opencode"], args].concat()));
        let run = |message: &str| Work::Run(message.into());
        assert_eq!(work(&["run", "fix", "the  cart"]), run("fix the cart"));
        assert_eq!(
            work(&["--log-level", "debug", "run", "-m", "a/b", "fix", "--auto"]),
            run("fix")
        );
        assert_eq!(work(&["run", "--title", "x", "--", "--fix"]), run("--fix"));
        assert_eq!(work(&["run"]), run(""));
        for args in [&[][..], &["mini"], &["/work"], &["--prompt", "run"], &["-c"]] {
            assert_eq!(work(args), Work::Terminal, "{args:?}");
        }
        assert_eq!(work(&["serve", "--service"]), Work::Other);
        assert_eq!(super::work(&Ancestor { args: None, ..one(1, &["x"]) }), Work::Unknown);
    }

    fn client(pid: u32, args: &[&str], folder: &str, program: &str) -> Client {
        let own = one(pid, &[&["opencode"], args].concat());
        let line = vec![own, one(pid + 1000, &["sh", program]), one(1, &["systemd"])];
        Client { line, folder: Some(folder.into()) }
    }

    fn chosen(more: Value, clients: &[Client]) -> Vec<u32> {
        let found = asked(&said("started", more), clients);
        found.iter().map(|client| client.line[0].process.pid).collect()
    }

    #[test]
    fn a_shared_session_is_of_whoever_asked_it() {
        let clients = [
            client(10, &["run", "fix the cart"], "/work", "a.sh"),
            client(11, &["run", "fix the cart"], "/else", "b.sh"),
            client(12, &["run", "fix"], "/work", "c.sh"),
            client(13, &["run"], "/work", "d.sh"),
            client(14, &[], "/work", "e.sh"),
            client(15, &[], "/else", "f.sh"),
        ];
        let prompt = |text: &str| json!({ "prompt": text });
        assert_eq!(chosen(prompt("fix the\ncart"), &clients), [10]);
        assert_eq!(chosen(prompt("fix the door"), &clients), [12]);
        assert_eq!(chosen(prompt("from a file"), &clients), [13]);
        assert_eq!(chosen(json!({ "typed": true }), &clients), [14]);
        assert_eq!(chosen(prompt("fix the cart"), &clients[1..2]), [11], "en otro árbol");
        assert_eq!(chosen(prompt("other"), &clients[4..]), [0; 0], "no lo escribió nadie ahí");
        assert_eq!(chosen(prompt("other"), &clients[..3]), [0; 0], "no se adivina");
        let mut unread = client(16, &["run"], "/work", "/d.sh");
        unread.line[0].args = None;
        assert_eq!(chosen(prompt("other"), &[unread]), [16], "no se leen los argumentos");
        assert_eq!(chosen(prompt("other"), &clients[5..]), [0; 0]);
    }

    #[test]
    fn a_program_is_only_named_when_there_is_no_doubt() {
        let process = Process { pid: 5, born: "1".into() };
        let ask = |typed: bool, clients: &[Client]| {
            let unknown = Seen { process: process.clone(), origin: None, headless: false };
            shared(&said("started", json!({ "typed": typed })), clients, unknown)
        };
        let see = |clients: &[Client]| ask(false, clients);
        let run = |pid, program| client(pid, &["run", "fix the cart"], "/work", program);
        let same = |pid, launcher: u32| {
            let mut one = run(pid, "a.sh");
            one.line[1].process.pid = launcher;
            one
        };
        let seen = see(&[same(10, 50), same(11, 50)]).unwrap();
        let origin = seen.origin.unwrap();
        assert_eq!((origin.program.as_deref(), origin.process.pid), (Some("a.sh"), 50));
        assert!(seen.headless && seen.process == process);
        let doubt = see(&[run(10, "a.sh"), run(11, "b.sh")]).unwrap().origin.unwrap();
        assert_eq!((doubt.program, doubt.process.born.as_str()), (None, "ses_1"));
        let ours = client(12, &["run", "fix the cart"], "/work", "x");
        let ours = Client { line: vec![ours.line[0].clone(), one(3, &["stardustd"])], ..ours };
        assert!(see(&[ours]).is_none(), "lo de Stardust ya se ve");
        assert!(see(&[client(9, &[], "/else", "x")]).unwrap().origin.is_none());
        assert!(see(&[client(14, &[], "/work", "x")]).unwrap().origin.is_none());
        let terminal = ask(true, &[client(14, &[], "/work", "x")]).unwrap();
        assert_eq!((terminal.process.pid, terminal.headless), (14, false));
    }

    #[test]
    fn a_private_server_is_of_the_client_above_it() {
        let server = one(5, &["opencode", "serve", "--stdio"]);
        let line = |args: &[&str]| {
            vec![server.clone(), one(6, args), one(7, &["sh", "a.sh"]), one(1, &["systemd"])]
        };
        let seen = alone(&line(&["opencode", "run", "x"]), None).unwrap().unwrap();
        assert_eq!((seen.process.pid, seen.headless), (5, true));
        assert_eq!(seen.origin.unwrap().program.as_deref(), Some("a.sh"));
        let ours = [server.clone(), one(6, &["opencode", "run"]), one(7, &["stardustd"])];
        assert!(alone(&ours, None).unwrap().is_none());
        let alone = alone(&[server.clone(), one(1, &["systemd"])], None);
        assert!(alone.is_err(), "su cliente ya no está");
    }
}
