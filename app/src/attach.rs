use std::{
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use stardust_core::{Failure, MAX_ATTACHED_MB, MAX_ATTACHMENTS, Problem};
use stardust_texts::t;

use tempfile::TempDir;

use crate::text::{LINE_CHARS, clean, unescaped};

const MAX_THUMBNAIL_BYTES: u64 = 10 << 20;
const PICTURES: [&str; 7] = ["png", "jpg", "jpeg", "webp", "gif", "bmp", "svg"];

#[derive(Clone, Debug)]
pub struct File {
    pub path: PathBuf,
    _pasted: Option<Rc<TempDir>>,
}

impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl File {
    fn new(path: PathBuf) -> Result<Self, Problem> {
        let name = || shown_name(&path);
        let meta = fs::metadata(&path).map_err(|_| Problem::CannotAttach { name: name() })?;
        if !meta.is_file() {
            return Err(Problem::NotAFile { name: name() });
        }
        if meta.len() > u64::from(MAX_ATTACHED_MB) << 20 {
            return Err(Problem::AttachmentTooBig { name: name(), max_mb: MAX_ATTACHED_MB });
        }
        Ok(Self { path, _pasted: None })
    }

    fn pasted(image: &Image) -> io::Result<Self> {
        let folder = tempfile::Builder::new().prefix("stardust-").tempdir()?;
        let path = folder.path().join(format!("{}.{}", t!(attach.capture), ending(image.format)));
        fs::write(&path, &image.bytes)?;
        Ok(Self { path, _pasted: Some(Rc::new(folder)) })
    }

    pub fn name(&self) -> String {
        shown_name(&self.path)
    }
}

pub fn shown_name(path: &Path) -> String {
    clean(&path.file_name().unwrap_or_default().to_string_lossy(), LINE_CHARS)
}

pub fn is_picture(path: &Path) -> bool {
    let ending = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    PICTURES.iter().any(|p| p.eq_ignore_ascii_case(ending))
        && fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_THUMBNAIL_BYTES)
}

fn ending(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

fn listed(text: &str) -> Option<Vec<PathBuf>> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let paths: Option<Vec<_>> = lines
        .map(|line| {
            let Some(path) = line.strip_prefix("file://") else {
                return Some(PathBuf::from(line))
                    .filter(|path| path.is_absolute() && path.is_file());
            };
            let path = path.strip_prefix("localhost").unwrap_or(path);
            path.starts_with('/').then(|| {
                let path = after_slash(path);
                let plain = PathBuf::from(path);
                if plain.exists() { plain } else { unescaped(path) }
            })
        })
        .collect();
    paths.filter(|paths| !paths.is_empty())
}

fn after_slash(path: &str) -> &str {
    let drive = path.strip_prefix('/').filter(|rest| rest.as_bytes().get(1) == Some(&b':'));
    drive.filter(|_| cfg!(windows)).unwrap_or(path)
}

