use std::cmp::Ordering;
use std::ops::Deref;

use itertools::Itertools;
use merc_aterm::ATerm;
use merc_aterm::ATermRef;
use merc_aterm::ATermString;
use merc_aterm::StructuralOrd;
use merc_aterm::Term;
use merc_aterm::structural_cmp;
use merc_lps::Action;
use merc_lps::MultiAction;

/// Compares two actions by name, then sorts, then arguments, where the sorts and arguments are
/// compared structurally, so that the order does not depend on the addresses of the terms.
fn compare_actions(lhs: &Action, rhs: &Action) -> Ordering {
    compare_names(&lhs.label.name, &rhs.label.name)
        .then_with(|| compare_terms(&lhs.label.sorts, &rhs.label.sorts))
        .then_with(|| compare_terms(&lhs.arguments, &rhs.arguments))
}

/// An action name, ordered structurally: by [compare_names], the order of the names of the
/// actions of a sorted multi-action. A sorted collection of names, such as a `VecBag<Name>`, is
/// therefore in the order of the actions that have those names.
pub type Name = StructuralOrd<ATermString>;

/// Compares two action names structurally, as [Name] does: the first key of the order of
/// [is_sorted]. A name is a constant whose symbol is the string, so this is the order of their
/// values, which is checked in debug builds.
pub fn compare_names(lhs: &ATermString, rhs: &ATermString) -> Ordering {
    let ordering = structural_cmp(&ATermRef::from(lhs.copy()), &ATermRef::from(rhs.copy()));
    debug_assert_eq!(
        ordering,
        lhs.value().cmp(rhs.value()),
        "the structural order of names is not their order by value"
    );
    ordering
}

/// Compares two lists of terms lexicographically, by [structural_cmp].
fn compare_terms<T: Deref<Target = ATerm>>(lhs: &[T], rhs: &[T]) -> Ordering {
    lhs.iter()
        .zip(rhs)
        .map(|(lhs, rhs)| structural_cmp(&lhs.copy(), &rhs.copy()))
        .find(|ordering| ordering.is_ne())
        .unwrap_or_else(|| lhs.len().cmp(&rhs.len()))
}

/// `action` with its actions in the order of [is_sorted].
pub fn sorted(mut action: MultiAction) -> MultiAction {
    sort_actions(&mut action);
    action
}

/// The untimed multi-action of the actions of `lhs` and `rhs`, sorted: one walk over both,
/// instead of sorting their concatenation.
///
/// Requires that `lhs` and `rhs` are sorted (see [is_sorted]), which is checked in debug builds.
pub fn merged(lhs: &MultiAction, rhs: &MultiAction) -> MultiAction {
    debug_assert!(is_sorted(lhs) && is_sorted(rhs), "a multi-action is not sorted");
    let action = MultiAction::untimed(
        lhs.actions
            .iter()
            .merge_by(&rhs.actions, |lhs, rhs| compare_actions(lhs, rhs).is_le())
            .cloned()
            .collect(),
    );
    debug_assert!(is_sorted(&action), "the merge is not sorted");
    action
}

/// Sorts the actions of `action` into the order of [is_sorted], in place.
pub fn sort_actions(action: &mut MultiAction) {
    action.actions.sort_by(compare_actions);
    debug_assert!(is_sorted(action), "the multi-action is not sorted");
}

/// Returns true iff the actions of `action` are sorted by name, then sorts, then arguments, the
/// last two structurally: the order in which every multi-action of the linearisation is kept, so
/// that the output is deterministic and equal multi-actions are equal terms.
pub fn is_sorted(action: &MultiAction) -> bool {
    action
        .actions
        .is_sorted_by(|lhs, rhs| compare_actions(lhs, rhs).is_le())
}

#[cfg(test)]
mod tests {
    use itertools::Itertools;
    use merc_aterm::ATermString;
    use merc_aterm::StructuralOrd;

    use super::compare_names;

    /// The structural order of names is their order by value, also for prefixes, case, digits,
    /// `Terminate` and names that are not ASCII, so that [super::Name] orders a multi-action's
    /// names as its actions.
    #[test]
    fn test_structural_order_of_names_is_by_value() {
        let names = ["a", "ab", "a_1", "a1", "B", "b", "Terminate", "tau", "é", "z"];
        for (lhs, rhs) in names.iter().cartesian_product(&names) {
            let (lhs, rhs) = (ATermString::new(*lhs), ATermString::new(*rhs));
            assert_eq!(
                compare_names(&lhs, &rhs),
                lhs.value().cmp(rhs.value()),
                "{lhs} and {rhs}"
            );
            assert_eq!(
                StructuralOrd(lhs.clone()).cmp(&StructuralOrd(rhs.clone())),
                lhs.value().cmp(rhs.value())
            );
        }
    }
}
