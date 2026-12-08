use ahash::AHashSet;
use log::info;

use crate::ActionSummand;
use crate::DeadlockSummand;
use crate::LinearProcessSpecification;

/// Removes every action and deadlock summand that is syntactically equal to an earlier one,
/// keeping the first. Returns the index that every remaining action summand had before the
/// transformation.
///
/// A summand and its copy have the same transitions, so the result is strongly bisimilar to
/// `lps`, and an explorer does not compute every transition of the copy a second time. Summands
/// that are only equal up to a renaming of their summation variables are kept: on the corpus every
/// duplicate is syntactically equal.
pub fn remove_duplicate_summands(mut lps: LinearProcessSpecification) -> (LinearProcessSpecification, Vec<usize>) {
    let before = lps.action_summands.len();
    let mut seen: AHashSet<ActionSummand> = AHashSet::with_capacity(before);
    let mut origin = Vec::with_capacity(before);
    let summands = std::mem::take(&mut lps.action_summands);
    for (index, summand) in summands.into_iter().enumerate() {
        if !seen.contains(&summand) {
            seen.insert(summand.clone());
            origin.push(index);
            lps.action_summands.push(summand);
        }
    }

    let mut seen: AHashSet<DeadlockSummand> = AHashSet::new();
    lps.deadlock_summands.retain(|summand| seen.insert(summand.clone()));

    info!(
        "Removed {} duplicate action summand(s)",
        before - lps.action_summands.len()
    );
    (lps, origin)
}
