use std::{
    cmp::Reverse,
    collections::HashSet,
    env,
    env::consts::EXE_EXTENSION,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{files, home, process::is_program};

const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];
const MORE: [&str; 6] =
    [".asdf/shims", ".local/share/mise/shims", "Library/pnpm", ".deno/bin", "go/bin", "bin"];
const MACPORTS: &str = "/opt/local/bin";
const HOPS: usize = 5;

pub fn path() -> OsString {
    completed().unwrap_or_else(|| env::var_os("PATH").unwrap_or_default())
}

pub fn completed() -> Option<OsString> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let inherited = env::var_os("PATH").filter(|path| !path.is_empty());
    let inherited = inherited.unwrap_or_else(|| "/usr/bin:/bin".into());
    let home = home().ok()?;
    Some(whole(&files::real(&home).unwrap_or(home), &inherited))
}

pub fn command(program: impl AsRef<Path>) -> Command {
    let program = program.as_ref();
    let Some(path) = completed() else { return Command::new(program) };
    let mut command = match find(program, env::split_paths(&path)) {
        Some(found) => Command::new(found),
        None => Command::new(program),
    };
    command.env("PATH", path);
    command
}

pub fn complete(command: &mut Command) {
    if let Some(path) = completed() {
        command.env("PATH", path);
    }
}

pub fn whole(home: &Path, inherited: &OsStr) -> OsString {
    let own = env::split_paths(inherited);
    let known = chosen_node(home).into_iter().chain(all_places(home));
    let known = known.filter(|place| !is_of_system(place) && place.is_dir());
    let all = match is_bare(inherited) {
        true => unique(known.chain(own)),
        false => unique(own.chain(known)),
    };
    env::join_paths(all).unwrap_or_else(|_| inherited.into())
}

fn is_of_system(place: &Path) -> bool {
    SYSTEM.iter().any(|folder| place == Path::new(folder))
}

pub fn is_bare(path: &OsStr) -> bool {
    env::split_paths(path).all(|place| is_of_system(&place))
}

fn all_places(home: &Path) -> Vec<PathBuf> {
    let mut places = places(home, OsStr::new(""));
    places.extend(MORE.map(|place| home.join(place)));
    places.push(MACPORTS.into());
    places
}

pub fn places(home: &Path, inherited: &OsStr) -> Vec<PathBuf> {
    let mut places = Vec::new();
    if cfg!(target_os = "macos") {
        places.extend([
            home.join(".local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/opt/homebrew/sbin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            home.join(".opencode/bin"),
            home.join(".bun/bin"),
            home.join(".cargo/bin"),
            home.join(".volta/bin"),
            home.join(".npm-global/bin"),
        ]);
    } else if cfg!(windows) {
        places.push(home.join(r".local\bin"));
        if let Some(appdata) = env::var_os("APPDATA") {
            places.push(PathBuf::from(appdata).join("npm"));
        } else {
            places.push(home.join(r"AppData\Roaming\npm"));
        }
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            places.push(local.join("Programs"));
            places.push(local.join(r"Microsoft\WinGet\Links"));
            places.push(local.join(r"Programs\Git\cmd"));
        }
        places.extend([
            home.join(r".opencode\bin"),
            home.join(r".bun\bin"),
            home.join(r".cargo\bin"),
            home.join(r".volta\bin"),
            home.join(r"scoop\shims"),
            PathBuf::from(r"C:\Program Files\nodejs"),
            PathBuf::from(r"C:\Program Files\Git\cmd"),
        ]);
    } else {
        places.extend([
            home.join(".local/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            home.join(".opencode/bin"),
            home.join(".bun/bin"),
        ]);
    }
    places.extend(env::split_paths(inherited).filter(|place| place.is_absolute()));
    if cfg!(target_os = "macos") {
        places.extend(node_places(home));
    }
    unique(places)
}

pub fn unique(places: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    places.into_iter().filter(|place| seen.insert(place.clone())).collect()
}

fn version(name: &str) -> Vec<u32> {
    name.trim_start_matches('v').split('.').map_while(|part| part.parse().ok()).collect()
}

fn versions(folder: &Path) -> Vec<(Vec<u32>, PathBuf)> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries
        .map(|entry| (version(&entry.file_name().to_string_lossy()), entry.path()))
        .collect();
    all.sort_by_key(|(version, _)| Reverse(version.clone()));
    all
}

fn node_places(home: &Path) -> Vec<PathBuf> {
    let all = [
        (".nvm/versions/node", "bin"),
        (".local/share/fnm/node-versions", "installation/bin"),
        ("Library/Application Support/fnm/node-versions", "installation/bin"),
    ];
    let found = all.iter().flat_map(|(folder, programs)| {
        versions(&home.join(folder)).into_iter().map(move |(_, folder)| folder.join(programs))
    });
    found.collect()
}

