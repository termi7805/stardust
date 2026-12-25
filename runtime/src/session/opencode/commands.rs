use std::{
    fs::File,
    io::Read,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use regex::{Captures, Regex};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use stardust_core::{Engine, protocol::AgentCommand};

use crate::session::offered;

const COMMANDS: &[&str] = &[".opencode/command", ".opencode/commands"];
const SKILLS: &[&str] =
    &[".claude/skills", ".agents/skills", ".opencode/skill", ".opencode/skills"];
const SKILL: &str = "SKILL.md";
const MAX_FILE: u64 = 256 * 1024;
const MAX_ENTRIES: usize = 1000;
const MAX_DEPTH: usize = 6;
const MAX_SAMPLE: usize = 10;

static PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$(?:ARGUMENTS|([1-9][0-9]*))").expect("es válida"));
static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\[Image\s+[0-9]+\]|"[^"]*"|'[^']*'|[^\s"']+"#).expect("es válida")
});
static SHELL: LazyLock<Regex> = LazyLock::new(|| Regex::new("!`([^`]+)`").expect("es válida"));

#[derive(Debug, PartialEq)]
pub enum Prompt {
    Text(String),
    Shell(String),
}

#[derive(Debug, PartialEq)]
pub struct Expanded {
    pub prompt: Prompt,
    pub model: Option<String>,
}

struct Found {
    name: String,
    description: Option<String>,
    kind: Kind,
}

enum Kind {
    Command { template: String, model: Option<String> },
    Skill { title: String, content: String, folder: PathBuf, whole: bool },
}

pub fn offer(root: &Path, engine: &Engine) -> Vec<AgentCommand> {
    let found = find(root, engine);
    let own = found.iter().map(|one| (&one.name[..], one.description.as_deref()));
    offered('/', [("compact", Some("Compact the session"))].into_iter().chain(own))
}

pub fn expand(root: &Path, engine: &Engine, said: &str) -> Option<Expanded> {
    let said = said.trim_end();
    let (name, arguments) = said.split_once(char::is_whitespace).unwrap_or((said, ""));
    let name = name.strip_prefix('/')?;
    let one = find(root, engine).into_iter().find(|one| one.name == name)?;
    Some(match one.kind {
        Kind::Command { template, model } => {
            Expanded { prompt: resolve(&fill(&template, arguments.trim())), model }
        }
        Kind::Skill { title, content, folder, whole } => {
            let files = if whole { sample(root, &folder) } else { String::new() };
            let folder = root.join(folder);
            let text = format!(
                "<skill_content name=\"{title}\">\n# Skill: {title}\n\n{content}\n\n\
                 Base directory for this skill: {}\n\
                 Relative paths in this skill (e.g., scripts/, reference/) are relative to this \
                 base directory.\nNote: file list is sampled.\n\n\
                 <skill_files>\n{files}</skill_files>\n</skill_content>\n\n{said}",
                folder.display()
            );
            Expanded { prompt: Prompt::Text(text), model: None }
        }
    })
}

