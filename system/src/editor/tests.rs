use std::{
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
        process::ExitStatusExt,
    },
    process,
    sync::{Mutex, MutexGuard, PoisonError},
};

use tempfile::TempDir;

use super::{
    catalog::Way,
    passing::{filled, passed},
    *,
};

const PATIENCE: Duration = Duration::from_secs(10);

static SPAWNING: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    SPAWNING.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Desk(TempDir);

impl Desk {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn write(&self, path: &str, text: &str, mode: u32) -> PathBuf {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn put(&self, path: &str) -> PathBuf {
        self.write(path, "#!/bin/sh\n", 0o755)
    }

    fn noter(&self, path: &str) -> PathBuf {
        let noted = self.at("noted");
        let text = format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{0}.new'\n/bin/mv '{0}.new' '{0}'\n",
            noted.display()
        );
        self.write(path, &text, 0o755)
    }

    fn search(&self, os: Os, path: &[&str], fences: Vec<PathBuf>, distro: Option<&str>) -> Search {
        let path = path.iter().map(|folder| match folder.starts_with('.') {
            true => folder.into(),
            false => self.at(folder),
        });
        let windows = match os {
            Os::Windows => vec![("{files}", self.at("files")), ("{local}", self.at("local"))],
            _ => vec![],
        };
        let home = Some(self.at("home"));
        let mut search =
            Search::new(os, path.collect(), home, windows, fences, distro.map(Into::into));
        search.usual.retain(|folder| folder.starts_with(self.0.path()));
        search.bases.retain(|(_, folder)| folder.starts_with(self.0.path()));
        search
    }

    fn linux(&self, path: &[&str]) -> Search {
        self.search(Os::Linux, path, vec![], None)
    }
}

fn ids(search: &Search) -> Vec<&'static str> {
    search.installed().into_iter().map(|(id, _)| id).collect()
}

fn known(id: &str) -> Choice {
    Choice::Known(id.into())
}

fn own(program: impl Into<String>, args: &[&str]) -> Choice {
    let args = args.iter().map(|arg| arg.to_string()).collect();
    Choice::Own { program: program.into(), args }
}

fn file(path: &str, line: Option<usize>) -> Spot<'_> {
    Spot { path: Path::new(path), folder: false, line }
}

fn folder(path: &str) -> Spot<'_> {
    Spot { path: Path::new(path), folder: true, line: None }
}

fn line_of(command: &Command) -> Vec<String> {
    let program = [command.get_program()].into_iter();
    program.chain(command.get_args()).map(|part| part.to_str().unwrap().into()).collect()
}

fn args(way: Way, path: &str, line: Option<usize>) -> Vec<String> {
    let args = passed(way, path.into(), line).into_iter();
    args.map(|arg| arg.into_string().unwrap()).collect()
}

#[test]
fn every_editor_takes_the_line_its_own_way() {
    let all = [
        (Way::Code, vec!["--goto", "/a b.rs:7"], vec!["/a b.rs"]),
        (Way::Suffix, vec!["/a b.rs:7:1"], vec!["/a b.rs"]),
        (Way::Option, vec!["--line", "7", "/a b.rs"], vec!["/a b.rs"]),
        (Way::Plus, vec!["+7", "/a b.rs"], vec!["/a b.rs"]),
        (Way::Vim, vec!["+7", "--", "/a b.rs"], vec!["--", "/a b.rs"]),
        (Way::Neovide, vec!["/a b.rs", "--", "+7"], vec!["/a b.rs"]),
        (Way::Notepad, vec!["-n7", "/a b.rs"], vec!["/a b.rs"]),
    ];
    for (way, at, whole) in all {
        assert_eq!(args(way, "/a b.rs", Some(7)), at, "{way:?}");
        assert_eq!(args(way, "/a b.rs", None), whole, "{way:?}");
    }
}

#[test]
fn a_name_that_ends_like_a_line_is_not_taken_for_one() {
    assert_eq!(args(Way::Code, "/a:12", Some(7)), ["/a:12"], "code would open /a");
    assert_eq!(args(Way::Suffix, "/a:12", Some(7)), ["/a:12:7:1"]);
    assert_eq!(args(Way::Code, r"C:\a.rs", Some(7)), ["--goto", r"C:\a.rs:7"]);
}

#[test]
fn the_ids_are_unique_and_every_editor_can_be_found() {
    let mut ids: Vec<_> = EDITORS.iter().map(|editor| editor.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), EDITORS.len());
    assert!(!ids.contains(&"") && name_of("zed") == Some("Zed") && name_of("nada").is_none());
    for editor in EDITORS {
        assert!(!editor.commands.is_empty() || !editor.windows.is_empty(), "{}", editor.id);
    }
}

