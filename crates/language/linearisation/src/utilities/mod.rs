// The operations that the phases share.

mod multi_action;
mod naming;
mod rewrite;
mod simplify;
mod substitution;
mod variables;

pub use multi_action::Name;
pub use multi_action::compare_names;
pub use multi_action::is_sorted;
pub use multi_action::merged;
pub use multi_action::sort_actions;
pub use multi_action::sorted;
pub use naming::Naming;
pub use rewrite::ConditionRewriter;
pub use simplify::Simplifier;
pub use substitution::Substitution;
pub use variables::free_variables;
pub use variables::process_free_variables;
pub use variables::variable_names;
