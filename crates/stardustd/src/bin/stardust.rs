//! Cliente de terminal de `stardustd`.

use std::{
    io::{self, BufRead, ErrorKind, Write},
    path::PathBuf,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use stardust_core::{
    Event, Node, NodeId, NodeStatus, Workflow, WorkflowId, WorkflowSpec,
    protocol::{self, Command, Reply, Request, ServerMessage},
};
use stardustd::{
    own_uid, read_line,
    text::{visible, visible_line},
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};

const USAGE: &str = "\
Uso: stardust <orden>

  list                               workflows y sus nodos
  new <spec.json>                    crea un workflow desde un fichero
  run --repo R --base B --name N --task T --verify CMD [--model M]
                                     planificar → implementar → verificar → aprobar
  approve WF NODO [--yes]            revisa y aprueba (si es la salida, fusiona)
  reject WF NODO MOTIVO
  retry WF NODO
  cancel WF
  log WF NODO
  diff WF NODO
  events                             últimos eventos y los que vayan llegando
  pause | resume                     detiene o reanuda el lanzamiento de nodos
  shutdown                           apaga el daemon
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Into::into)
        .and_then(|rt| rt.block_on(run(&args.iter().map(String::as_str).collect::<Vec<_>>())));
    if let Err(e) = result {
        // `stardust log … | head` no es un error.
        if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == ErrorKind::BrokenPipe) {
            return;
        }
        eprintln!("stardust: {}", visible(&format!("{e:#}")));
        std::process::exit(1);
    }
}

async fn run(args: &[&str]) -> Result<()> {
    // Se interpreta antes de conectar: un error de uso no depende del daemon.
    let command = match args {
        [] | ["help" | "-h" | "--help"] => return print(USAGE),
        ["list"] => return list().await,
        ["events"] => return events().await,
        ["log", wf, node] => return log(workflow(wf)?, node_id(node)?).await,
        ["diff", wf, node] => return diff(workflow(wf)?, node_id(node)?).await,
        ["approve", wf, node] => return approve(workflow(wf)?, node_id(node)?, false).await,
        ["approve", wf, node, "--yes"] | ["approve", "--yes", wf, node] => {
            return approve(workflow(wf)?, node_id(node)?, true).await;
        }
        ["new", file] => {
            let json = std::fs::read(file).with_context(|| format!("no se puede leer {file}"))?;
            Command::Create { spec: serde_json::from_slice(&json).context("spec no válido")? }
        }
        ["run", flags @ ..] => Command::Create { spec: standard_spec(flags)? },
        ["reject", wf, node, reason] => Command::Reject {
            workflow: workflow(wf)?,
            node: node_id(node)?,
            reason: (*reason).into(),
        },
        ["retry", wf, node] => Command::Retry { workflow: workflow(wf)?, node: node_id(node)? },
        ["cancel", wf] => Command::Cancel { workflow: workflow(wf)? },
        ["pause"] => Command::SetRunning { running: false },
        ["resume"] => Command::SetRunning { running: true },
        ["shutdown"] => Command::Shutdown,
        _ => bail!("orden no válida\n\n{USAGE}"),
    };
    match Client::connect().await?.request(command).await? {
        Reply::Created { workflow } => print(&format!("{workflow}\n")),
        _ => print("hecho\n"),
    }
}

fn workflow(s: &str) -> Result<WorkflowId> {
    let digits = s.strip_prefix("WF-").unwrap_or(s);
    Ok(WorkflowId(digits.parse().with_context(|| format!("workflow no válido: {s}"))?))
}

fn node_id(s: &str) -> Result<NodeId> {
    Ok(NodeId::try_from(s)?)
}

fn standard_spec(flags: &[&str]) -> Result<WorkflowSpec> {
    let names = ["--repo", "--base", "--name", "--task", "--verify", "--model"];
    let mut values = [None; 6];
    for pair in flags.chunks(2) {
        let i = names.iter().position(|n| *n == pair[0]);
        let i = i.with_context(|| format!("opción desconocida: {}", pair[0]))?;
        values[i] = Some(*pair.get(1).with_context(|| format!("falta el valor de {}", pair[0]))?);
    }
    let get = |i: usize| values[i].with_context(|| format!("falta {}", names[i]));
    let repo = PathBuf::from(get(0)?).canonicalize().context("no se puede abrir --repo")?;
    let spec = WorkflowSpec::standard(get(2)?, repo, get(1)?, get(3)?, get(4)?);
    Ok(spec.with_model(values[5]))
}