#[test]
fn the_editors_of_linux_are_found_without_running_them() {
    let desk = Desk::new();
    assert!(ids(&desk.linux(&["bin"])).is_empty());
    let ran = desk.at("ran");
    let trap = format!("#!/bin/sh\ntouch '{}'\n", ran.display());
    desk.write("bin/code", &trap, 0o755);
    desk.write("bin/subl", &trap, 0o644);
    desk.write("home/.local/share/JetBrains/Toolbox/scripts/idea", &trap, 0o755);
    desk.write("home/.local/share/JetBrains/Toolbox/apps/rr/bin/rustrover", &trap, 0o755);
    desk.write("home/.local/share/flatpak/exports/bin/org.kde.kate", &trap, 0o755);
    let search = desk.linux(&["bin"]);
    assert_eq!(ids(&search), ["code", "idea", "rustrover", "kate"], "subl cannot be run");
    assert!(!ran.exists());
}

#[test]
fn another_program_called_zed_is_not_the_editor() {
    let desk = Desk::new();
    desk.put("bin/zed");
    assert!(ids(&desk.linux(&["bin"])).is_empty());
    desk.put("zed.app/bin/zed");
    desk.put("zed.app/libexec/zed-editor");
    fs::create_dir_all(desk.at("home/.local/bin")).unwrap();
    symlink(desk.at("zed.app/bin/zed"), desk.at("home/.local/bin/zed")).unwrap();
    let command = desk.linux(&["bin"]).command(&known("zed"), &file("/a.rs", Some(3))).unwrap();
    let program = desk.at("home/.local/bin/zed");
    assert_eq!(line_of(&command), [program.to_str().unwrap(), "/a.rs:3:1"]);
}

#[test]
fn an_editor_of_terminal_needs_one_that_passes_the_name_as_it_is() {
    let desk = Desk::new();
    let vim = desk.put("bin/nvim").display().to_string();
    assert!(ids(&desk.linux(&["bin"])).is_empty());
    let konsole = desk.put("bin/konsole").display().to_string();
    let search = desk.linux(&["bin"]);
    assert_eq!(ids(&search), ["nvim"]);
    let command = search.command(&known("nvim"), &file("/a b", Some(3))).unwrap();
    assert_eq!(line_of(&command), [&konsole, "-e", &vim, "+3", "--", "/a b"]);
    let odd = file("/$HOME", Some(3));
    assert!(matches!(search.command(&known("nvim"), &odd), Err(Trouble::Gone { .. })));
    let xterm = desk.put("bin/xterm").display().to_string();
    let command = desk.linux(&["bin"]).command(&known("nvim"), &odd).unwrap();
    assert_eq!(line_of(&command), [&xterm, "-e", &vim, "+3", "--", "/$HOME"]);
}

#[test]
fn the_editors_of_macos_are_found_in_their_apps() {
    let desk = Desk::new();
    let code = "home/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code";
    let code = desk.put(code).display().to_string();
    let idea = desk.at("home/Applications/IntelliJ IDEA CE.app");
    fs::create_dir_all(&idea).unwrap();
    let search = desk.search(Os::Mac, &[], vec![], None);
    assert_eq!(ids(&search), ["code", "idea"]);
    let command = search.command(&known("code"), &file("/a", Some(2))).unwrap();
    assert_eq!(line_of(&command), [&code, "--goto", "/a:2"]);
    let command = search.command(&known("idea"), &file("/a", Some(2))).unwrap();
    let idea = idea.to_str().unwrap();
    let open = ["/usr/bin/open", "-na", idea, "--args", "--line", "2", "/a"];
    assert_eq!(line_of(&command), open);
}

