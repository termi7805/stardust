use stardust_core::{
    Backend,
    watch::{Origin, Process},
};
use stardust_system::lineage::{Ancestor, ancestry};

const SERVICE: &str = "stardustd";
const SHELLS: [&str; 12] =
    ["sh", "bash", "zsh", "dash", "fish", "ksh", "ash", "nu", "xonsh", "pwsh", "powershell", "cmd"];
const INTERPRETERS: [&str; 11] =
    ["python", "node", "nodejs", "bun", "deno", "tsx", "ts-node", "ruby", "perl", "php", "lua"];
const WRAPPERS: [&str; 13] = [
    "env",
    "nohup",
    "setsid",
    "nice",
    "ionice",
    "timeout",
    "time",
    "xargs",
    "parallel",
    "stdbuf",
    "script",
    "sudo",
    "caffeinate",
];
const RUNNERS: [&str; 9] = ["npm", "npx", "pnpm", "yarn", "bunx", "uv", "uvx", "poetry", "pipx"];
const TIMERS: [&str; 5] = ["cron", "crond", "atd", "anacron", "taskeng"];
const EDGES: [&str; 48] = [
    "init",
    "systemd",
    "launchd",
    "login",
    "sshd",
    "sshd-session",
    "tmux",
    "screen",
    "zellij",
    "mosh-server",
    "su",
    "stardust-app",
    "dbus-daemon",
    "gnome-shell",
    "gnome-session-b",
    "plasmashell",
    "ksmserver",
    "kwin_wayland",
    "kwin_x11",
    "xfce4-session",
    "xfce4-panel",
    "mate-session",
    "mate-panel",
    "cinnamon",
    "lxqt-session",
    "sway",
    "i3",
    "hyprland",
    "openbox",
    "gnome-terminal-",
    "gnome-terminal",
    "kgx",
    "ptyxis",
    "konsole",
    "xfce4-terminal",
    "mate-terminal",
    "alacritty",
    "kitty",
    "foot",
    "ghostty",
    "wezterm-gui",
    "xterm",
    "terminal",
    "iterm2",
    "windowsterminal",
    "explorer",
    "services",
    "svchost",
];

enum Role {
    Edge(bool),
    Prompt,
    Nameless,
    Runner(String),
    Named(String),
}

pub fn line(pid: u32) -> Option<Vec<Ancestor>> {
    let mut line = ancestry(pid);
    let shell = line.first().is_some_and(|first| is(&SHELLS, &plain(&first.name)));
    if shell && line.len() > 1 {
        line.remove(0);
    }
    (!line.is_empty()).then_some(line)
}

pub fn origin(line: &[Ancestor], backend: Backend, headless: bool) -> Option<Origin> {
    let (own, mut above) = line.split_first()?;
    if let [launcher, rest @ ..] = above
        && launches(launcher, backend)
    {
        above = rest;
    }
    if above.iter().any(|a| plain(&a.name) == SERVICE) {
        return None;
    }
    let (mut named, mut runner, mut nameless) = (None, None, None);
    let mut edge = None;
    for ancestor in above {
        match role(ancestor, headless) {
            Role::Nameless => nameless = Some(ancestor),
            Role::Runner(name) => runner = Some((name, ancestor)),
            Role::Named(name) => {
                let person = agent(&name).is_some_and(|agent| !prints(ancestor, agent));
                if !person || named.is_none() {
                    named = Some((name, ancestor));
                }
                if person {
                    break;
                }
            }
            end => {
                edge = Some((end, ancestor));
                break;
            }
        }
    }
    let program =
        |name: String, of: &Ancestor| Origin { program: Some(name), process: of.process.clone() };
    let terminal = |of: &Ancestor| Origin { program: None, process: of.process.clone() };
    if let Some((name, of)) = named.or(runner) {
        return Some(program(name, of));
    }
    Some(match (edge, nameless) {
        (Some((Role::Prompt, shell)), _) if headless => terminal(shell),
        (Some((Role::Prompt, _)), _) => terminal(own),
        (Some((Role::Edge(true), timer)), of) => program(plain(&timer.name), of.unwrap_or(own)),
        (_, Some(of)) if headless => program(plain(&of.name), of),
        _ => terminal(own),
    })
}

pub fn service(line: &[Ancestor], session: &str) -> Option<Origin> {
    if line.iter().any(|a| plain(&a.name) == SERVICE) {
        return None;
    }
    let process = Process { born: session.into(), ..line.first()?.process.clone() };
    Some(Origin { program: None, process })
}

pub fn named(ancestor: &Ancestor, backend: Backend) -> bool {
    plain(&ancestor.name) == backend.program()
}

fn agent(name: &str) -> Option<Backend> {
    Backend::ALL.into_iter().find(|backend| backend.program() == name)
}

