use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const FOLDERS: &[&str] = &[".agents/skills", ".codex/skills"];
const MAX_DEPTH: usize = 6;
const MAX_FOLDERS: usize = 1000;
const MAX_ENTRIES: usize = 1000;
const MAX_HEAD: u64 = 64 * 1024;

const TAKEN: &[&str] = &[
    "create-statusline",
    "imagegen",
    "openai-docs",
    "review-agent",
    "skill-creator",
    "skill-installer",
];
const VARIABLES: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "SHELL",
    "PWD",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "TERM",
    "XDG_CONFIG_HOME",
];

pub struct Skill {
    pub name: String,
    pub description: String,
}

pub fn read(project: &Path) -> Vec<Skill> {
    let Ok(root) = project.canonicalize() else { return vec![] };
    let mut left: Vec<_> = FOLDERS.iter().map(|folder| (root.join(folder), 0)).collect();
    let (mut seen, mut all) = (HashSet::new(), vec![]);
    while let Some((folder, depth)) = left.pop() {
        let Ok(folder) = folder.canonicalize() else { continue };
        if !folder.starts_with(&root) || seen.len() == MAX_FOLDERS || !seen.insert(folder.clone()) {
            continue;
        }
        all.extend(skill(&folder));
        if depth == MAX_DEPTH {
            continue;
        }
        let entries = folder.read_dir().into_iter().flatten().take(MAX_ENTRIES).flatten();
        let inner = entries.filter(|e| !e.file_name().as_encoded_bytes().starts_with(b"."));
        left.extend(inner.map(|e| e.path()).filter(|p| p.is_dir()).map(|p| (p, depth + 1)));
    }
    let mut times = HashMap::new();
    for skill in &all {
        *times.entry(skill.name.clone()).or_insert(0) += 1;
    }
    all.retain(|skill| times[&skill.name] == 1 && callable(&skill.name));
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

fn callable(name: &str) -> bool {
    name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
        && !TAKEN.contains(&name)
        && !VARIABLES.iter().any(|variable| variable.eq_ignore_ascii_case(name))
}

fn skill(folder: &Path) -> Option<Skill> {
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(folder.join("SKILL.md"))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut head = vec![];
    file.take(MAX_HEAD).read_to_end(&mut head).ok()?;
    understand(&String::from_utf8_lossy(&head), folder.file_name()?)
}

fn understand(text: &str, folder: &OsStr) -> Option<Skill> {
    let mut lines = text.lines();
    lines.next().filter(|line| line.trim() == "---")?;
    let rest: Vec<_> = lines.collect();
    let head = &rest[..rest.iter().position(|line| line.trim() == "---")?];
    let name = field(head, "name").filter(|name| !name.is_empty());
    let description = field(head, "description")?;
    let valid = !description.is_empty() && !description.starts_with(['[', '{']);
    valid.then(|| Skill {
        name: name.unwrap_or_else(|| folder.to_string_lossy().into_owned()),
        description,
    })
}

fn field(head: &[&str], key: &str) -> Option<String> {
    let value = |line: &&str| line.strip_prefix(key)?.strip_prefix(':').map(str::to_owned);
    let (at, first) = head.iter().enumerate().find_map(|(at, line)| Some((at, value(line)?)))?;
    let first = Some(first.trim()).filter(|first| !first.starts_with(['>', '|']));
    let more = head[at + 1..].iter().take_while(|l| l.is_empty() || l.starts_with([' ', '\t']));
    let parts = first.into_iter().chain(more.map(|line| line.trim()));
    let text = parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if first.is_none() {
        return Some(text);
    }
    if text.starts_with('"') {
        return serde_json::from_str(&text).ok();
    }
    if let Some(quoted) = text.strip_prefix('\'') {
        return quoted.strip_suffix('\'').map(|quoted| quoted.replace("''", "'"));
    }
    let end = if text.starts_with('#') { Some(0) } else { text.find(" #") };
    Some(text[..end.unwrap_or(text.len())].trim_end().into())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use tempfile::TempDir;

    use super::*;

    fn project(skills: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (folder, head) in skills {
            write(&dir.path().join(folder), &format!("---\n{head}\n---\ncuerpo\n"));
        }
        dir
    }

    fn write(folder: &Path, text: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("SKILL.md"), text).unwrap();
    }

    fn names(project: &Path) -> Vec<String> {
        read(project).into_iter().map(|skill| skill.name).collect()
    }

    #[test]
    fn finds_the_skills_codex_loads_from_the_project() {
        let deep = ".codex/skills/1/2/3/4/5/6";
        let too_deep = format!("{deep}/7");
        let dir = project(&[
            (".agents/skills/x", "name: revisar\ndescription: d"),
            (".agents/skills/grupo/plugin", "name: git:commit\ndescription: d"),
            (".agents/skills/sin-nombre", "description: d"),
            (deep, "name: honda\ndescription: d"),
            (&too_deep, "name: muy-honda\ndescription: d"),
            (".agents/skills/.oculta", "name: oculta\ndescription: d"),
            (".agents/skills/callada", "name: callada"),
            ("skills/suelta", "name: suelta\ndescription: d"),
            (".claude/skills/otra", "name: otra\ndescription: d"),
        ]);
        write(&dir.path().join(".agents/skills/abierta"), "---\nname: abierta\ndescription: d\n");
        assert_eq!(names(dir.path()), ["git:commit", "honda", "revisar", "sin-nombre"]);
        assert!(names(&dir.path().join("skills")).is_empty());
        assert!(names(&dir.path().join("nada")).is_empty());
    }

    #[test]
    fn names_codex_would_not_load_are_left_out() {
        let dir = project(&[
            (".agents/skills/a", "name: repetida\ndescription: d"),
            (".codex/skills/b", "name: repetida\ndescription: d"),
            (".agents/skills/c", "name: skill-creator\ndescription: d"),
            (".agents/skills/d", "name: user\ndescription: d"),
            (".agents/skills/e", "name: dos palabras\ndescription: d"),
            (".agents/skills/f", "name: revisión\ndescription: d"),
            (".agents/skills/g", "name: a.b/c\ndescription: d"),
        ]);
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn links_never_leave_the_project() {
        let outside = project(&[("fuera", "name: fuera\ndescription: d")]);
        let dir = project(&[(".claude/skills/dentro", "name: dentro\ndescription: d")]);
        let skills = dir.path().join(".agents/skills");
        fs::create_dir_all(skills.join("archivo")).unwrap();
        symlink("../../.claude/skills", skills.join("propias")).unwrap();
        symlink("..", skills.join("bucle")).unwrap();
        symlink(outside.path().join("fuera"), skills.join("ajena")).unwrap();
        symlink(outside.path().join("fuera/SKILL.md"), skills.join("archivo/SKILL.md")).unwrap();
        assert_eq!(names(dir.path()), ["dentro"]);

        fs::remove_dir_all(dir.path().join(".agents")).unwrap();
        symlink(outside.path(), dir.path().join(".agents")).unwrap();
        fs::rename(outside.path().join("fuera"), outside.path().join("skills")).unwrap();
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn descriptions_are_read_however_they_are_written() {
        for (written, expected) in [
            ("Usar cuando: haga falta # nota", "Usar cuando: haga falta"),
            (r#""Dice \"hola\": así""#, r#"Dice "hola": así"#),
            ("'it''s'", "it's"),
            (">-\n  Primera\n\n  segunda\nmetadata:\n  a: b", "Primera segunda"),
            ("Una línea\n  que sigue", "Una línea que sigue"),
        ] {
            let head = format!("---\r\nname: x\nversion: 1\ndescription: {written}\n---\n");
            assert_eq!(understand(&head, OsStr::new("x")).unwrap().description, expected);
        }
        for bad in ["", "\"\"", "[a, b]", "# nota", "\"abierta"] {
            let head = format!("---\nname: x\ndescription: {bad}\n---\n");
            assert!(understand(&head, OsStr::new("x")).is_none(), "{bad}");
        }
    }
}