fn chosen_node(home: &Path) -> Option<PathBuf> {
    let fnm = [".local/share/fnm", "Library/Application Support/fnm"];
    let fnm = fnm.map(|folder| home.join(folder).join("aliases/default"));
    let fnm = || fnm.iter().find_map(|link| Some(files::real(link).ok()?.join("bin")));
    nvm_default(&home.join(".nvm")).or_else(fnm)
}

fn nvm_default(nvm: &Path) -> Option<PathBuf> {
    let named = |name: &str| {
        let text = fs::read_to_string(nvm.join("alias").join(name)).ok()?;
        Some(text.trim().to_owned()).filter(|name| !name.is_empty() && !name.contains(".."))
    };
    let mut wanted = named("default")?;
    for _ in 0..HOPS {
        let Some(next) = named(&wanted) else { break };
        wanted = next;
    }
    let newest = ["node", "stable"].contains(&wanted.as_str());
    let wanted = version(&wanted);
    let mut all = versions(&nvm.join("versions/node")).into_iter();
    let (_, folder) =
        all.find(|(has, _)| newest || !wanted.is_empty() && has.starts_with(&wanted))?;
    Some(folder.join("bin"))
}

pub fn in_terminal(name: &str) -> bool {
    let inherited = env::var_os("PATH").unwrap_or_default();
    if holds(name, env::split_paths(&inherited)) {
        return true;
    }
    match home() {
        Ok(home) if cfg!(target_os = "macos") && is_bare(&inherited) => {
            let shell = env::var("SHELL").unwrap_or_default();
            holds(name, terminal_places(&home, &shell, Path::new("/etc")))
        }
        _ => false,
    }
}

fn holds(name: &str, places: impl IntoIterator<Item = PathBuf>) -> bool {
    find(&Path::new(name).with_extension(EXE_EXTENSION), places).is_some()
}

fn find(program: &Path, places: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let files = places.into_iter().map(|place| place.join(program));
    files.into_iter().find(|file| file.metadata().is_ok_and(|meta| is_program(&meta)))
}

fn terminal_places(home: &Path, shell: &str, settings: &Path) -> Vec<PathBuf> {
    let more = fs::read_dir(settings.join("paths.d")).into_iter().flatten().flatten();
    let lists = [settings.join("paths")].into_iter().chain(more.map(|entry| entry.path()));
    let lists: Vec<_> = lists.filter_map(|file| fs::read_to_string(file).ok()).collect();
    let listed = lists.iter().flat_map(|list| list.lines()).map(|line| line.trim().into());
    let told = startup(home, shell);
    let told = all_places(home).into_iter().filter(|place| mentions(&told, home, place));
    unique(listed.chain(told)).into_iter().filter(|place| place.is_absolute()).collect()
}

fn startup(home: &Path, shell: &str) -> String {
    let zsh = [".zshenv", ".zprofile", ".zshrc", ".zlogin"];
    let bash = [".bash_profile", ".bash_login", ".profile", ".bashrc"];
    let fish = [".config/fish/config.fish", ".config/fish/fish_variables"];
    let files: Vec<&str> = match Path::new(shell).file_name().and_then(OsStr::to_str) {
        Some("zsh") => zsh.to_vec(),
        Some("bash" | "sh") => bash.to_vec(),
        Some("fish") => fish.to_vec(),
        _ => [&zsh[..], &bash, &fish].concat(),
    };
    let texts = files.iter().filter_map(|file| fs::read(home.join(file)).ok());
    let text: Vec<_> =
        texts.map(|text| String::from_utf8_lossy(&text).replace("\\x2e", ".")).collect();
    let text = text.join("\n");
    let lines = text.lines().filter(|line| !line.trim_start().starts_with('#'));
    lines.collect::<Vec<_>>().join("\n")
}