fn launches(ancestor: &Ancestor, backend: Backend) -> bool {
    let Role::Named(name) = role(ancestor, true) else { return false };
    let name = name.strip_suffix(".js").unwrap_or(&name);
    name == backend.program() && !is(&[backend.program()], &plain(&ancestor.name))
}

pub fn prints(ancestor: &Ancestor, backend: Backend) -> bool {
    let mut args = ancestor.args.iter().flatten().skip(1);
    args.any(|arg| match backend {
        Backend::Claude => matches!(&arg[..], "-p" | "--print"),
        Backend::Antigravity => {
            let flag = arg.split_once('=').map_or(&arg[..], |(flag, _)| flag);
            matches!(flag, "-p" | "--p" | "-print" | "--print" | "-prompt" | "--prompt")
        }
        Backend::Codex => matches!(&arg[..], "exec" | "e" | "review"),
        Backend::Opencode => arg == "run",
    })
}

fn role(ancestor: &Ancestor, headless: bool) -> Role {
    let name = plain(&ancestor.name);
    let args = ancestor.args.as_ref().map(|args| args.get(1..).unwrap_or_default());
    if ancestor.process.pid == 1 || is(&EDGES, &name) || is(&TIMERS, &name) {
        return Role::Edge(is(&TIMERS, &name));
    }
    if is(&WRAPPERS, &name) {
        return Role::Nameless;
    }
    if is(&RUNNERS, &name) {
        return Role::Runner(name);
    }
    if is(&SHELLS, &name) {
        let unknown = if headless { Role::Nameless } else { Role::Prompt };
        let Some(args) = args else { return unknown };
        return match script(args, true) {
            Script::File(file) => Role::Named(file),
            Script::Inline => Role::Nameless,
            Script::None => Role::Prompt,
        };
    }
    let language = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if is(&INTERPRETERS, language)
        && let Some(Script::File(file)) = args.map(|args| script(args, false))
    {
        return Role::Named(file);
    }
    Role::Named(name)
}

enum Script {
    File(String),
    Inline,
    None,
}

fn script(args: &[String], shell: bool) -> Script {
    let mut option = false;
    for (ix, arg) in args.iter().enumerate() {
        if std::mem::take(&mut option) {
            continue;
        }
        let short = arg.starts_with('-') && !arg.starts_with("--");
        let inline = match shell {
            true => short && arg.contains('c') || arg.eq_ignore_ascii_case("-command"),
            false => {
                matches!(&arg[..], "-c" | "-e" | "-p" | "-pe" | "-E" | "-r" | "--eval" | "--print")
            }
        };
        match &arg[..] {
            _ if inline => return Script::Inline,
            "-m" if !shell => {
                return args.get(ix + 1).map_or(Script::None, |name| Script::File(base(name)));
            }
            "run" if !shell => {}
            _ if shell && arg.starts_with(['-', '+']) && arg.ends_with(['o', 'O']) => {
                option = true;
            }
            _ if arg.starts_with(['-', '+']) || arg.is_empty() => {}
            _ => return Script::File(base(arg)),
        }
    }
    Script::None
}

