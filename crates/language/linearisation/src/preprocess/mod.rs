// Phases 1 to 5: the reachable process equations, duplicate equations, the supported fragment,
// the classification into sequential and parallel processes, and hygiene.

mod classify;
mod duplicates;
mod fragment;
mod hygiene;
mod process_table;

pub use classify::ParallelTerm;
pub use classify::classify;
pub use duplicates::remove_duplicate_equations;
pub use fragment::check_fragment;
pub use hygiene::make_hygienic;
pub use process_table::EquationId;
pub use process_table::ProcessTable;
pub use process_table::TableEquation;
pub use process_table::TableExpression;