pub fn has_files(item: &ClipboardItem) -> bool {
    item.entries.iter().any(|entry| match entry {
        ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_) => true,
        ClipboardEntry::String(text) => listed(text.text()).is_some(),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub text: String,
    pub files: Files,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files(Vec<File>);

impl Files {
    pub fn all(&self) -> &[File] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.0.iter().map(|file| file.path.clone()).collect()
    }

    pub fn remove(&mut self, ix: usize) {
        if ix < self.0.len() {
            self.0.remove(ix);
        }
    }

    fn push(&mut self, file: File) -> Result<(), Problem> {
        if self.0.contains(&file) {
            return Ok(());
        }
        if self.0.len() >= MAX_ATTACHMENTS {
            return Err(Problem::TooManyAttachments { max: MAX_ATTACHMENTS as u32 });
        }
        self.0.push(file);
        Ok(())
    }

    pub fn join(&mut self, others: Self) {
        for file in others.0 {
            let _ = self.push(file);
        }
    }

    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> Result<(), Failure> {
        let mut first = Ok(());
        for path in paths {
            let added = File::new(path).and_then(|file| self.push(file));
            first = first.and(added);
        }
        first.map_err(Failure::from)
    }

    pub fn paste(&mut self, item: &ClipboardItem) -> Result<(), Failure> {
        for entry in &item.entries {
            match entry {
                ClipboardEntry::Image(image) => {
                    let file = File::pasted(image).map_err(|e| {
                        Failure::other(e.to_string()).under(Problem::CannotKeepAttachments)
                    })?;
                    self.push(file)?;
                }
                ClipboardEntry::ExternalPaths(paths) => self.add(paths.paths().to_vec())?,
                ClipboardEntry::String(text) => {
                    self.add(listed(text.text()).unwrap_or_default())?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_files_are_told_from_text() {
        let text = |text: &str| ClipboardItem::new_string(text.into());
        for plain in ["hola", "", "/home/a.txt", "mira file:///a", "file:///a\ny más", "file://x"]
        {
            assert!(!has_files(&text(plain)), "{plain}");
        }
        assert_eq!(
            listed("file:///a%20b/%C3%B1.png\r\nfile://localhost/c\n"),
            Some(vec!["/a b/ñ.png".into(), "/c".into()])
        );

        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("uno %20 ñ.txt");
        fs::write(&odd, "").unwrap();
        let shown = odd.display();
        let address = match cfg!(windows) {
            true => format!("file:///{}", shown.to_string().replace('\\', "/")),
            false => format!("file://{shown}"),
        };
        assert_eq!(listed(&format!("{shown}\n{address}")), Some(vec![odd.clone(), odd.clone()]));
        assert!(!has_files(&text(&dir.path().display().to_string())), "una carpeta es texto");
        assert!(!has_files(&text(&format!("mira {shown}"))));
    }

    #[test]
    fn a_pasted_picture_lives_as_long_as_the_message() {
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        let mut files = Files::default();
        files.paste(&ClipboardItem::new_image(&image)).unwrap();
        files.paste(&ClipboardItem::new_image(&image)).unwrap();
        let [path, other] = &files.paths()[..] else { panic!("faltan imágenes") };
        assert_eq!(fs::read(path).unwrap(), [1, 2, 3]);
        assert!(is_picture(path) && path != other);
        let kept = files.clone();
        drop(files);
        assert!(path.exists());
        drop(kept);
        assert!(!path.exists() && !path.parent().unwrap().exists());
    }

    #[test]
    fn only_what_can_be_sent_is_added() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("a.PNG"), "a").unwrap();
        fs::write(at("b"), "bb").unwrap();
        let mut files = Files::default();
        let error = files.add([at("a.PNG"), at(""), at("b"), at("a.PNG")]).unwrap_err();
        let name = shown_name(dir.path());
        assert_eq!(error, Failure::from(Problem::NotAFile { name }));
        assert_eq!(files.paths(), [at("a.PNG"), at("b")]);
        assert!(is_picture(&at("a.PNG")) && !is_picture(&at("b")));
        let big = fs::File::options().write(true).open(at("a.PNG")).unwrap();
        big.set_len(MAX_THUMBNAIL_BYTES + 1).unwrap();
        assert!(!is_picture(&at("a.PNG")) && !is_picture(&at("nada.png")));
        assert!(files.add([at("nada")]).is_err());

        for n in 0..MAX_ATTACHMENTS {
            fs::write(at(&n.to_string()), "").unwrap();
        }
        let many = files.add((0..MAX_ATTACHMENTS).map(|n| at(&n.to_string())));
        let max = MAX_ATTACHMENTS as u32;
        assert_eq!(many, Err(Problem::TooManyAttachments { max }.into()));
        assert_eq!(files.all().len(), MAX_ATTACHMENTS);
        files.remove(0);
        assert_eq!(files.paths()[0], at("b"));
    }
}