fn find(root: &Path, engine: &Engine) -> Vec<Found> {
    let mut found: Vec<Found> = vec![];
    let mut add = |one: Found| match found.iter_mut().find(|other| other.name == one.name) {
        Some(other) => *other = one,
        None => found.push(one),
    };
    for folder in SKILLS {
        for path in files(root, Path::new(folder)) {
            let whole = path.file_name().is_some_and(|name| name == SKILL);
            let flat = path.extension().is_some_and(|e| e == "md")
                && path.parent() == Some(Path::new(folder))
                && folder.starts_with(".opencode");
            if whole || flat {
                skill(root, path, whole).into_iter().for_each(&mut add);
            }
        }
    }
    for folder in COMMANDS {
        for path in files(root, Path::new(folder)) {
            command(root, folder, &path, engine).into_iter().for_each(&mut add);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn command(root: &Path, folder: &str, path: &Path, engine: &Engine) -> Option<Found> {
    let name = path.strip_prefix(folder).ok()?.to_str()?.strip_suffix(".md")?.to_owned();
    let text = read(root, path)?;
    let (fields, template) = split(&text);
    let field = |key: &str| value(&fields, key);
    let apart = ["subtask", "subagent"].iter().any(|key| field(key).is_some_and(|v| v != "false"));
    if apart || field("agent").is_some_and(|agent| agent != "build") {
        return None;
    }
    let model = field("model").map(str::to_owned);
    if let Some(model) = &model {
        let provider = |model: &str| model.split_once('/').map(|(provider, _)| provider.to_owned());
        let own = engine.model.as_deref().and_then(provider);
        if own.is_none() || provider(model) != own {
            return None;
        }
    }
    let description = field("description").map(Into::into);
    Some(Found { name, description, kind: Kind::Command { template: template.into(), model } })
}

fn skill(root: &Path, path: PathBuf, whole: bool) -> Option<Found> {
    let text = read(root, &path)?;
    let (fields, content) = split(&text);
    let folder = path.parent()?.to_owned();
    let name = if whole { folder.file_name() } else { path.file_stem() };
    let name = name?.to_str()?.to_owned();
    let title = value(&fields, "name").unwrap_or(&name).to_owned();
    let description = value(&fields, "description").map(Into::into);
    Some(Found {
        name,
        description,
        kind: Kind::Skill { title, content: content.into(), folder, whole },
    })
}

fn sample(root: &Path, folder: &Path) -> String {
    let mut all = files(root, folder);
    all.retain(|path| path.file_name().is_some_and(|name| name != SKILL));
    let all = all.iter().take(MAX_SAMPLE);
    all.map(|path| format!("<file>{}</file>\n", root.join(path).display())).collect()
}

fn fill(template: &str, arguments: &str) -> String {
    let words: Vec<_> = WORD
        .find_iter(arguments)
        .map(|word| {
            let word = word.as_str();
            let word = word.strip_prefix(['"', '\'']).unwrap_or(word);
            word.strip_suffix(['"', '\'']).unwrap_or(word)
        })
        .collect();
    let number = |found: &Captures| found.get(1).map(|n| n.as_str().parse().unwrap_or(usize::MAX));
    let last = PLACE.captures_iter(template).filter_map(|found| number(&found)).max();
    let filled = PLACE.replace_all(template, |found: &Captures| match number(found) {
        None => arguments.to_owned(),
        Some(n) if n > words.len() => String::new(),
        Some(n) if Some(n) == last => words[n - 1..].join(" "),
        Some(n) => words[n - 1].to_owned(),
    });
    let unused = last.is_none() && !template.contains("$ARGUMENTS") && !arguments.is_empty();
    let filled = if unused { format!("{filled}\n\n{arguments}") } else { filled.into_owned() };
    filled.trim().to_owned()
}

fn resolve(text: &str) -> Prompt {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let (mut script, mut from) = (String::from("cat\n"), 0);
    for found in SHELL.captures_iter(text) {
        let whole = found.get(0).expect("es la coincidencia");
        script += &format!("printf %s {}\n", quoted(&text[from..whole.start()]));
        script += &format!("\"$SHELL\" -c {} 2>&1 </dev/null\n", quoted(&found[1]));
        from = whole.end();
    }
    if from == 0 {
        return Prompt::Text(text.into());
    }
    script += &format!("printf %s {}\n", quoted(&text[from..]));
    Prompt::Shell(script)
}

fn split(text: &str) -> (Vec<(String, String)>, &str) {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim_end() != "---" {
        return (vec![], text.trim());
    }
    let (mut at, mut fields) = (first.len(), Vec::<(String, String)>::new());
    for line in lines {
        at += line.len();
        if line.trim_end() == "---" {
            return (fields, text[at..].trim());
        }
        match line.split_once(':') {
            Some((key, value)) if !line.starts_with(char::is_whitespace) => {
                fields.push((key.trim().into(), value.trim().into()));
            }
            _ => {
                if let Some((_, value)) = fields.last_mut() {
                    value.push(' ');
                    value.push_str(line.trim());
                }
            }
        }
    }
    (vec![], text.trim())
}

fn value<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    let value = fields.iter().rev().find(|(name, _)| name == key)?.1.as_str();
    for quote in ['"', '\''] {
        if let Some((inside, _)) = value.strip_prefix(quote).and_then(|v| v.rsplit_once(quote)) {
            return Some(inside).filter(|v| !v.is_empty());
        }
    }
    let value = value.split(" #").next().unwrap_or_default();
    let block = [">-", ">+", ">", "|-", "|+", "|"];
    let value = block.iter().find_map(|mark| value.strip_prefix(mark)).unwrap_or(value).trim();
    Some(value).filter(|v| !v.is_empty())
}

fn open(root: &Path, path: &Path, flags: OFlags) -> Option<File> {
    let flags = flags | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let root =
        openat2(CWD, root, OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::empty());
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
    openat2(root.ok()?, path, flags, Mode::empty(), inside).ok().map(File::from)
}

fn read(root: &Path, path: &Path) -> Option<String> {
    let file = open(root, path, OFlags::empty())?;
    file.metadata().ok().filter(|meta| meta.is_file() && meta.len() <= MAX_FILE)?;
    let mut text = String::new();
    file.take(MAX_FILE).read_to_string(&mut text).ok()?;
    (!text.contains('\0')).then_some(text)
}

fn files(root: &Path, folder: &Path) -> Vec<PathBuf> {
    let (mut found, mut left) = (vec![], MAX_ENTRIES);
    walk(root, folder, MAX_DEPTH, &mut left, &mut found);
    found.sort();
    found
}

fn walk(root: &Path, folder: &Path, depth: usize, left: &mut usize, found: &mut Vec<PathBuf>) {
    let Some(opened) = open(root, folder, OFlags::DIRECTORY) else { return };
    let entries = std::fs::read_dir(format!("/proc/self/fd/{}", opened.as_raw_fd()));
    for entry in entries.into_iter().flatten().flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let path = folder.join(entry.file_name());
        if open(root, &path, OFlags::DIRECTORY).is_none() {
            found.push(path);
        } else if depth > 0 && entry.file_name() != ".git" && entry.file_name() != "node_modules" {
            walk(root, &path, depth - 1, left, found);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use stardust_core::Backend;
    use tempfile::TempDir;

    use super::*;

    fn project(all: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in all {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn engine() -> Engine {
        Engine::new(Backend::Opencode, Some("uno/m"))
    }

    fn names(root: &Path) -> Vec<String> {
        offer(root, &engine()).into_iter().map(|command| command.name).collect()
    }

    #[test]
    fn arguments_are_placed_like_opencode_does() {
        let several = r#"uno=ana maria resto=b c todo="ana maria" b c"#;
        for (template, arguments, expected) in [
            ("uno=$1 resto=$2 todo=$ARGUMENTS", r#""ana maria" b c"#, several),
            ("sin hueco", "x y", "sin hueco\n\nx y"),
            ("sin hueco", "", "sin hueco"),
            ("$1 y $3.", "a", "a y ."),
            ("$ARGUMENTS", "$1 $ARGUMENTS", "$1 $ARGUMENTS"),
        ] {
            assert_eq!(fill(template, arguments), expected, "{template}");
        }
    }

    #[test]
    fn only_what_works_is_offered() {
        let dir = project(&[
            (".opencode/command/saluda.md", "---\ndescription: 'Saluda: a alguien'\n---\nhola"),
            (".opencode/commands/git/nota.md", "nota"),
            (".opencode/command/tarea.md", "---\nsubtask: true\n---\nx"),
            (".opencode/command/plan.md", "---\nagent: plan\n---\nx"),
            (".opencode/command/ajeno.md", "---\nmodel: dos/m\n---\nx"),
            (".opencode/command/propio.md", "---\nmodel: uno/n#low\nsubtask: false\n---\nx"),
            (".opencode/skills/suelta.md", "---\ndescription: >\n  en dos\n  líneas\n---\nx"),
            (".claude/skills/clau/SKILL.md", "x"),
            (".claude/skills/suelta2.md", "x"),
            (".claude/commands/claude.md", "x"),
        ]);
        let commands = dir.path().join(".opencode/command");
        let outside = project(&[("clave.md", "SECRETO")]);
        symlink(outside.path().join("clave.md"), commands.join("fuera.md")).unwrap();
        symlink(outside.path(), commands.join("fuera")).unwrap();
        symlink("saluda.md", commands.join("dentro.md")).unwrap();
        fs::write(commands.join("grande.md"), "x".repeat(MAX_FILE as usize + 1)).unwrap();

        let expected =
            ["/compact", "/clau", "/dentro", "/git/nota", "/propio", "/saluda", "/suelta"];
        assert_eq!(names(dir.path()), expected);
        let all = offer(dir.path(), &engine());
        let about = |name: &str| all.iter().find(|c| c.name == name).unwrap().description.clone();
        assert_eq!(about("/saluda").unwrap(), "Saluda: a alguien");
        assert_eq!(about("/suelta").unwrap(), "en dos líneas");

        let expand = |said: &str| expand(dir.path(), &engine(), said);
        assert_eq!(expand("/propio").unwrap().model.as_deref(), Some("uno/n#low"));
        for text in ["/tarea x", "/fuera", "/fuera/clave", "/init", " /saluda", "hola", ""] {
            assert_eq!(expand(text), None, "{text}");
        }
        assert_eq!(names(outside.path()), ["/compact"]);
    }

    #[test]
    fn folders_that_loop_end_soon() {
        let dir = project(&[(".opencode/command/a.md", "x")]);
        for i in 0..40 {
            symlink(".", dir.path().join(format!(".opencode/command/z{i}"))).unwrap();
        }
        assert!(files(dir.path(), Path::new(COMMANDS[0])).len() <= MAX_ENTRIES);
    }

    #[test]
    fn a_skill_reaches_the_model_like_in_opencode() {
        let dir = project(&[
            (".agents/skills/mia/SKILL.md", "---\nname: Mía\n---\nCUERPO $ARGUMENTS\n"),
            (".agents/skills/mia/guias/a.txt", ""),
        ]);
        let expanded = expand(dir.path(), &engine(), "/mia con esto").unwrap();
        let folder = dir.path().join(".agents/skills/mia");
        let folder = folder.display();
        let expected = format!(
            "<skill_content name=\"Mía\">\n# Skill: Mía\n\nCUERPO $ARGUMENTS\n\n\
             Base directory for this skill: {folder}\nRelative paths in this skill (e.g., \
             scripts/, reference/) are relative to this base directory.\nNote: file list is \
             sampled.\n\n<skill_files>\n<file>{folder}/guias/a.txt</file>\n</skill_files>\n\
             </skill_content>\n\n/mia con esto"
        );
        assert_eq!(expanded, Expanded { prompt: Prompt::Text(expected), model: None });
    }

    #[test]
    fn shell_pieces_wait_for_the_sandbox() {
        let expected = r#"cat
printf %s 'it'\''s '
"$SHELL" -c 'echo '\''a'\''' 2>&1 </dev/null
printf %s ' fin'
"#;
        assert_eq!(resolve("it's !`echo 'a'` fin"), Prompt::Shell(expected.into()));
        assert_eq!(resolve("sin `nada`!"), Prompt::Text("sin `nada`!".into()));
    }
}
