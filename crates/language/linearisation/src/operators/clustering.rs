use merc_lps::transformations::RepresentativeGenerator;
use merc_lps::transformations::cluster_action_summands;

use crate::linear::LinearProcess;
use crate::utilities::Naming;
use crate::utilities::sorted;

/// Merges the action summands of `process` with the same action labels into one, with fresh
/// selectors and shared summation variables from `names`, and the values of `representatives` for
/// the shared summation variables that a merged summand does not use, see
/// [cluster_action_summands]. The
/// multi-actions of the merged summands are sorted again, since their arguments are now `if`
/// expressions.
///
/// Phase 10 of the linearisation, on the operands of `||`, see
/// [LineariseOptions::cluster_above](crate::LineariseOptions::cluster_above).
///
/// # Preconditions
///
/// `process` is well formed.
///
/// # Postconditions
///
/// The result is well formed and strongly bisimilar to `process`.
pub fn cluster(
    mut process: LinearProcess,
    names: &mut Naming,
    representatives: &mut RepresentativeGenerator<'_>,
) -> LinearProcess {
    debug_assert!(process.is_well_formed(), "the process is not well formed");
    let summands = std::mem::take(&mut process.action_summands);
    let (summands, _) = cluster_action_summands(
        summands,
        &process.parameters,
        |variable| names.bound(variable),
        |sort| representatives.representative(sort),
    );
    process.action_summands = summands
        .into_iter()
        .map(|mut summand| {
            summand.action = sorted(summand.action);
            summand
        })
        .collect();
    debug_assert!(process.is_well_formed(), "clustering broke the process");
    process
}
