use std::{
    fs,
    path::{Path, PathBuf},
};

const OF_UNIX: [&str; 4] = ["linux.rs", "macos.rs", "ps.rs", "unix.rs"];
const ONLY_PLACE: &str = "system/src/process.rs";
const WITH_CONSOLE: [&str; 4] =
    ["app/src/launch.rs", "runtime/src/accounts.rs", "system/src/editor.rs", ONLY_PLACE];

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn a_program_is_only_started_with_a_console_where_it_is_meant_to() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = vec![];
    for member in ["app", "core", "daemon", "review", "runtime", "system", "texts"] {
        sources(&root.join(member).join("src"), &mut found);
    }
    let (mut raw, mut with_console) = (vec![], vec![]);
    for path in found {
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "tests.rs" || OF_UNIX.contains(&name) {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let code = text.split("\nmod tests {").next().unwrap();
        let place = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
        if code.contains("Command::new") {
            raw.push(place.clone());
        }
        if code.contains("with_console(") {
            with_console.push(place);
        }
    }
    with_console.sort();
    assert_eq!(
        raw,
        [ONLY_PLACE],
        "use `process::quiet` or, to show a console, `process::with_console`"
    );
    assert_eq!(with_console, WITH_CONSOLE);
}
