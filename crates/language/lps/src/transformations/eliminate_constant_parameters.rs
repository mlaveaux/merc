use merc_data::DataExpression;
use merc_data::DataVariable;
use merc_data::is_bool_literal;
use merc_sabre::RewriteEngine;

use crate::LinearProcessSpecification;

/// Removes the process parameters that keep their initial value in every reachable state, and
/// replaces them by that value, as mCRL2's `lpsconstelm`. Returns the eliminated parameters with
/// their values.
///
/// This is [merc_equations::eliminate_constant_parameters] for the one equation of an LPS: a
/// parameter is constant when its initial value is closed, and every action summand whose
/// condition is not `false` leaves it unchanged or assigns it that value, once the constant
/// parameters are replaced by their values. The summands whose condition becomes `false` under
/// the substitution are removed.
///
/// # Preconditions
///
/// No summation variable has the name of a process parameter, see
/// [resolve_name_clashes](crate::transformations::resolve_name_clashes). `rewriter` is built
/// from a data specification that contains the sorts and functions of `lps`.
///
/// # Postconditions
///
/// The result is strongly bisimilar to `lps`.
pub fn eliminate_constant_parameters<R: RewriteEngine>(
    mut lps: LinearProcessSpecification,
    rewriter: &mut R,
) -> (LinearProcessSpecification, Vec<(DataVariable, DataExpression)>) {
    debug_assert!(
        !lps.has_name_clashes(),
        "Constant elimination requires the name clashes to be resolved"
    );

    let mut eliminated = merc_equations::eliminate_constant_parameters(&mut lps, rewriter);
    lps.action_summands
        .retain(|summand| !is_bool_literal(&summand.condition, false));
    lps.deadlock_summands
        .retain(|summand| !is_bool_literal(&summand.condition, false));

    debug_assert_eq!(eliminated.len(), 1, "an LPS has one equation");
    (lps, eliminated.pop().unwrap_or_default())
}