#[test]
fn the_editors_of_windows_are_their_exe_and_never_a_script() {
    let desk = Desk::new();
    desk.put("scoop/vscode/bin/code.cmd");
    let folders = ["scoop/vscode/bin"];
    assert!(ids(&desk.search(Os::Windows, &folders, vec![], None)).is_empty());
    let code = desk.put("scoop/vscode/Code.exe").display().to_string();
    desk.put("files/JetBrains/IntelliJ IDEA 2025.3/bin/idea64.exe");
    let idea = desk.put("files/JetBrains/IntelliJ IDEA 2026.2/bin/idea64.exe");
    desk.put("local/JetBrains/Toolbox/apps/Goland/ch-0/261.1/bin/goland64.exe");
    desk.put("local/Programs/Zed/bin/zed.exe");
    desk.put("files/Vim/vim92/gvim.exe");
    let search = desk.search(Os::Windows, &folders, vec![], None);
    assert_eq!(ids(&search), ["code", "zed", "idea", "goland", "gvim"]);
    let line = |id, spot: &Spot| line_of(&search.command(&known(id), spot).unwrap());
    let plain = file(r"\\?\C:\web app\a&b.rs", Some(4));
    assert_eq!(line("code", &plain), [&code, "--goto", r"C:\web app\a&b.rs:4"]);
    let newest = idea.display().to_string();
    assert_eq!(line("idea", &plain), [&newest, "--line", "4", r"C:\web app\a&b.rs"]);
    let share = file(r"\\?\UNC\server\web\a.rs", None);
    assert_eq!(line("code", &share), [&code, r"\\server\web\a.rs"]);
}

#[test]
fn a_folder_of_wsl_opens_from_windows_inside_its_system() {
    let desk = Desk::new();
    let code = desk.put("local/Programs/Microsoft VS Code/Code.exe").display().to_string();
    let idea = desk.put("local/Programs/IDEA/bin/idea64.exe").display().to_string();
    let search = desk.search(Os::Windows, &[], vec![], None);
    let line = |id, spot: &Spot| line_of(&search.command(&known(id), spot).unwrap());
    let place = r"\\wsl.localhost\Ubuntu-24.04\home\ana\web app";
    let uri = "vscode-remote://wsl+Ubuntu-24.04/home/ana/web%20app";
    assert_eq!(line("code", &folder(place)), [&code, "--folder-uri", uri]);
    let inside = format!(r"{place}\ñ.rs");
    let uri = format!("{uri}/%C3%B1.rs:9");
    assert_eq!(line("code", &file(&inside, Some(9))), [&code, "--goto", "--file-uri", &uri]);
    assert_eq!(line("idea", &folder(place)), [&idea, place]);
}

