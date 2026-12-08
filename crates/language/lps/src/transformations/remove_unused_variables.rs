use ahash::AHashSet;
use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::free_variables;

use crate::ActionSummand;
use crate::LinearProcessSpecification;

/// Removes from every action summand of `lps` the summation variables that do not occur free in
/// its condition, multi-action or next state, as part of mCRL2's `lpssumelm`.
///
/// Such a variable only multiplies the summand by the values of its sort, all with the same
/// transition, so the result is strongly bisimilar to `lps`. It also avoids enumerating a sort
/// that may be infinite or have no constructors.
pub fn remove_unused_summation_variables(mut lps: LinearProcessSpecification) -> LinearProcessSpecification {
    for summand in &mut lps.action_summands {
        let occurring = occurring(summand);
        summand
            .summation_variables
            .retain(|variable| occurring.contains(variable));
    }
    lps
}

/// Removes the global variables of `lps` that do not occur free in its summands, also in a time,
/// or in its initial state, see [merc_equations::remove_unused_global_variables].
pub fn remove_unused_global_variables(mut lps: LinearProcessSpecification) -> LinearProcessSpecification {
    merc_equations::remove_unused_global_variables(&mut lps);
    lps
}

/// The variables that occur free in the condition, multi-action and next state of `summand`.
fn occurring(summand: &ActionSummand) -> AHashSet<DataVariable> {
    let mut occurring = AHashSet::new();
    for expr in std::iter::once(&summand.condition)
        .chain(summand.action.actions.iter().flat_map(|action| &action.arguments))
        .chain(&summand.action.time)
        .chain(summand.next_state.iter().flatten())
    {
        free_variables(expr as &DataExpression, &mut occurring);
    }
    occurring
}
