#![doc = include_str!("../README.md")]

mod global_variables;
mod system;

pub use global_variables::instantiate_global_variables;
pub use system::Arguments;
pub use system::EquationIndex;
pub use system::EquationTag;
pub use system::ParameterisedSystem;
pub use system::Visitor;
pub use system::retained;
