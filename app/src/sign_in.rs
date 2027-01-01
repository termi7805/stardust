use std::{
    ffi::OsStr,
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use stardust_core::Backend;
use stardust_system::terminal::{Keyboard, Terminal};
use stardust_texts::lang;

use crate::{agent::agent, text::clean};

const MAX_LINE: usize = 16 * 1024;
const MAX_CODE: usize = 2048;
const STEP: Duration = Duration::from_millis(100);

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Seen {
    pub link: Option<String>,
    pub untrusted: Option<String>,
    pub code: Option<String>,
    pub asks: bool,
    pub refused: bool,
    pub said: Option<String>,
    pub trouble: Option<String>,
}

pub enum Output {
    Seen(Seen),
    Ended { ok: bool },
}

pub fn returns_alone(link: &str) -> bool {
    ["localhost", "127.0.0.1"]
        .iter()
        .any(|host| link.contains(&format!("redirect_uri=http%3A%2F%2F{host}")))
}

pub fn host(link: &str) -> &str {
    let rest = link.strip_prefix("https://").unwrap_or_default();
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

pub fn trusted(backend: Backend, link: &str) -> bool {
    let hosts = agent(backend).sign_in_hosts;
    link.bytes().all(|b| b.is_ascii_graphic()) && hosts.contains(&host(link))
}

struct Reader {
    backend: Backend,
    line: Vec<u8>,
    answered: bool,
    secrets: Vec<String>,
    seen: Seen,
}

impl Reader {
    fn new(backend: Backend) -> Self {
        Self { backend, line: vec![], answered: false, secrets: vec![], seen: Seen::default() }
    }

    fn answered(&mut self, code: &str) {
        self.line.clear();
        self.answered = true;
        self.secrets.extend(pieces(code));
        (self.seen.asks, self.seen.refused) = (false, false);
        (self.seen.said, self.seen.trouble) = (None, None);
    }

    fn without_secrets(&self, text: &str) -> Option<String> {
        let mut text = text.to_owned();
        for secret in &self.secrets {
            text = text.replace(secret.as_str(), "•••");
        }
        text.chars().any(char::is_alphabetic).then(|| clean(&text, 300))
    }

    fn feed(&mut self, bytes: &[u8]) {
        for byte in bytes {
            if matches!(byte, b'\n' | b'\r') {
                let line = std::mem::take(&mut self.line);
                self.read(&line);
            } else if self.line.len() < MAX_LINE {
                self.line.push(*byte);
            }
        }
        if prompts(&readable(&self.line)) {
            self.ask();
        }
    }

    fn ask(&mut self) {
        self.seen.refused |= self.answered;
        self.seen.asks = true;
    }

    fn read(&mut self, line: &[u8]) {
        if line.len() >= MAX_LINE {
            return;
        }
        let line = readable(line);
        let text = line.trim();
        let lower = text.to_lowercase();
        if let Some(link) = text.split_whitespace().find(|word| word.starts_with("https://")) {
            self.offer(link);
        } else if prompts(text) {
            self.ask();
        } else if self.answered {
            let Some(said) = self.without_secrets(text) else { return };
            if ["invalid", "error", "failed", "expired"].iter().any(|word| lower.contains(word)) {
                self.seen.trouble = Some(said);
                self.ask();
            } else {
                self.seen.said = Some(said);
            }
        } else if agent(self.backend).device_flag.is_some() && is_code(text) {
            self.seen.code = Some(text.to_owned());
        } else if !text.is_empty() {
            self.seen.said = Some(clean(text, 300));
        }
    }

    fn offer(&mut self, link: &str) {
        if !trusted(self.backend, link) {
            if !self.answered {
                self.seen.untrusted = Some(link.to_owned());
            }
        } else if !self.seen.link.as_deref().is_some_and(returns_alone) {
            self.seen.link = Some(link.to_owned());
        }
    }
}

fn pieces(code: &str) -> Vec<String> {
    let plain = [("%2F", "/"), ("%2f", "/"), ("%23", "#"), ("%3D", "="), ("%3d", "=")]
        .iter()
        .fold(code.to_owned(), |code, (from, to)| code.replace(from, to));
    let own = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let mut all: Vec<_> = [code, &plain]
        .iter()
        .flat_map(|text| text.split(|c| !own(c)))
        .filter(|piece| piece.len() >= 6 && !["https", "callback"].contains(piece))
        .map(str::to_owned)
        .collect();
    all.push(code.to_owned());
    all.sort_by_key(|piece| std::cmp::Reverse(piece.len()));
    all
}

fn readable(line: &[u8]) -> String {
    clean(&String::from_utf8_lossy(line), MAX_LINE)
}

fn prompts(text: &str) -> bool {
    let (lower, end) = (text.to_lowercase(), text.trim_end());
    lower.contains("paste") && lower.contains("code") && end.ends_with(['>', ':'])
}

fn is_code(text: &str) -> bool {
    let part = |part: &str| {
        (4..=8).contains(&part.len())
            && part.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    text.split_once('-').is_some_and(|(a, b)| part(a) && part(b))
}

pub struct Process {
    input: Keyboard,
    stop: Arc<AtomicBool>,
    answered: Arc<Mutex<Option<String>>>,
}

impl Process {
    pub fn start(
        backend: Backend,
        stardust: &Path,
        args: &[&str],
    ) -> io::Result<(Self, Receiver<Output>)> {
        let variables =
            [("BROWSER", stardust.as_os_str()), ("STARDUST_LANG", OsStr::new(lang().code()))];
        let terminal = Terminal::start(stardust, args, "STARDUST_SIGN_IN", &variables)?;
        let process =
            Self { input: terminal.keyboard()?, stop: Arc::default(), answered: Arc::default() };
        let (tx, rx) = async_channel::unbounded();
        let (stop, answered) = (process.stop.clone(), process.answered.clone());
        thread::spawn(move || follow(terminal, Reader::new(backend), &stop, &answered, &tx));
        Ok((process, rx))
    }

    pub fn answer(&mut self, code: &str) -> bool {
        let code = code.trim();
        let valid = !code.is_empty() && code.len() <= MAX_CODE;
        if !valid || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return false;
        }
        *self.answered.lock().unwrap_or_else(PoisonError::into_inner) = Some(code.to_owned());
        self.input.write_all(format!("{code}\r").as_bytes()).is_ok()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn follow(
    mut terminal: Terminal,
    mut reader: Reader,
    stop: &AtomicBool,
    answered: &Mutex<Option<String>>,
    tx: &Sender<Output>,
) {
    let mut buffer = [0; 4096];
    let mut open = true;
    loop {
        if stop.load(Ordering::SeqCst) {
            return terminal.kill();
        }
        let read = if open { terminal.read(&mut buffer, STEP) } else { Ok(None) };
        if let Some(code) = answered.lock().unwrap_or_else(PoisonError::into_inner).take() {
            reader.answered(&code);
        }
        match read {
            Ok(Some(n)) if n > 0 => {
                let before = reader.seen.clone();
                reader.feed(&buffer[..n]);
                if reader.seen != before {
                    let _ = tx.send_blocking(Output::Seen(reader.seen.clone()));
                }
                continue;
            }
            Ok(None) => {}
            _ => open = false,
        }
        if let Some(ok) = terminal.ended() {
            let _ = tx.send_blocking(Output::Ended { ok });
            return;
        }
        if !open {
            thread::sleep(STEP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = "Opening browser to sign in…\r\nIf the browser didn't open, visit:\r\n\
        \u{1b}]8;;https://claude.ai/oauth/authorize?z-abc\u{7}\u{1b}[94mhttps://claude.ai/oauth/\
        authorize?z-abc\u{1b}[39m\u{1b}]8;;\u{7}\r\nPaste code here if prompted > ";
    const LOOPBACK: &str = "https://claude.com/cai/oauth/authorize?code=true&\
        redirect_uri=http%3A%2F%2Flocalhost%3A33343%2Fcallback&state=x";

    fn read(backend: Backend, output: &str) -> Seen {
        let mut reader = Reader::new(backend);
        reader.feed(output.as_bytes());
        reader.seen
    }

    #[test]
    fn reads_the_link_and_the_prompt_in_any_pieces() {
        for size in [1, 2, 3, 7, 4096] {
            let mut reader = Reader::new(Backend::Claude);
            CLAUDE.as_bytes().chunks(size).for_each(|piece| reader.feed(piece));
            let link = reader.seen.link.as_deref();
            assert_eq!(link, Some("https://claude.ai/oauth/authorize?z-abc"), "de {size}");
            assert!(reader.seen.asks && !reader.seen.refused);
        }
        let agy = "Open this link in a browser to log in with Google:\r\n\r\n  \
            https://accounts.google.com/o/oauth2/auth?a=1&state=x\r\n\r\n\
            Then paste the authorization code, or the full URL of the page you land on, and press Enter:\r\n";
        let seen = read(Backend::Antigravity, agy);
        assert_eq!(
            seen.link.as_deref(),
            Some("https://accounts.google.com/o/oauth2/auth?a=1&state=x")
        );
        assert!(seen.asks);
    }

    #[test]
    fn prefers_the_link_that_comes_back_alone() {
        for output in [format!("{CLAUDE}\r\n{LOOPBACK}\r\n"), format!("{LOOPBACK}\r\n{CLAUDE}\r\n")]
        {
            let seen = read(Backend::Claude, &output);
            assert_eq!(seen.link.as_deref(), Some(LOOPBACK));
            assert!(returns_alone(LOOPBACK));
        }
    }

    #[test]
    fn reads_the_device_code_of_codex_only() {
        let output = "1. Open this link\n   \u{1b}[94mhttps://auth.openai.com/codex/device\u{1b}[0m\
            \n2. Enter this one-time code\n   \u{1b}[94mAB12-CD345\u{1b}[0m\n";
        let seen = read(Backend::Codex, output);
        assert_eq!(seen.link.as_deref(), Some("https://auth.openai.com/codex/device"));
        assert_eq!(seen.code.as_deref(), Some("AB12-CD345"));
        assert!(!seen.asks);
        assert!(read(Backend::Claude, output).code.is_none());
        assert!(read(Backend::Codex, "one-time\nAB-CD\n").code.is_none());
    }

    #[test]
    fn only_the_providers_own_https_pages_can_be_opened() {
        for link in [
            "https://claude.ai.malo.com/x",
            "https://claude.ai@malo.com/x",
            "https://claude.ai:8443/x",
            "https://claude.ai\\@malo.com",
            "https://CLAUDE.ai/x",
            "https://accounts.google.com/x",
        ] {
            let seen = read(Backend::Claude, &format!("{link}\n"));
            assert!(seen.link.is_none(), "{link}");
            assert_eq!(seen.untrusted.as_deref(), Some(link));
        }
        let seen = read(Backend::Claude, "http://claude.ai/x\nfile:///etc/passwd\n");
        assert!(seen.link.is_none() && seen.untrusted.is_none());
        let hidden = read(Backend::Claude, "https://claude.ai/\u{202e}x\n");
        assert!(hidden.link.is_none());
    }

    #[test]
    fn escapes_never_reach_what_is_shown() {
        let seen = read(Backend::Codex, "\u{1b}]0;x\u{7}\u{1b}[31mError \u{202e}raro\u{1b}[0m\n");
        assert_eq!(seen.said.as_deref(), Some("Error ‹U+202E›raro"));
        let long = "x".repeat(MAX_LINE * 2);
        assert!(read(Backend::Codex, &format!("{long}\n")).said.is_none());
    }

    #[test]
    fn a_refused_code_is_asked_again_without_repeating_it() {
        let mut reader = Reader::new(Backend::Claude);
        reader.feed(CLAUDE.as_bytes());
        reader.answered("secreto-123");
        assert!(!reader.seen.asks);
        reader.feed(b"secreto-123\r\n");
        assert!(!reader.seen.asks && reader.seen.said.is_none());
        reader.feed(b"https://antigravity.google/x?code=secreto-123\r\n");
        assert!(reader.seen.untrusted.is_none());
        reader.feed(b"Invalid code: secreto-123\r\n");
        assert!(reader.seen.asks && reader.seen.refused && reader.seen.said.is_none());
        assert_eq!(reader.seen.trouble.as_deref(), Some("Invalid code: •••"));
    }

    #[test]
    fn a_failure_after_the_code_keeps_its_reason() {
        let mut reader = Reader::new(Backend::Antigravity);
        reader.answered("https://antigravity.google/x?code=4%2F0AbCdEf_gh&state=estado99");
        reader.feed(b"Checking 4/0AbCdEf_gh\r\n");
        assert_eq!(reader.seen.said.as_deref(), Some("Checking 4/•••"));
        assert!(!reader.seen.asks && reader.seen.trouble.is_none());
        reader.feed(b"Error: estado99: connection refused by proxy\r\n");
        let reason = reader.seen.trouble.as_deref();
        assert_eq!(reason, Some("Error: •••: connection refused by proxy"));
        reader.answered("otro-codigo");
        assert!(reader.seen.trouble.is_none() && !reader.seen.refused);
        reader.feed(b"Paste the authorization code:");
        assert!(reader.seen.refused && reader.seen.trouble.is_none());
    }

    #[cfg(unix)]
    mod process {
        use std::{
            fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Instant,
        };

        use super::*;

        struct Fake {
            dir: tempfile::TempDir,
            program: PathBuf,
        }

        fn fake(script: &str) -> Fake {
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("stardust");
            let script = format!("#!/bin/sh\ncd '{}'\n{script}", dir.path().display());
            fs::write(&program, script).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            Fake { dir, program }
        }

        fn until(rx: &Receiver<Output>, mut done: impl FnMut(&Output) -> bool) {
            while !done(&rx.recv_blocking().expect("ha terminado antes de tiempo")) {}
        }

        #[test]
        fn the_code_only_reaches_the_program() {
            let fake = fake(
                "echo 'https://accounts.google.com/x'\necho 'Paste the authorization code:'\n\
                 read -r code\n[ \"$code\" = secreto-123 ] && echo \"tengo $code\" && exit 0\nexit 1\n",
            );
            let (mut process, rx) =
                Process::start(Backend::Antigravity, &fake.program, &["login", "agy"]).unwrap();
            until(&rx, |output| matches!(output, Output::Seen(seen) if seen.asks));
            assert!(
                !process.answer("con espacio") && !process.answer("\u{3}") && !process.answer("")
            );
            assert!(process.answer(" secreto-123\n"));
            until(&rx, |output| match output {
                Output::Seen(seen) => {
                    let all = [&seen.link, &seen.untrusted, &seen.code, &seen.said, &seen.trouble];
                    assert!(!all.into_iter().flatten().any(|text| text.contains("secreto")));
                    false
                }
                Output::Ended { ok } => *ok,
            });
            let written = fs::read_dir(fake.dir.path()).unwrap().count();
            assert_eq!(written, 1, "no se escribe nada en disco");
        }

        #[test]
        fn what_is_passed_as_a_browser_reaches_the_window() {
            let link = "https://claude.ai/oauth/authorize?a=".to_owned() + &"x".repeat(900);
            let fake = fake(&format!(
                "if [ \"$1\" = '{link}' ]; then echo \"$1\" > \"$STARDUST_SIGN_IN\"; exit; fi\n\
                 [ -t 0 ] && [ -t 1 ] && : > /dev/tty && \"$BROWSER\" '{link}' > /dev/null\n"
            ));
            let (_process, rx) = Process::start(Backend::Claude, &fake.program, &[]).unwrap();
            let mut seen = None;
            until(&rx, |output| match output {
                Output::Seen(now) => {
                    seen = now.link.clone();
                    false
                }
                Output::Ended { ok } => *ok,
            });
            assert_eq!(seen.as_deref(), Some(&*link));
        }

        #[test]
        fn cancelling_leaves_no_process() {
            let fake = fake(
                "sh -c 'echo $$ >> pids; trap \"\" TERM HUP; sleep 300 & echo $! >> pids; wait' &\n\
                 perl -MPOSIX -e 'setsid; exec @ARGV' sh -c 'echo $$ >> pids; sleep 300' &\n\
                 echo $$ >> pids\necho listo\nwait\n",
            );
            let (process, rx) = Process::start(Backend::Claude, &fake.program, &[]).unwrap();
            let pids = || -> Vec<i32> {
                let text = fs::read_to_string(fake.dir.path().join("pids")).unwrap_or_default();
                text.lines().filter_map(|pid| pid.parse().ok()).collect()
            };
            let start = Instant::now();
            while pids().len() < 4 {
                assert!(start.elapsed() < Duration::from_secs(20));
                thread::sleep(Duration::from_millis(20));
            }
            drop(process);
            while rx.recv_blocking().is_ok() {}
            for pid in pids() {
                let pid = pid.to_string();
                let state = Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap();
                let state = String::from_utf8(state.stdout).unwrap();
                assert!(state.is_empty() || state.starts_with(['Z', 'X']), "{state}");
            }
        }
    }

    #[cfg(windows)]
    mod console {
        use std::{fs, path::PathBuf, process::Command, time::Instant};

        use super::*;

        struct Fake {
            dir: tempfile::TempDir,
            program: PathBuf,
        }

        fn fake(script: &str) -> Fake {
            let dir = tempfile::Builder::new().prefix("Ana año ").tempdir().unwrap();
            let program = dir.path().join("stardust falso.cmd");
            let script = format!("@echo off\r\n{}\r\n", script.replace('\n', "\r\n"));
            fs::write(&program, script).unwrap();
            Fake { dir, program }
        }

        fn until(rx: &Receiver<Output>, mut done: impl FnMut(&Output) -> bool) {
            while !done(&rx.recv_blocking().expect("ha terminado antes de tiempo")) {}
        }

        #[test]
        fn the_code_only_reaches_the_program() {
            let fake = fake(
                "echo https://accounts.google.com/x\nset /p code=Paste the authorization code:\n\
                 if not \"%code%\" == \"secreto-123\" exit /b 1\necho tengo %code%",
            );
            let (mut process, rx) =
                Process::start(Backend::Antigravity, &fake.program, &["login", "agy"]).unwrap();
            until(&rx, |output| matches!(output, Output::Seen(seen) if seen.asks));
            assert!(!process.answer("con espacio") && !process.answer("\u{3}"));
            assert!(process.answer(" secreto-123\n"));
            until(&rx, |output| match output {
                Output::Seen(seen) => {
                    let all = [&seen.link, &seen.untrusted, &seen.code, &seen.said, &seen.trouble];
                    assert!(!all.into_iter().flatten().any(|text| text.contains("secreto")));
                    false
                }
                Output::Ended { ok } => *ok,
            });
        }

        #[test]
        fn a_long_link_arrives_whole_and_a_failure_is_told() {
            let link = "https://claude.ai/oauth/authorize?a=".to_owned() + &"x".repeat(900);
            let fake = fake(&format!("echo {link}> %STARDUST_SIGN_IN%\nexit /b 3"));
            let (_process, rx) = Process::start(Backend::Claude, &fake.program, &[]).unwrap();
            let mut seen = None;
            until(&rx, |output| match output {
                Output::Seen(now) => {
                    seen = now.link.clone();
                    false
                }
                Output::Ended { ok } => !ok,
            });
            assert_eq!(seen.as_deref(), Some(&*link));
        }

        #[test]
        fn cancelling_leaves_no_process() {
            let fake = fake(
                "cd /d \"%~dp0\"\n\
                 powershell -NoProfile -Command \"$PID | Out-File -Encoding ascii pid; Start-Sleep 300\"",
            );
            let (process, rx) = Process::start(Backend::Claude, &fake.program, &[]).unwrap();
            let start = Instant::now();
            let pid = loop {
                let text = fs::read_to_string(fake.dir.path().join("pid")).unwrap_or_default();
                if let Ok(pid) = text.trim().parse::<u32>() {
                    break pid;
                }
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(50));
            };
            drop(process);
            while rx.recv_blocking().is_ok() {}
            let filter = format!("PID eq {pid}");
            let left = Command::new("tasklist").args(["/nh", "/fi", &filter]).output().unwrap();
            assert!(!String::from_utf8_lossy(&left.stdout).contains(&pid.to_string()));
        }
    }

    #[test]
    fn each_agent_signs_in_on_its_own_page() {
        for (backend, hosts, code) in [
            (
                Backend::Claude,
                &["claude.ai", "claude.com", "platform.claude.com", "console.anthropic.com"][..],
                false,
            ),
            (Backend::Codex, &["auth.openai.com"], true),
            (Backend::Antigravity, &["accounts.google.com"], false),
            (Backend::Opencode, &[], false),
        ] {
            for host in [
                "claude.ai",
                "claude.com",
                "platform.claude.com",
                "console.anthropic.com",
                "auth.openai.com",
                "accounts.google.com",
                "opencode.ai",
            ] {
                let trusts = trusted(backend, &format!("https://{host}/x"));
                assert_eq!(trusts, hosts.contains(&host), "{backend:?} {host}");
            }
            assert_eq!(read(backend, "ABCD-EFGH\n").code.is_some(), code, "{backend:?}");
        }
    }
}