/// Todo texto que venga del daemon debe pasar antes por `visible` o `visible_line`.
fn print(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())?;
    Ok(out.flush()?)
}

struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn connect() -> Result<Self> {
        let dir =
            std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR no está definido")?;
        let path = protocol::socket_path(dir.as_ref());
        let stream = UnixStream::connect(&path)
            .await
            .with_context(|| format!("no se puede conectar con stardustd en {}", path.display()))?;
        ensure!(stream.peer_cred()?.uid() == own_uid()?, "el socket pertenece a otro usuario");
        let (read, writer) = stream.into_split();
        let mut client = Self { reader: BufReader::new(read), writer };
        match client.receive().await? {
            ServerMessage::Hello { version: protocol::VERSION } => Ok(client),
            ServerMessage::Hello { version } => bail!(
                "stardustd usa el protocolo {version} y este cliente el {}",
                protocol::VERSION
            ),
            _ => bail!("saludo inesperado de stardustd"),
        }
    }

    async fn receive(&mut self) -> Result<ServerMessage> {
        let line = read_line(&mut self.reader).await?.context("stardustd cerró la conexión")?;
        Ok(serde_json::from_slice(&line)?)
    }

    /// Las peticiones van de una en una, así que basta un id fijo.
    async fn request(&mut self, command: Command) -> Result<Reply> {
        let mut line = serde_json::to_vec(&Request { id: 1, command })?;
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        loop {
            if let ServerMessage::Reply { result, .. } = self.receive().await? {
                return result.map_err(|e| anyhow!(e));
            }
        }
    }

    async fn state(&mut self) -> Result<(Vec<Workflow>, Vec<Event>, protocol::System)> {
        match self.request(Command::Subscribe).await? {
            Reply::State { workflows, events, system } => Ok((workflows, events, system)),
            _ => bail!("respuesta inesperada"),
        }
    }

    async fn diff(&mut self, workflow: WorkflowId, node: NodeId) -> Result<(String, bool)> {
        match self.request(Command::ReadDiff { workflow, node }).await? {
            Reply::Diff { text, truncated } => Ok((text, truncated)),
            _ => bail!("respuesta inesperada"),
        }
    }
}

async fn list() -> Result<()> {
    let (workflows, _, system) = Client::connect().await?.state().await?;
    let mut out = format!(
        "{} · {}/{} nodos · {} de {} MB libres\n",
        if system.running { "en marcha" } else { "en pausa" },
        system.running_nodes,
        system.max_running,
        system.available_mb,
        system.total_mb,
    );
    for wf in &workflows {
        out += &format!("\n{} {:?}  {}\n", wf.id, wf.status(), visible_line(&wf.spec.name));
        for n in &wf.nodes {
            out += &describe(n);
        }
    }
    print(&out)
}

fn describe(n: &Node) -> String {
    let mut line = format!("  {:<14} {:<10}", n.spec.id.as_str(), format!("{:?}", n.status));
    if n.commit.is_some() {
        line += &format!(" {} fich. +{} -{}", n.diff.files, n.diff.added, n.diff.removed);
    }
    if n.tokens > 0 {
        line += &format!(" · {} tokens, {:.2} $", n.tokens, n.cost_usd);
    }
    if let Some(e) = &n.error {
        line += &format!(" · {}", visible_line(e));
    }
    line.trim_end().to_owned() + "\n"
}

fn show_event(e: &Event) -> String {
    let wf = e.workflow.map_or(String::new(), |w| w.to_string());
    let node = e.node.as_ref().map_or("", NodeId::as_str);
    format!("{:>6} {wf:<6} {node:<14} {:?}: {}\n", e.seq, e.kind, visible_line(&e.message))
}

