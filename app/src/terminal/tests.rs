use std::{fs, thread::sleep};

use super::*;

const SIZE: Size = Size { rows: 10, columns: 60, cell: (8, 16) };

fn launch(folder: &Path, script: &str) -> Launch {
    let shell = Some(("/bin/sh".into(), vec!["-c".into(), script.into()]));
    Launch { shell, folder: folder.into(), apart: None }
}

fn start(script: &str) -> (Shell, Receiver<()>) {
    Shell::start(launch(Path::new("/"), script), SIZE).unwrap()
}

fn shown(shell: &Shell) -> String {
    let rows = shell.screen().rows;
    let row = |row: screen::Row| row.pieces.into_iter().map(|p| p.text).collect::<Vec<_>>();
    rows.into_iter().map(|read| row(read).join(" ")).collect::<Vec<_>>().join("\n")
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "no llega: {what}");
        sleep(Duration::from_millis(10));
    }
}

fn sees(shell: &Shell, text: &str) {
    until(text, || shown(shell).contains(text));
}

fn alive(pid: &str) -> bool {
    Path::new("/proc").join(pid).exists()
        || cfg!(target_os = "macos") && {
            let asked = std::process::Command::new("/bin/ps").args(["-p", pid]).output();
            asked.is_ok_and(|asked| asked.status.success())
        }
}

#[test]
fn it_starts_in_its_folder_and_takes_what_is_typed() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let script = "pwd > where; read line; echo \"[$line]$TERM\"; read end";
    let (shell, _woken) = Shell::start(launch(&folder, script), SIZE).unwrap();
    until("la carpeta", || fs::read_to_string(folder.join("where")).is_ok_and(|t| !t.is_empty()));
    let place = fs::read_to_string(folder.join("where")).unwrap();
    assert_eq!(place.trim_end(), folder.to_str().unwrap());
    shell.typed("año\r".as_bytes());
    sees(&shell, "[año]xterm-256color");
    assert_eq!(shell.ended(), None);
    shell.typed("\r".as_bytes());
    until("el final", || shell.ended().is_some());
    assert_eq!(shell.ended(), Some(Some(0)));
}

#[test]
fn a_folder_that_is_gone_is_told() {
    let error = Shell::start(launch(Path::new("/no/existe"), ""), SIZE).err().unwrap();
    assert_eq!(error.to_string(), t!(terminal.no_folder));
}

#[test]
fn programs_know_the_size_when_it_changes() {
    let (shell, _woken) = start("read a; stty size; read b");
    shell.resize(Size { rows: 21, columns: 73, cell: (8, 16) });
    shell.typed("\r".as_bytes());
    sees(&shell, "21 73");
}

#[test]
fn control_c_reaches_the_program() {
    let (shell, _woken) = start("trap 'echo cortado; read x' INT; echo listo; sleep 30");
    sees(&shell, "listo");
    shell.typed(vec![3]);
    sees(&shell, "cortado");
}

#[test]
fn closing_leaves_nothing_behind() {
    let script = "trap '' HUP TERM; sleep 300 & echo hijo $!; \
        (trap '' HUP TERM; sleep 301) & sleep 302";
    let (mut shell, _woken) = start(script);
    sees(&shell, "hijo");
    until("los tres", || shell.family.members().len() >= 3);
    assert!(shell.running().iter().any(|name| name == "sleep"));
    let all: Vec<_> = shell.family.members().iter().map(u32::to_string).collect();
    shell.end();
    until("que mueran", || !all.iter().any(|pid| alive(pid)));
    assert!(shell.work.is_none());
}

#[test]
fn a_flood_keeps_only_the_last_lines_and_can_be_stopped() {
    let (shell, woken) = start("seq 1 200000; echo fin; read x");
    sees(&shell, "fin");
    assert!(shell.screen().history <= HISTORY);
    assert!(woken.len() <= 1, "los avisos no se amontonan");
    let (shell, _woken) = start("yes; echo parado; read x");
    sees(&shell, "y");
    shell.typed(vec![3]);
    until("que pare", || shell.ended().is_some() || shown(&shell).contains("parado"));
}

#[test]
fn output_cannot_flood_the_input_nor_touch_the_clipboard() {
    let script = "stty -echo raw; i=0; while [ $i -lt 500 ]; do printf '\\033[c'; i=$((i+1)); done; \
        printf '\\033]52;c;bWFsbw==\\007\\033]0;titulo\\007'; sleep 0.3; \
        n=$(dd bs=65536 count=1 2>/dev/null | wc -c); echo total $n fin; sleep 30";
    let (shell, _woken) = start(script);
    sees(&shell, "fin");
    let text = shown(&shell);
    let total = text.split("total ").nth(1).unwrap().split(' ').next().unwrap();
    let total: u32 = total.parse().unwrap();
    assert!((1..=REPLIES * 8).contains(&total), "{text}");
    assert!(!text.contains("bWFsbw") && !text.contains("titulo"));
}

#[test]
fn what_is_selected_is_copied_without_hidden_letters() {
    let (shell, _woken) = start("printf 'hola\\342\\200\\256 mundo\\r\\notra\\r\\n'; read x");
    sees(&shell, "otra");
    shell.press(0, 0, false, 1, false);
    shell.stretch(0, 3, true);
    assert_eq!(shell.selected().as_deref(), Some("hola"));
    shell.press(0, 6, false, 2, false);
    assert_eq!(shell.selected().as_deref(), Some("mundo"));
    shell.select_all();
    assert_eq!(shell.selected().unwrap().trim_end(), "hola mundo\notra");
    shell.typed(vec![b'a']);
    assert_eq!(shell.selected(), None);
}

#[cfg(target_os = "linux")]
#[test]
fn only_what_the_person_started_is_running() {
    for (program, args) in [("bash", "--norc --noprofile"), ("zsh", "-f"), ("fish", "-N")] {
        let program = format!("/usr/bin/{program}");
        if !Path::new(&program).exists() {
            continue;
        }
        let folder = tempfile::tempdir().unwrap();
        let args = args.split(' ').map(String::from).chain(["-i".into()]).collect();
        let shell = Some((program.clone(), args));
        let launch = Launch { shell, folder: folder.path().into(), apart: None };
        let (shell, _woken) = Shell::start(launch, SIZE).unwrap();
        let types = |line: &str| shell.typed(format!("{line}\r").into_bytes());
        let running = |names: &[&str]| {
            until(&format!("{names:?} en {program}"), || shell.running() == names);
        };
        types("mkfifo cola; echo li''sto");
        sees(&shell, "listo");
        running(&[]);
        if !program.ends_with("fish") {
            types(
                "exec 7< <( (tail -f /dev/null 2>/dev/null & sleep 300 >/dev/null &) ); echo ser''vido",
            );
            sees(&shell, "servido");
            until("el ayudante", || shell.family.members().len() == 2);
            running(&[]);
            types("read x <> cola &");
            running(&[program.trim_start_matches("/usr/bin/")]);
            types("kill %1; wait; clear");
            running(&[]);
        }
        types("sleep 300 &");
        running(&["sleep"]);
        types("kill %1; wait; clear; echo li''bre");
        sees(&shell, "libre");
        running(&[]);
        types("sleep 301");
        running(&["sleep"]);
        shell.typed(vec![26]);
        sleep(Duration::from_millis(200));
        types("echo pa''rado");
        sees(&shell, "parado");
        running(&["sleep"]);
    }
}
