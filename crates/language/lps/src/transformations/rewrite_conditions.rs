use merc_data::is_bool_literal;
use merc_sabre::RewriteEngine;
use merc_sabre::is_first_order;

use crate::LinearProcessSpecification;

/// Rewrites the condition of every action summand of `lps` to normal form with `rewriter`, and
/// removes the summands whose condition is then `false`, as the condition part of mCRL2's
/// `lpsrewr`.
///
/// A condition that is not first order (see [is_first_order]) is left as it is, since the
/// rewriters do not support it. A rewriter only changes the form of a condition, and a summand
/// whose condition is `false` has no transitions, so the result is strongly bisimilar to `lps`.
///
/// `rewriter` must be built from a data specification that contains the sorts and functions of
/// the conditions of `lps`.
pub fn rewrite_conditions<R: RewriteEngine>(
    mut lps: LinearProcessSpecification,
    rewriter: &mut R,
) -> LinearProcessSpecification {
    lps.action_summands.retain_mut(|summand| {
        if is_first_order(&summand.condition) {
            summand.condition = rewriter.rewrite(&summand.condition);
        }
        !is_bool_literal(&summand.condition, false)
    });
    lps
}

/// Removes the action summands of `lps` whose condition is the literal `false`, which have no
/// transitions.
pub fn remove_false_summands(mut lps: LinearProcessSpecification) -> LinearProcessSpecification {
    lps.action_summands
        .retain(|summand| !is_bool_literal(&summand.condition, false));
    lps
}