async fn events() -> Result<()> {
    let mut client = Client::connect().await?;
    let (_, recent, _) = client.state().await?;
    print(&recent.iter().map(show_event).collect::<String>())?;
    loop {
        if let ServerMessage::Event { event } = client.receive().await? {
            print(&show_event(&event))?;
        }
    }
}

async fn log(workflow: WorkflowId, node: NodeId) -> Result<()> {
    let mut client = Client::connect().await?;
    let mut start = 0;
    loop {
        let count = protocol::MAX_LOG_LINES;
        let command = Command::ReadLog { workflow, node: node.clone(), start, count };
        let Reply::Log { lines, .. } = client.request(command).await? else {
            bail!("respuesta inesperada")
        };
        if lines.is_empty() {
            return Ok(());
        }
        start += lines.len() as u64;
        print(&lines.iter().map(|l| visible_line(l) + "\n").collect::<String>())?;
    }
}

async fn diff(workflow: WorkflowId, node: NodeId) -> Result<()> {
    let (text, truncated) = Client::connect().await?.diff(workflow, node).await?;
    print(&visible(&text))?;
    if truncated {
        eprintln!("\nstardust: el diff es demasiado grande y se ha cortado");
    }
    Ok(())
}

async fn approve(id: WorkflowId, node: NodeId, yes: bool) -> Result<()> {
    let mut client = Client::connect().await?;
    let (workflows, ..) = client.state().await?;
    let wf = workflows.iter().find(|w| w.id == id).with_context(|| format!("no existe {id}"))?;
    let gate = wf.node(&node)?;
    ensure!(gate.status == NodeStatus::Checkpoint, "{node} no está esperando aprobación");
    let commit = gate.commit.clone().context("el gate no tiene commit")?;
    // Si el gate cambia entre ambas lecturas, el daemon rechazará `commit` por obsoleto.
    let (text, truncated) = client.diff(id, node.clone()).await?;

    let mut out = format!(
        "{id} {}\ncommit {}\n{} ficheros, +{} -{}\n",
        visible_line(&wf.spec.name),
        visible_line(&commit),
        gate.diff.files,
        gate.diff.added,
        gate.diff.removed
    );
    // Dentro de un fichero las líneas llevan prefijo: el contenido no puede fingir una cabecera.
    for file in text.lines().filter_map(|l| l.strip_prefix("diff --git ")) {
        out += &format!("  {}\n", visible_line(file));
    }
    if truncated {
        out += "  … (lista incompleta: el diff es demasiado grande)\n";
    }
    if wf.merges_on_approve(&node) {
        let base = visible_line(&wf.spec.base_branch);
        out += &format!("Aprobar fusiona en {base}. Diff completo: stardust diff {id} {node}\n");
    }
    print(&out)?;
    if !yes {
        print("¿Aprobar? [s/N] ")?;
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer)?;
        ensure!(matches!(answer.trim(), "s" | "S" | "si" | "sí"), "no se ha aprobado");
    }
    client.request(Command::Approve { workflow: id, node, commit }).await?;
    print("aprobado\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        assert_eq!(workflow("WF-07").unwrap(), WorkflowId(7));
        assert_eq!(workflow("7").unwrap(), WorkflowId(7));
        assert!(workflow("x").is_err() && node_id("../x").is_err());
        let flags =
            ["--repo", "/", "--base", "main", "--name", "N", "--task", "T", "--verify", "true"];
        assert_eq!(standard_spec(&flags).unwrap().name, "N");
        assert!(standard_spec(&flags[..8]).is_err());
        assert!(standard_spec(&flags[..9]).is_err());
        assert!(standard_spec(&["--nope", "x"]).is_err());
    }

    #[test]
    fn untrusted_text_cannot_reach_the_terminal() {
        let event = Event {
            seq: 1,
            at: 0,
            workflow: None,
            node: None,
            kind: stardust_core::EventKind::Tool,
            message: "a\x1b]0;x\x07\n     2 falso".into(),
        };
        let shown = show_event(&event);
        assert!(!shown.contains(['\x1b', '\x07']) && shown.lines().count() == 1, "{shown:?}");
    }
}
