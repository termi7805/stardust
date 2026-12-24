//! Todo lo que toca el sistema al ejecutar un nodo: git, sandbox y procesos.

pub mod backends;
mod claude;
pub mod git;
pub mod github;
pub mod run;
mod sandbox;
mod text;

pub use sandbox::Tools;
