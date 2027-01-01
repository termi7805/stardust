use std::{path::Path, process::Command, sync::atomic::AtomicBool, time::Duration};

use serde::Deserialize;
use stardust_system::files;
use stardust_texts::t;

use crate::{
    Author, FORMAT, LIMIT, Review, Trouble, author::offers_until, failed, git, locale, program,
    refused, run_until,
};

const SHORT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
struct Chosen {
    format: Option<u32>,
    file: String,
    default: Option<Personal>,
}

#[derive(Deserialize)]
struct Personal {
    exists: bool,
}

pub fn decided(program: &Path, folder: &Path, base: &str) -> Result<bool, Trouble> {
    decided_until(program, folder, base, &AtomicBool::new(false))
}

fn decided_until(
    program: &Path,
    folder: &Path,
    base: &str,
    stop: &AtomicBool,
) -> Result<bool, Trouble> {
    let mut command = Command::new(program);
    command.arg("settings").current_dir(folder).env("LC_ALL", locale());
    let (status, answer, errors) = run_until(command, SHORT, stop).map_err(failed)?;
    if !status.success() {
        return Err(refused(&errors));
    }
    let told = serde_json::from_slice(&answer).ok();
    let known = told.filter(|told: &Chosen| told.format.is_none_or(|format| format == FORMAT));
    let Chosen { file, default, .. } = known.ok_or(Trouble::OtherFormat)?;
    if default.is_some_and(|personal| personal.exists) {
        return Ok(true);
    }
    git::has(folder, base, &file).map_err(Trouble::Failed)
}

pub fn judge(
    repo: &Path,
    folder: &Path,
    base: &str,
    by: Option<&Author>,
    stop: &AtomicBool,
) -> Result<Review, Trouble> {
    let outside = |program: &std::path::PathBuf| {
        !program.starts_with(files::real(repo).unwrap_or(repo.to_owned()))
    };
    let program = program(Some(folder)).filter(outside).ok_or(Trouble::Missing)?;
    judge_with(&program, folder, base, by, LIMIT, stop)
}

fn judge_with(
    program: &Path,
    folder: &Path,
    base: &str,
    by: Option<&Author>,
    limit: Duration,
    stop: &AtomicBool,
) -> Result<Review, Trouble> {
    let by = by.filter(|_| offers_until(program, stop).history);
    let by = by.map(Author::words).unwrap_or_default();
    let answer = Review::ask(program, folder, base, &by, None, limit, stop)?;
    let mut review = Review::told(&answer, base)?;
    let listed = review.findings.iter().any(|finding| finding.blocks);
    if !listed && !review.blocking {
        return Ok(review);
    }
    if !decided_until(program, folder, base, stop)? {
        review.blocking = false;
        review.findings.iter_mut().for_each(|finding| finding.blocks = false);
    } else if !listed {
        return Err(Trouble::Failed(t!(findings.unlisted).into()));
    }
    Ok(review)
}

#[cfg(all(test, unix))]
mod tests;
