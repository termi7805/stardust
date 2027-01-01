use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde_json::Value;
use stardust_system::files::{self, peek};

use super::MAX_JSON_LINE;
use crate::text::{Line, Lines};

const MAX_READ: u64 = 4 << 20;
const MAX_JSON: u64 = 1 << 20;

pub struct Transcript {
    root: PathBuf,
    path: PathBuf,
    read: u64,
    lines: Lines,
}

impl Transcript {
    pub fn new(root: &Path, path: PathBuf) -> Self {
        Self { root: root.into(), path, read: 0, lines: Lines::new(MAX_JSON_LINE, false) }
    }

    pub fn news(&mut self) -> Vec<Value> {
        let bytes = read(&self.root, &self.path, self.read, MAX_READ).unwrap_or_default();
        self.read += bytes.len() as u64;
        let mut ready = vec![];
        self.lines.feed(&bytes, &mut ready);
        let json = |line| match line {
            Line::Text(line) => serde_json::from_slice(&line).ok(),
            Line::Discarded => None,
        };
        ready.into_iter().filter_map(json).collect()
    }
}

pub fn json(root: &Path, path: &Path) -> Option<Value> {
    serde_json::from_slice(&read(root, path, 0, MAX_JSON)?).ok()
}

pub fn list(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<_> =
        entries.filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.sort_unstable();
    names
}

fn read(root: &Path, path: &Path, from: u64, max: u64) -> Option<Vec<u8>> {
    if !files::real(path).ok()?.starts_with(files::real(root).ok()?) {
        return None;
    }
    let mut file = peek(path, false).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() <= from {
        return None;
    }
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = vec![];
    file.take(max).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    #[test]
    fn only_what_is_new_and_complete_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let mut transcript = Transcript::new(dir.path(), path.clone());
        assert!(transcript.news().is_empty());
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"{\"a\":1}\nroto\n{\"a\":").unwrap();
        assert_eq!(transcript.news(), [json!({ "a": 1 })]);
        assert!(transcript.news().is_empty());
        file.write_all(b"2}\n").unwrap();
        assert_eq!(transcript.news(), [json!({ "a": 2 })]);
    }

    #[cfg(unix)]
    #[test]
    fn a_transcript_never_leaves_its_folder() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(outside.path().join("a.json"), "{\"a\":1}\n").unwrap();
        let folder = dir.path().join("carpeta");
        std::os::unix::fs::symlink(outside.path(), &folder).unwrap();
        let file = dir.path().join("b.json");
        std::os::unix::fs::symlink(outside.path().join("a.json"), &file).unwrap();
        for path in [folder.join("a.json"), file] {
            assert_eq!(json(dir.path(), &path), None);
            assert!(Transcript::new(dir.path(), path).news().is_empty());
        }
        assert!(json(outside.path(), &outside.path().join("a.json")).is_some());
    }
}