#[test]
fn from_inside_wsl_the_editors_of_both_sides_are_reached() {
    let desk = Desk::new();
    let script = desk.put("bin/code").display().to_string();
    let subl = desk.put("tools/subl.exe").display().to_string();
    let search = desk.search(Os::Linux, &["bin", "tools"], vec![], Some("Ubuntu"));
    assert_eq!(ids(&search), ["code", "sublime"]);
    let line = |id, spot: &Spot| search.command(&known(id), spot).map(|c| line_of(&c));
    let spot = file("/home/ana/a b.rs", Some(5));
    assert_eq!(line("code", &spot).unwrap(), [&script, "--goto", "/home/ana/a b.rs:5"]);
    let there = r"\\wsl.localhost\Ubuntu\home\ana\a b.rs:5:1";
    assert_eq!(line("sublime", &spot).unwrap(), [&subl, there]);
    let disk = file("/mnt/c/web/a.rs", Some(5));
    assert_eq!(line("sublime", &disk).unwrap(), [&subl, r"C:\web\a.rs:5:1"]);
    assert_eq!(line("sublime", &folder("/mnt/d")).unwrap(), [&subl, r"D:\"]);
    for odd in ["/home/a\"b", "/home/a\nb", r"/home/a\b", "/mnt/c/a:1"] {
        assert!(matches!(line("sublime", &file(odd, None)), Err(Trouble::BadName)), "{odd:?}");
    }
    let alone = desk.search(Os::Linux, &["tools"], vec![], None);
    assert!(ids(&alone).is_empty(), "outside WSL an .exe is nothing");
}

#[test]
fn the_folders_of_windows_are_known_from_wsl_by_its_path() {
    let path = ["/usr/bin", "/mnt/c/Users/ana/AppData/Local/Microsoft/WindowsApps"];
    let found = passing::windows_folders(&path.map(PathBuf::from));
    assert_eq!(found[0], ("{local}", "/mnt/c/Users/ana/AppData/Local".into()));
    assert_eq!(found[1].0, "{files}");
}

#[test]
fn a_program_of_the_repository_is_never_the_editor() {
    let desk = Desk::new();
    let inside = desk.put("repo/bin/code");
    fs::create_dir_all(desk.at("links")).unwrap();
    symlink(&inside, desk.at("links/code")).unwrap();
    let fences = vec![desk.at("repo")];
    let folders = ["repo/bin", "links", ".", "./bin"];
    let search = desk.search(Os::Linux, &folders, fences.clone(), None);
    assert!(ids(&search).is_empty());
    assert_eq!(search.path, [desk.at("links")]);
    let whole = inside.display().to_string();
    for program in [whole, desk.at("links/code").display().to_string()] {
        assert!(matches!(search.program(&program), Err(Trouble::Fenced { .. })), "{program}");
    }
    assert!(matches!(search.program("code"), Err(Trouble::Missing { .. })));
    for program in ["./code", "bin/code", "../code"] {
        assert!(matches!(search.program(program), Err(Trouble::Relative)), "{program}");
    }
    let good = desk.put("bin/code");
    let search = desk.search(Os::Linux, &["repo/bin", "links", "bin"], fences, None);
    assert_eq!(search.program("code").unwrap(), good, "it goes on to the next one");
    let command = search.command(&known("code"), &file("/a", None)).unwrap();
    let path = command.get_envs().find(|(name, _)| *name == "PATH").unwrap().1.unwrap();
    let kept = env::join_paths([desk.at("links"), desk.at("bin")]).unwrap();
    assert_eq!(path, kept, "nor does the editor get those folders");
    assert_eq!(command.get_current_dir(), Some(env::temp_dir().as_path()));
}

#[test]
fn a_project_that_is_the_home_folder_does_not_hide_the_editors() {
    let desk = Desk::new();
    desk.put("home/.local/bin/code");
    let search = desk.search(Os::Linux, &[], vec![desk.at("home")], None);
    assert_eq!(ids(&search), ["code"]);

    let linked = Desk::new();
    linked.put("real/.local/bin/code");
    symlink(linked.at("real"), linked.at("home")).unwrap();
    for project in ["home", "real"] {
        let search = linked.search(Os::Linux, &[], vec![linked.at(project)], None);
        assert_eq!(ids(&search), ["code"], "{project}");
    }
}

#[test]
fn a_program_of_ones_own_is_a_name_or_a_whole_path() {
    let desk = Desk::new();
    let program = desk.put("home/tools/my editor");
    let search = desk.linux(&["home/tools"]);
    let found = [" my editor ", "~/tools/my editor", program.to_str().unwrap()];
    for name in found {
        assert_eq!(search.program(name).unwrap(), program, "{name}");
    }
    for name in ["", "nada", "/no/such", desk.at("home").to_str().unwrap()] {
        assert!(matches!(search.program(name), Err(Trouble::Missing { .. })), "{name}");
    }
}

#[test]
fn on_windows_a_script_is_refused_because_it_goes_through_cmd() {
    let desk = Desk::new();
    let script = desk.put("bin/code.cmd").display().to_string();
    desk.put("bin/edit.BAT");
    let exe = desk.put("bin/other.exe");
    for (os, distro) in [(Os::Windows, None), (Os::Linux, Some("Ubuntu"))] {
        let search = desk.search(os, &["bin"], vec![], distro);
        for name in ["code", "code.cmd", "edit.BAT", &script] {
            assert!(matches!(search.program(name), Err(Trouble::Script { .. })), "{os:?} {name}");
        }
    }
    let search = desk.search(Os::Windows, &["bin"], vec![], None);
    assert_eq!(search.program("other").unwrap(), exe);
    assert_eq!(search.program("other.exe").unwrap(), exe);
}

#[test]
fn an_editor_that_is_gone_or_takes_only_files_says_so() {
    let desk = Desk::new();
    let search = desk.linux(&["bin"]);
    let gone = search.command(&known("code"), &file("/a", None));
    let name = Some("Visual Studio Code");
    assert!(matches!(gone, Err(Trouble::Gone { editor }) if editor == name));
    let unknown = search.command(&known("of the future"), &file("/a", None));
    assert!(matches!(unknown, Err(Trouble::Gone { editor: None })));
    desk.put("bin/gedit");
    let search = desk.linux(&["bin"]);
    let whole = search.command(&known("gedit"), &folder("/a"));
    assert!(matches!(whole, Err(Trouble::OnlyFiles { editor: "gedit" })));
}

#[test]
fn the_marks_of_a_command_are_filled_once() {
    let fill = |args: &[&str], path: &str, line| {
        let args: Vec<_> = args.iter().map(|arg| arg.to_string()).collect();
        let filled = filled(&args, path.as_ref(), line).into_iter();
        filled.map(|arg| arg.into_string().unwrap()).collect::<Vec<_>>()
    };
    let both = ["-g", "{path}:{line}"];
    assert_eq!(fill(&both, "/a b", Some(3)), ["-g", "/a b:3"]);
    assert_eq!(fill(&both, "/a b", None), ["-g", "/a b"]);
    assert_eq!(fill(&["+{line}", "{path}"], "/{line}{path}", Some(3)), ["+3", "/{line}{path}"]);
    assert_eq!(fill(&["+{line}", "{path}"], "/a", None), ["+1", "/a"]);
    assert_eq!(fill(&["--wait"], "/a", Some(3)), ["--wait", "/a"], "the path is never left out");
    assert_eq!(fill(&[], "/a", None), ["/a"]);
    assert_eq!(fill(&["", "$(x) `y`", "{path}"], "/a", None), ["", "$(x) `y`", "/a"]);
}

const ODD: [&str; 12] = [
    "with spaces.rs",
    "it's \"quoted\".rs",
    "line\nbreak.rs",
    "$(touch pwned)",
    "`touch pwned`",
    "; touch pwned",
    "a && touch pwned | b",
    "-n",
    "--goto=x",
    "main.rs:12",
    "{path}{line}",
    "%PATH% ñ 漢字 *?[a]",
];

#[test]
fn odd_names_reach_the_editor_as_they_are() {
    let _alone = alone();
    let desk = Desk::new();
    desk.noter("bin/code");
    let own_one = desk.noter("bin/own one").display().to_string();
    let search = desk.linux(&["bin"]);
    for name in ODD.map(OsStr::new).into_iter().chain([OsStr::from_bytes(b"not\xffutf8")]) {
        let path = desk.at("repo").join(name);
        let spot = Spot { path: &path, folder: false, line: Some(7) };
        let custom = own(&own_one, &["--at", "{line}", "{path}"]);
        let colon = name.as_encoded_bytes().contains(&b':');
        let mut goto = path.clone().into_os_string();
        goto.push(":7");
        let code: Vec<OsString> = match colon {
            true => vec![path.clone().into()],
            false => vec!["--goto".into(), goto],
        };
        let expected = vec!["--at".into(), "7".into(), path.clone().into()];
        for (choice, expected) in [(known("code"), code), (custom, expected)] {
            let command = search.command(&choice, &spot).unwrap();
            let mut running = start(command, tempfile::tempfile().unwrap()).unwrap();
            running.settle(PATIENCE).unwrap();
            let noted = fs::read(desk.at("noted")).unwrap();
            let wanted: Vec<u8> =
                expected.iter().flat_map(|arg| [arg.as_bytes(), b"\0"].concat()).collect();
            assert_eq!(noted, wanted, "{name:?}");
            fs::remove_file(desk.at("noted")).unwrap();
        }
    }
    assert!(!desk.at("pwned").exists() && !env::temp_dir().join("pwned").exists());
}

#[test]
fn an_editor_that_fails_at_once_is_told() {
    let _alone = alone();
    let desk = Desk::new();
    desk.write("bin/code", "#!/bin/sh\necho no screen >&2\nexit 3\n", 0o755);
    desk.write("bin/subl", "#!/no/such/shell\n", 0o755);
    let search = desk.linux(&["bin"]);
    let command = |id| search.command(&known(id), &file("/a", None)).unwrap();
    let errors = tempfile::NamedTempFile::new().unwrap();
    let mut running = start(command("code"), errors.reopen().unwrap()).unwrap();
    let closed = running.settle(PATIENCE);
    assert!(matches!(closed, Err(Trouble::Closed { status }) if status.code() == Some(3)));
    assert_eq!(fs::read_to_string(errors.path()).unwrap(), "no screen\n");
    let broken = start(command("sublime"), tempfile::tempfile().unwrap());
    let missing = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    assert!(matches!(broken, Err(Trouble::NotStarted { error, .. }) if missing(&error)));
}

#[test]
fn an_editor_that_stays_is_left_alone_in_its_own_group() {
    let _alone = alone();
    let desk = Desk::new();
    desk.write("bin/code", "#!/bin/sh\nexec /bin/sleep 300\n", 0o755);
    let command = desk.linux(&["bin"]).command(&known("code"), &file("/a", None)).unwrap();
    let mut running = start(command, tempfile::tempfile().unwrap()).unwrap();
    let patience = Duration::from_millis(200);
    running.settle(patience).unwrap();
    let pid = nix::unistd::Pid::from_raw(running.0.id() as i32);
    assert_eq!(nix::unistd::getpgid(Some(pid)).unwrap(), pid);
    assert_ne!(pid.as_raw(), process::id() as i32);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
    let status = running.0.wait().unwrap();
    assert_eq!(status.signal(), Some(15));
    running.end();
    assert!(nix::sys::signal::kill(pid, None).is_err(), "nothing of it is left");
}