fn mentions(text: &str, home: &Path, place: &Path) -> bool {
    let whole = place.to_string_lossy().into_owned();
    let mut names = vec![whole];
    if let Ok(rest) = place.strip_prefix(home) {
        let rest = rest.to_string_lossy();
        names.extend(
            ["~", "$HOME", "${HOME}", "$HOME\"", "${HOME}\""].map(|h| format!("{h}/{rest}")),
        );
    }
    names.iter().any(|name| {
        text.match_indices(name).any(|(at, _)| {
            let rest = &text[at + name.len()..];
            let goes_on = |c: char| c.is_alphanumeric() || "-_./".contains(c);
            !rest.starts_with(goes_on)
                || rest.starts_with("/env")
                || rest.starts_with("/brew shellenv")
        })
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    const FINDER: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

    fn home_with(versions: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = files::real(dir.path()).unwrap();
        for version in versions {
            fs::create_dir_all(home.join(".nvm/versions/node").join(version).join("bin")).unwrap();
        }
        (dir, home)
    }

    fn node(home: &Path, version: &str) -> PathBuf {
        home.join(".nvm/versions/node").join(version).join("bin")
    }

    #[test]
    fn the_newest_node_goes_first() {
        let (_dir, home) = home_with(&["v9.1.0", "v22.20.0", "v22.3.1"]);
        let expected = ["v22.20.0", "v22.3.1", "v9.1.0"].map(|v| node(&home, v));
        assert_eq!(node_places(&home), expected);
    }

    #[test]
    fn the_node_that_the_person_chose_is_used() {
        let (_dir, home) = home_with(&["v9.1.0", "v20.4.0", "v22.3.1"]);
        assert_eq!(chosen_node(&home), None);
        let alias = home.join(".nvm/alias");
        fs::create_dir_all(alias.join("lts")).unwrap();
        fs::write(alias.join("lts/*"), "lts/iron\n").unwrap();
        fs::write(alias.join("lts/iron"), "v20.4.0\n").unwrap();
        for (name, version) in [("lts/*", "v20.4.0"), ("9", "v9.1.0"), ("node", "v22.3.1")] {
            fs::write(alias.join("default"), format!("{name}\n")).unwrap();
            assert_eq!(chosen_node(&home), Some(node(&home, version)), "{name}");
        }
        for name in ["system", "18", "../../x", "default"] {
            fs::write(alias.join("default"), name).unwrap();
            assert_eq!(chosen_node(&home), None, "{name}");
        }
        let fnm = home.join(".local/share/fnm");
        let installed = fnm.join("node-versions/v20.4.0/installation");
        fs::create_dir_all(installed.join("bin")).unwrap();
        fs::create_dir(fnm.join("aliases")).unwrap();
        symlink(&installed, fnm.join("aliases/default")).unwrap();
        assert_eq!(chosen_node(&home), Some(installed.join("bin")));
    }

    #[test]
    fn the_path_of_finder_is_completed_and_the_one_of_a_terminal_keeps_its_order() {
        let (_dir, home) = home_with(&["v20.4.0", "v22.3.1"]);
        let go = home.join("go/bin");
        fs::create_dir_all(&go).unwrap();
        fs::create_dir_all(home.join(".nvm/alias")).unwrap();
        fs::write(home.join(".nvm/alias/default"), "20").unwrap();
        let split = |path: &OsStr| env::split_paths(path).collect::<Vec<_>>();
        let found = split(&whole(&home, FINDER.as_ref()));
        assert_eq!(found[0], node(&home, "v20.4.0"));
        assert!(found.contains(&go) && !found.contains(&home.join(".bun/bin")));
        assert_eq!(found[found.len() - 4..], SYSTEM.map(PathBuf::from));
        let terminal = format!("/mine:{FINDER}:/last");
        let found = split(&whole(&home, terminal.as_ref()));
        assert_eq!(found[..6], split(terminal.as_ref()));
        assert!(found[6..].contains(&go));
    }

    #[test]
    fn only_a_runnable_program_counts() {
        let dir = tempfile::tempdir().unwrap();
        let places = [PathBuf::from("/no-existe"), dir.path().into()];
        let found = || holds("stardust", places.clone());
        let program = dir.path().join("programa");
        assert!(!found());
        fs::write(&program, "").unwrap();
        symlink(&program, dir.path().join("stardust")).unwrap();
        assert!(!found());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(found());
        fs::remove_file(&program).unwrap();
        assert!(!found());
    }

    #[test]
    fn a_folder_is_in_the_terminal_when_the_system_or_the_shell_say_so() {
        let (_dir, home) = home_with(&[]);
        let settings = home.join("etc");
        fs::create_dir_all(settings.join("paths.d")).unwrap();
        fs::write(settings.join("paths"), "/usr/local/bin\n/usr/bin\n").unwrap();
        fs::write(settings.join("paths.d/tool"), "/opt/tool/bin\n").unwrap();
        let local = home.join(".local/bin");
        let has = |shell: &str, place: &Path| {
            terminal_places(&home, shell, &settings).iter().any(|found| found == place)
        };
        assert!(has("/bin/zsh", Path::new("/opt/tool/bin")));
        for (line, expected) in [
            ("export PATH=\"$HOME/.local/bin:$PATH\"", true),
            ("  path=(~/.local/bin $path)", true),
            (". \"$HOME/.local/bin/env\"", true),
            ("export PATH=\"$HOME\"/.local/bin:$PATH", true),
            ("# export PATH=\"$HOME/.local/bin:$PATH\"", false),
            ("alias x=~/.local/bin/x", false),
            ("export PATH=/other/.local/bin:$PATH", false),
            ("export PATH=~/.local/binary:$PATH", false),
        ] {
            fs::write(home.join(".zshrc"), line).unwrap();
            assert_eq!(has("/bin/zsh", &local), expected, "{line}");
            assert_eq!(has("", &local), expected, "{line}");
            assert!(!has("/bin/bash", &local));
        }
        fs::create_dir_all(home.join(".config/fish")).unwrap();
        let set = format!("SETUVAR fish_user_paths:{}/\\x2elocal/bin\n", home.display());
        fs::write(home.join(".config/fish/fish_variables"), set).unwrap();
        assert!(has("/opt/homebrew/bin/fish", &local));
    }
}