fn base(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

fn plain(name: &str) -> String {
    let name = name.trim_start_matches('-');
    let low = name.to_ascii_lowercase();
    low.strip_suffix(".exe").map_or_else(|| name.to_owned(), |stem| name[..stem.len()].to_owned())
}

fn is(all: &[&str], name: &str) -> bool {
    all.iter().any(|known| known.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(all: &[&[&str]]) -> Vec<Ancestor> {
        let one = |(ix, args): (usize, &&[&str])| {
            let pid = 100 - ix as u32;
            let name = args[0].rsplit('/').next().unwrap().trim_start_matches('-').to_owned();
            let args = Some(args.iter().map(|arg| (*arg).to_owned()).collect());
            Ancestor { process: Process { pid, born: "1".into() }, parent: pid - 1, name, args }
        };
        all.iter().enumerate().map(one).collect()
    }

    fn found(all: &[&[&str]], headless: bool) -> (Option<String>, u32) {
        let origin = origin(&line(all), Backend::Claude, headless).unwrap();
        (origin.program, origin.process.pid)
    }

    const CLAUDE: &[&str] = &["claude", "-p", "SECRETO"];
    const ZSH: &[&str] = &["-zsh"];

    #[test]
    fn the_program_is_the_first_one_the_person_started() {
        let cases: [(&[&[&str]], &str, u32); 15] = [
            (&[CLAUDE, &["bash", "-euo", "pipefail", "/x/go.sh"], ZSH], "go.sh", 99),
            (&[CLAUDE, &["/bin/bash", "./factory.sh"], ZSH, &["konsole"]], "factory.sh", 99),
            (
                &[
                    CLAUDE,
                    &["sh", "-c", "claude -p SECRETO"],
                    &["python3.12", "-u", "/x/run.py"],
                    ZSH,
                ],
                "run.py",
                98,
            ),
            (&[CLAUDE, &["node", "w.js"], &["node", "--x", "main.js"], ZSH], "main.js", 98),
            (&[CLAUDE, &["python3", "-m", "factory", "SECRETO"], &["systemd"]], "factory", 99),
            (&[CLAUDE, &["sh", "-c", "x"], &["make", "review"], ZSH], "make", 98),
            (&[CLAUDE, &["node", "f.js"], &["sh", "-c", "x"], &["npm"], ZSH], "f.js", 99),
            (&[CLAUDE, &["sh", "-c", "x"], &["npm"], ZSH], "npm", 98),
            (&[CLAUDE, &["sh", "-c", "claude -p SECRETO"], &["cron"]], "cron", 99),
            (&[CLAUDE, &["zsh", "-c", "x"], &["claude"], ZSH], "claude", 98),
            (&[CLAUDE, &["sh", "f.sh"], &["claude"], &["code"]], "f.sh", 99),
            (&[CLAUDE, &["node", "/n/bin/claude", "-p"], &["sh", "f.sh"], ZSH], "f.sh", 98),
            (&[CLAUDE, &["codex", "exec", "x"], &["sh", "f.sh"], ZSH], "f.sh", 98),
            (&[CLAUDE, &["sh", "f.sh"], &["codex"], &["code"]], "f.sh", 99),
            (&[CLAUDE, &["claude", "-p", "x"], &["sh", "f.sh"], ZSH], "f.sh", 98),
        ];
        for (all, name, pid) in cases {
            assert_eq!(found(all, true), (Some(name.into()), pid), "{name}");
        }
    }

    #[test]
    fn what_was_typed_in_a_terminal_has_no_program() {
        assert_eq!(found(&[&["claude"], ZSH, &["tmux"]], false), (None, 100));
        assert_eq!(found(&[&["claude"], &["konsole", "-e", "claude"]], false), (None, 100));
        assert_eq!(found(&[CLAUDE, &["timeout", "60"], ZSH], true), (None, 98));
        assert_eq!(found(&[CLAUDE, ZSH, &["bash", "x.sh"], ZSH], true), (None, 99));
        assert_eq!(found(&[&["claude"]], false), (None, 100));
        assert_eq!(found(&[CLAUDE, &["bash", "-lc", "SECRETO"]], true), (Some("bash".into()), 99));
    }

    #[test]
    fn nothing_of_the_command_line_but_the_script_is_told() {
        let leaks = [
            &["bash", "-euo", "pipefail", "-c", "SECRETO"][..],
            &["node", "-e", "SECRETO"],
            &["python3", "-c", "SECRETO"],
            &["perl", "-E", "SECRETO"],
            &["factory", "SECRETO"],
        ];
        for args in leaks {
            let (name, _) = found(&[CLAUDE, args, ZSH], true);
            assert!(!name.unwrap_or_default().contains("SECRETO"), "{args:?}");
        }
    }

    #[test]
    fn what_stardust_starts_is_not_told() {
        let all = line(&[CLAUDE, &["bwrap"], &["/opt/stardust/stardustd"], &["systemd"]]);
        assert_eq!(origin(&all, Backend::Claude, true), None);
        assert_eq!(found(&[&["claude"], ZSH, &["stardust-app"]], false), (None, 100));
    }

    #[test]
    fn sessions_of_a_shared_service_are_apart_from_each_other() {
        let all = line(&[&["codex", "app-server"], &["codex"], ZSH]);
        let (one, other) = (service(&all, "a").unwrap(), service(&all, "b").unwrap());
        assert!(one != other && one.program.is_none());
        let all = line(&[&["codex", "app-server"], &["codex"], &["stardustd"]]);
        assert_eq!(service(&all, "a"), None);
    }

    #[test]
    fn without_arguments_a_shell_only_counts_for_who_types() {
        let mut all = line(&[CLAUDE, &["pwsh.exe"], &["explorer.exe"]]);
        all.iter_mut().for_each(|a| a.args = None);
        assert_eq!(origin(&all, Backend::Claude, false).unwrap().program, None);
        assert_eq!(origin(&all, Backend::Claude, true).unwrap().program.as_deref(), Some("pwsh"));
        let mut all = line(&[CLAUDE, &["cmd.exe"], &["Factory.exe"], &["explorer.exe"]]);
        all.iter_mut().for_each(|a| a.args = None);
        assert_eq!(
            origin(&all, Backend::Claude, true).unwrap().program.as_deref(),
            Some("Factory")
        );
    }
}
