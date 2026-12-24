//! Todo lo que toca el sistema al ejecutar un nodo: git, sandbox y procesos.

mod claude;
pub mod git;
pub mod run;
mod sandbox;
mod text;

pub use sandbox::Tools;
