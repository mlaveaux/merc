// The process specification that the linearisation works on, and its lowering from a type
// checked specification.

mod display;
mod lower;
mod specification;
mod traversal;

pub use lower::lower_process_specification;
pub use specification::CommunicationExpression;
pub use specification::Mcrl2ProcessSpecification;
pub use specification::MultiActionName;
pub use specification::ProcessEquation;
pub use specification::ProcessExpression;
pub use specification::ProcessId;
pub use specification::ProcessTag;
pub use specification::RenameExpression;
pub use traversal::for_each_subexpression;
pub use traversal::instances;
pub use traversal::instances_with_arity;
pub use traversal::reindex;
