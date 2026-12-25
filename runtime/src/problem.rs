use anyhow::{Error, Result};
use stardust_core::{
    Failure, Problem, SpecError, StillWorking, TransitionError, WorktreeError,
    run::{Refused, Rejected},
};

pub trait Because<T> {
    fn because(self, problem: Problem) -> Result<T>;
}

impl<T, E: Into<Error>> Because<T> for Result<T, E> {
    fn because(self, problem: Problem) -> Result<T> {
        self.map_err(|e| failure(e.into()).under(problem).into())
    }
}

impl<T> Because<T> for Option<T> {
    fn because(self, problem: Problem) -> Result<T> {
        self.ok_or_else(|| problem.into())
    }
}

pub fn failure(error: Error) -> Failure {
    describe(&error)
}

pub fn describe(error: &Error) -> Failure {
    fn one<P: Into<Problem> + Clone + std::error::Error + Send + Sync + 'static>(
        error: &Error,
    ) -> Option<Failure> {
        error.downcast_ref::<P>().cloned().map(Failure::from)
    }
    let known = error.downcast_ref::<Failure>().cloned();
    known
        .or_else(|| error.downcast_ref::<Problem>().cloned().map(Failure::from))
        .or_else(|| one::<SpecError>(error))
        .or_else(|| one::<TransitionError>(error))
        .or_else(|| one::<WorktreeError>(error))
        .or_else(|| one::<StillWorking>(error))
        .or_else(|| one::<Refused>(error))
        .or_else(|| one::<Rejected>(error))
        .unwrap_or_else(|| Failure::other(format!("{error:#}")))
}

#[cfg(test)]
pub fn said(error: impl Into<Error>) -> String {
    stardust_texts::set_lang(stardust_texts::Lang::Es);
    explain(&error.into())
}

pub fn explain(error: &Error) -> String {
    stardust_texts::failure(&describe(error))
}
