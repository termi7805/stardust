use std::{
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

use anyhow::Result;
use rusqlite::Connection;
use stardust_core::Problem;
use stardust_runtime::problem::Because;

pub fn keep(db: &Connection, path: &Path, version: u32) -> Result<()> {
    let named = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".formato-{version}{suffix}"));
        PathBuf::from(name)
    };
    let (new, journal) = (named(".a-medias"), named(".a-medias-journal"));
    let clean =
        || [&new, &journal].into_iter().filter(|p| p.exists()).try_for_each(fs::remove_file);
    let kept = clean().map_err(Into::into).and_then(|()| write(db, &new)).and_then(|()| {
        let mut n = 1;
        loop {
            let place = named(&if n == 1 { String::new() } else { format!("-{n}") });
            if !place.exists() {
                return Ok(fs::rename(&new, place)?);
            }
            if same(&new, &place)? {
                return Ok(fs::remove_file(&new)?);
            }
            n += 1;
        }
    });
    if kept.is_err() {
        let _ = clean();
    }
    kept.because(Problem::CannotCopyState)
}

fn write(db: &Connection, new: &Path) -> Result<()> {
    db.execute("VACUUM INTO ?", [new.to_str().because(Problem::BadPathText)?])?;
    Ok(File::options().write(true).open(new)?.sync_all()?)
}

fn same(a: &Path, b: &Path) -> io::Result<bool> {
    let (a, b) = (File::open(a)?, File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (BufReader::new(a).bytes(), BufReader::new(b).bytes());
    loop {
        match (a.next().transpose()?, b.next().transpose()?) {
            (None, None) => return Ok(true),
            (a, b) if a != b => return Ok(false),
            _ => {}
        }
    }
}
