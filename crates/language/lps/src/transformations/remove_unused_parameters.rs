use merc_data::DataVariable;

use crate::LinearProcessSpecification;

/// Removes the process parameters that do not influence the behaviour of `lps`, as mCRL2's
/// `lpsparelm`. Returns the removed parameters.
///
/// This is [merc_equations::remove_unused_parameters] for the one equation of an LPS: a
/// parameter is used when it occurs in a condition, an action or a time, or in the next value of
/// a used parameter. The used parameters are the least such set. The other parameters are only
/// read to compute the values of each other, so removing them, with their initial values and
/// next values, gives a strongly bisimilar LPS.
///
/// A summation variable that has the name and sort of a parameter only keeps that parameter, so
/// [resolve_name_clashes](crate::transformations::resolve_name_clashes) is not required.
pub fn remove_unused_parameters(
    mut lps: LinearProcessSpecification,
) -> (LinearProcessSpecification, Vec<DataVariable>) {
    let mut removed = merc_equations::remove_unused_parameters(&mut lps);
    debug_assert_eq!(removed.len(), 1, "an LPS has one equation");
    (lps, removed.pop().unwrap_or_default())
}
