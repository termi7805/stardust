use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::Duration,
};

use tempfile::TempDir;

use super::*;

struct Desk {
    dir: TempDir,
}

const BLOCKING: &str = r#"{"format":1,"title":"t","notes":[],"verdict":"blocking","complete":true,
    "findings":[{"severity":"high","blocks":true,"name":"Key","text":"A key.","fix":"Out.",
    "places":[{"path":"a.rs","line":1,"removed":false}]}]}"#;
const SETTINGS: &str = r#"{"format":1,"file":"stardome.toml","default":{"exists":false}}"#;

impl Desk {
    fn new(rules: bool) -> Self {
        let desk = Self { dir: tempfile::tempdir().unwrap() };
        fs::create_dir(desk.repo()).unwrap();
        fs::write(desk.repo().join("a.rs"), "x\n").unwrap();
        if rules {
            fs::write(desk.repo().join("stardome.toml"), "").unwrap();
        }
        for args in [&["init", "-q", "-b", "main"][..], &["add", "."], &["commit", "-qm", "x"]] {
            let who = ["-c", "user.name=a", "-c", "user.email=a@a", "-c", "commit.gpgsign=false"];
            let done = Command::new("git").args(who).args(args).current_dir(desk.repo()).status();
            assert!(done.unwrap().success());
        }
        desk
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn judge(&self, check: &str, code: u8, settings: &str) -> Result<Review, Trouble> {
        let program = self.dir.path().join("stardome");
        let body = format!(
            "#!/bin/sh\nif [ \"$1\" = settings ]; then\ncat <<'E'\n{settings}\nE\nexit 0\nfi\n\
             cat <<'E'\n{check}\nE\nexit {code}\n"
        );
        let draft = program.with_extension("draft");
        fs::write(&draft, body).unwrap();
        fs::set_permissions(&draft, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Command::new("cp").args([&draft, &program]).status().unwrap().success());
        let limit = Duration::from_secs(30);
        judge_with(&program, &self.repo(), "main", None, limit, &AtomicBool::new(false))
    }
}

fn blocks(review: &Review) -> Vec<bool> {
    review.findings.iter().map(|finding| finding.blocks).collect()
}

#[test]
fn only_what_the_project_chose_blocks() {
    assert_eq!(blocks(&Desk::new(true).judge(BLOCKING, 1, SETTINGS).unwrap()), [true]);
    let free = Desk::new(false);
    assert_eq!(blocks(&free.judge(BLOCKING, 1, SETTINGS).unwrap()), [false], "es un aviso");
    let personal = SETTINGS.replace("false", "true");
    assert_eq!(blocks(&free.judge(BLOCKING, 1, &personal).unwrap()), [true]);
}

#[test]
fn rules_that_cannot_be_read_are_not_taken_for_none() {
    for settings in ["", "{}", r#"{"format":2,"file":"stardome.toml"}"#] {
        let told = Desk::new(false).judge(BLOCKING, 1, settings);
        assert_eq!(told, Err(Trouble::OtherFormat), "{settings}");
    }
    let outside = tempfile::tempdir().unwrap();
    assert!(git::has(outside.path(), "main", "stardome.toml").is_err());
    let desk = Desk::new(true);
    assert_eq!(git::has(&desk.repo(), "main", "stardome.toml"), Ok(true));
    assert_eq!(git::has(&desk.repo(), "main", "other.toml"), Ok(false));
    assert!(git::has(&desk.repo(), "nope", "stardome.toml").is_err());
}

#[test]
fn a_block_without_its_finding_is_trouble() {
    let from = BLOCKING.find("[{\"severity").unwrap();
    let hidden = format!("{}[]}}", &BLOCKING[..from]);
    let told = Desk::new(true).judge(&hidden, 1, SETTINGS);
    assert!(matches!(told, Err(Trouble::Failed(_))), "{told:?}");
    assert!(Desk::new(false).judge(&hidden, 1, SETTINGS).is_ok());
    let missing = Path::new("/nowhere/stardome");
    let go = AtomicBool::new(false);
    let desk = Desk::new(true);
    assert!(judge_with(missing, &desk.repo(), "main", None, SHORT, &go).is_err());
}

#[test]
fn an_incomplete_verdict_is_never_whole() {
    let cut = BLOCKING.replace("\"blocking\"", "\"incomplete\"");
    assert!(!Desk::new(true).judge(&cut, 3, SETTINGS).unwrap().whole);
}

#[test]
fn rules_that_an_agent_has_just_written_do_not_count() {
    let desk = Desk::new(false);
    fs::write(desk.repo().join("stardome.toml"), "").unwrap();
    assert_eq!(blocks(&desk.judge(BLOCKING, 1, SETTINGS).unwrap()), [false]);
}

#[test]
fn who_made_the_change_is_only_told_to_a_stardome_that_understands_it() {
    use stardust_core::Backend;
    let desk = Desk::new(true);
    let (program, told) = (desk.dir.path().join("stardome"), desk.dir.path().join("told"));
    let author = Author::new(Backend::Codex, Some("m"));
    let limit = Duration::from_secs(30);
    let cases = [
        (r#"{"historyFormat":1}"#, Some(&author), " --agent=codex --model=m"),
        (r#"{"historyFormat":1}"#, None, ""),
        ("{}", Some(&author), ""),
    ];
    for (info, by, expected) in cases {
        desk.judge(BLOCKING, 1, SETTINGS).unwrap();
        let old = fs::read_to_string(&program).unwrap();
        let extra = format!(
            "#!/bin/sh\n[ \"$1\" = info ] && echo '{info}' && exit 0\n\
             [ \"$1\" = check ] && echo \"$*\" > '{}'\n",
            told.display()
        );
        let draft = program.with_extension("draft");
        fs::write(&draft, old.replacen("#!/bin/sh\n", &extra, 1)).unwrap();
        assert!(Command::new("cp").args([&draft, &program]).status().unwrap().success());
        let go = AtomicBool::new(false);
        judge_with(&program, &desk.repo(), "main", by, limit, &go).unwrap();
        let words = fs::read_to_string(&told).unwrap();
        assert_eq!(words.trim_end().split_once("--base main").unwrap().1, expected, "{info}");
    }
}
