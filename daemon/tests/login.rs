use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    process::Command,
    time::{Duration, Instant},
};

use stardust_system::{process::told_to_stop, terminal::Terminal};

const NAME: &str = "a_typed_key_is_not_shown_and_the_terminal_is_left_as_it_was";
const INSIDE: &str = "STARDUST_TEST_INSIDE";
const KEY: &str = "not-a-real-key";

#[cfg(windows)]
#[allow(unsafe_code)]
fn heed_ctrl_c() {
    unsafe { windows::Win32::System::Console::SetConsoleCtrlHandler(None, false) }.unwrap();
}

fn inside() {
    #[cfg(windows)]
    heed_ctrl_c();
    #[cfg(unix)]
    assert!(Command::new("stty").arg("echo").status().unwrap().success());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _inside = runtime.enter();
    let _alive = told_to_stop().unwrap();
    let mut login = Command::new(env!("CARGO_BIN_EXE_stardust"));
    let status = login.args(["login", "claude", "--api-key"]).status().unwrap();
    println!("left with {:?}.", status.code());
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    println!("read {}.", line.trim().len());
}

fn until(terminal: &mut Terminal, seen: &mut String, what: &str) {
    let (start, mut buffer) = (Instant::now(), [0; 4096]);
    while !seen.contains(what) {
        assert!(start.elapsed() < Duration::from_secs(60), "without {what}: {seen}");
        if let Ok(Some(read)) = terminal.read(&mut buffer, Duration::from_millis(50)) {
            seen.push_str(&String::from_utf8_lossy(&buffer[..read]));
        }
    }
}

#[cfg(windows)]
#[test]
fn a_key_is_not_asked_for_where_it_would_be_seen() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _inside = runtime.enter();
    let name = format!(r"\\.\pipe\msys-{:016x}-pty0-from-master", std::process::id());
    let _terminal = ServerOptions::new().create(&name).unwrap();
    let keyboard = fs::File::open(&name).unwrap();
    let mut login = Command::new(env!("CARGO_BIN_EXE_stardust"));
    login.args(["login", "claude", "--api-key"]).env("STARDUST_LANG", "en").stdin(keyboard);
    let output = login.output().unwrap();
    let [asked, refused] = [output.stdout, output.stderr].map(|t| String::from_utf8(t).unwrap());
    assert!(!output.status.success() && asked.is_empty(), "{asked}");
    assert!(refused.contains("cannot hide what you type"), "{refused}");
}

#[test]
fn a_typed_key_is_not_shown_and_the_terminal_is_left_as_it_was() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    for (end, left) in [("\r", "left with Some(0)."), ("\u{3}", "left with Some(130).")] {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let bin = dir.path().join("home/.local/bin");
        fs::create_dir_all(&bin).unwrap();
        let name = if cfg!(windows) { "claude.cmd" } else { "claude" };
        fs::write(bin.join(name), "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let at = ["home", "run", "data", "state"].map(|name| dir.path().join(name));
        at.iter().for_each(|folder| fs::create_dir_all(folder).unwrap());
        let [home, run, data, state] = at.each_ref().map(|folder| folder.as_os_str());
        let variables = [
            (INSIDE, OsStr::new("1")),
            ("HOME", home),
            ("USERPROFILE", home),
            ("LOCALAPPDATA", data),
            ("XDG_RUNTIME_DIR", run),
            ("XDG_DATA_HOME", data),
            ("XDG_STATE_HOME", state),
            ("STARDUST_LANG", OsStr::new("en")),
        ];
        let program = std::env::current_exe().unwrap();
        let args = ["--exact", NAME, "--nocapture"];
        let mut terminal = Terminal::start(&program, &args, "STARDUST_TTY", &variables).unwrap();
        let (mut keyboard, mut seen) = (terminal.keyboard().unwrap(), String::new());
        until(&mut terminal, &mut seen, "API key:");
        keyboard.write_all(KEY.as_bytes()).unwrap();
        keyboard.write_all(end.as_bytes()).unwrap();
        until(&mut terminal, &mut seen, left);
        keyboard.write_all(b"in plain sight\r").unwrap();
        until(&mut terminal, &mut seen, "read 14.");
        terminal.kill();
        assert!(seen.contains("in plain sight"), "{seen}");
        assert!(!seen.contains(KEY), "{seen}");
    }
}
