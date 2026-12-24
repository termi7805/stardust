//! Todo lo que toca el sistema al ejecutar un nodo: git, sandbox y procesos.

mod ask;
pub mod backends;
mod engines;
pub mod git;
pub mod github;
pub mod run;
mod sandbox;
mod text;

pub use sandbox::{Program, Tools, cleanup_stale};
