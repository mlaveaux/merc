// Phases 9, 11 and 12: from regular equations to one linear process specification.

mod assembly;
mod cleanup;
mod constant_elimination;
mod control;
mod linear_process;
mod parameters;
mod specification;

pub use assembly::to_linear_process;
pub use cleanup::cleanup;
pub use constant_elimination::eliminate_constant_parameters;
pub use control::ControlEncoding;
pub use linear_process::LinearProcess;
pub use linear_process::TERMINATE;
pub use parameters::ParameterLayout;
pub use specification::specification;
