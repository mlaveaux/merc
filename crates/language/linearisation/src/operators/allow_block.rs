use itertools::Itertools;
use merc_aterm::ATermString;
use merc_aterm::StructuralOrd;
use merc_collections::VecBag;
use merc_collections::VecSet;
use merc_lps::MultiAction;

use crate::MultiActionName;
use crate::linear::LinearProcess;
use crate::linear::TERMINATE;
use crate::utilities::Name;
use crate::utilities::is_sorted;

/// The multiset of the names of the actions of a multi-action, in the order of [Name].
pub type Names = VecBag<Name>;

/// Which multi-actions survive an `allow` or a `block`.
///
/// `tau` and `Terminate` survive every filter, since successful termination is not an action of
/// the specification. The names of a multi-action form a sorted [VecBag], and the sets of a
/// filter are sorted [VecSet]s, like the sorted lists of mCRL2's `linearise_allow_block.h`. A
/// `block` set and the multisets of a `Within` filter are compared to a multi-action in one walk
/// over both, and an `allow` looks the multiset up. Names are ordered by [Name], structurally, so
/// the order does not depend on term addresses, and the names of a sorted multi-action are
/// already in that order.
#[derive(Clone, Debug)]
pub enum MultiActionFilter {
    /// `allow(set, p)`: the multi-actions whose multiset of names is in the set.
    Allow {
        /// The multisets of the set.
        allowed: VecSet<Names>,
        /// Every name that occurs in the set.
        names: VecSet<Name>,
    },
    /// `block(set, p)`: the multi-actions without an action whose name is in the set.
    Block(VecSet<Name>),
    /// The multi-actions whose multiset of names is contained in one of the multisets of the
    /// set: those of an operand of `||` that can still be combined into an allowed multi-action,
    /// see [crate::operators::alphabet].
    Within {
        /// The multisets of the set.
        multisets: VecSet<Names>,
        /// Every name that occurs in the set.
        names: VecSet<Name>,
    },
}

impl MultiActionFilter {
    /// The filter of `allow(allowed, p)`.
    pub fn allow(allowed: &[MultiActionName]) -> Self {
        Self::from_multisets(
            allowed
                .iter()
                .map(|name| name.0.iter().cloned().map(StructuralOrd).collect()),
        )
    }

    /// The filter that keeps exactly the multi-actions whose multiset of names is in `allowed`.
    pub fn from_multisets<I: IntoIterator<Item = Names>>(allowed: I) -> Self {
        let allowed: VecSet<Names> = allowed.into_iter().collect();
        let names = occurring(&allowed);
        MultiActionFilter::Allow { allowed, names }
    }

    /// The filter that keeps the multi-actions whose multiset of names is contained in one of
    /// `multisets`.
    pub fn within<I: IntoIterator<Item = Names>>(multisets: I) -> Self {
        let multisets: VecSet<Names> = multisets.into_iter().collect();
        let names = occurring(&multisets);
        MultiActionFilter::Within { multisets, names }
    }

    /// The filter of `block(blocked, p)`.
    ///
    /// Panics in debug builds when `blocked` contains `Terminate`, which the specification cannot
    /// declare.
    pub fn block(blocked: &[ATermString]) -> Self {
        Self::blocking(blocked.iter().cloned())
    }

    /// The filter that blocks the names `blocked`.
    pub fn blocking<I: IntoIterator<Item = ATermString>>(blocked: I) -> Self {
        let blocked: VecSet<Name> = blocked.into_iter().map(StructuralOrd).collect();
        debug_assert!(
            blocked.iter().all(|label| label.0.value() != TERMINATE),
            "{TERMINATE} cannot be blocked"
        );
        MultiActionFilter::Block(blocked)
    }

    /// Returns true iff `action` survives this filter.
    ///
    /// The names of a sorted `action` are already in the order of [Names], since both are ordered
    /// by [compare_names], which is checked in debug builds.
    pub fn keep(&self, action: &MultiAction) -> bool {
        let names: Names = action
            .actions
            .iter()
            .map(|action| StructuralOrd(action.label.name.clone()))
            .collect();
        debug_assert!(
            !is_sorted(action)
                || names
                    .iter()
                    .map(|name| &name.0)
                    .eq(action.actions.iter().map(|action| &action.label.name)),
            "the order of the names is not that of the actions"
        );
        self.keep_names(&names)
    }

    /// Returns true iff a multi-action whose multiset of names is `names` survives this filter.
    pub fn keep_names(&self, names: &Names) -> bool {
        if names.is_empty() || is_terminate(names) {
            return true;
        }
        match self {
            MultiActionFilter::Allow { allowed, .. } => allowed.contains(names),
            MultiActionFilter::Block(blocked) => is_disjoint(names, blocked),
            MultiActionFilter::Within { multisets, .. } => multisets.iter().any(|multiset| names.is_subset(multiset)),
        }
    }

    /// Returns false only if no multi-action with an action named `name` survives this filter,
    /// which lets the operators below the filter skip the summands that it would remove.
    pub fn may_contain(&self, name: &ATermString) -> bool {
        if name.value() == TERMINATE {
            return true;
        }
        match self {
            MultiActionFilter::Allow { names, .. } | MultiActionFilter::Within { names, .. } => {
                names.contains(&StructuralOrd(name.clone()))
            }
            MultiActionFilter::Block(blocked) => !blocked.contains(&StructuralOrd(name.clone())),
        }
    }
}

/// Every name that occurs in one of `multisets`.
fn occurring(multisets: &VecSet<Names>) -> VecSet<Name> {
    multisets.iter().flat_map(|multiset| multiset.iter().cloned()).collect()
}

/// Returns true iff the sequences `lhs` and `rhs` have no element in common: one walk over both,
/// as `encap` in mCRL2's `linearise_allow_block.h`.
///
/// Requires that `lhs` and `rhs` are sorted, which is checked in debug builds.
fn is_disjoint<'a, T, L, R>(lhs: L, rhs: R) -> bool
where
    T: Ord + 'a,
    L: IntoIterator<Item = &'a T, IntoIter: Clone>,
    R: IntoIterator<Item = &'a T, IntoIter: Clone>,
{
    let (lhs, rhs) = (lhs.into_iter(), rhs.into_iter());
    debug_assert!(
        lhs.clone().is_sorted() && rhs.clone().is_sorted(),
        "a sequence is not sorted"
    );
    !lhs.merge_join_by(rhs, |lhs, rhs| lhs.cmp(rhs))
        .any(|pair| pair.is_both())
}

/// Returns true iff `names` is the multi-action `Terminate`.
fn is_terminate(names: &Names) -> bool {
    names.len() == 1 && names.iter().all(|name| name.0.value() == TERMINATE)
}

/// `process` without the summands whose multi-action `filter` does not keep.
///
/// Phase 10 of the linearisation, for `allow` and `block`, as mCRL2's `linearise_allow_block.h`.
/// The result is well formed when `process` is.
pub fn filter(mut process: LinearProcess, filter: &MultiActionFilter) -> LinearProcess {
    process.action_summands.retain(|summand| filter.keep(&summand.action));
    process
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use itertools::Itertools;
    use merc_aterm::ATermString;
    use merc_aterm::StructuralOrd;

    use super::MultiActionFilter;
    use super::Names;
    use super::filter;
    use crate::MultiActionName;
    use crate::linear::TERMINATE;
    use crate::operators::tests::names;
    use crate::operators::tests::process;

    #[test]
    fn test_allow_compares_multisets_and_keeps_tau_and_terminate() {
        let allowed = [MultiActionName(vec![ATermString::new("b"), ATermString::new("a")])];
        let kept = filter(
            process(&[&["a", "b"], &["a"], &[], &[TERMINATE]]),
            &MultiActionFilter::allow(&allowed),
        );
        assert_eq!(names(&kept), [vec!["a", "b"], vec![], vec![TERMINATE]]);
    }

    #[test]
    fn test_block_removes_every_summand_with_a_blocked_action() {
        let kept = filter(
            process(&[&["a", "b"], &["a"]]),
            &MultiActionFilter::block(&[ATermString::new("b")]),
        );
        assert_eq!(names(&kept), [vec!["a"]]);
    }

    /// An allow filter of the multisets of names `sets`.
    fn allow(sets: &[&[&str]]) -> MultiActionFilter {
        let allowed: Vec<MultiActionName> = sets
            .iter()
            .map(|names| MultiActionName(names.iter().map(|name| ATermString::new(*name)).collect()))
            .collect();
        MultiActionFilter::allow(&allowed)
    }

    /// Returns true iff `filter` keeps the multi-action with the actions `names`.
    fn keeps(filter: &MultiActionFilter, names: &[&str]) -> bool {
        let process = process(&[names]);
        filter.keep(&process.action_summands[0].action)
    }

    /// `test_single_allow` of mCRL2's `linearise_allow_block_test.cpp`: an allow set compares
    /// multisets, so `a | b` is not `a | b | b`.
    #[test]
    fn test_single_allow() {
        let (ab, abb, cd) = (allow(&[&["a", "b"]]), allow(&[&["a", "b", "b"]]), allow(&[&["c", "d"]]));
        for (names, expected) in [
            (&["a"][..], [false, false, false]),
            (&["a", "b"][..], [true, false, false]),
            (&["a", "b", "b"][..], [false, true, false]),
            (&["b", "b"][..], [false, false, false]),
        ] {
            assert_eq!(
                [keeps(&ab, names), keeps(&abb, names), keeps(&cd, names)],
                expected,
                "{names:?}"
            );
        }
    }

    /// `test_allow` of mCRL2's `linearise_allow_block_test.cpp`: `tau` and `Terminate` pass
    /// every allow set.
    #[test]
    fn test_allow() {
        let filter = allow(&[&["a", "b"], &["a", "b", "b"], &["c", "d"]]);
        assert!(keeps(&filter, &[]));
        assert!(keeps(&filter, &[TERMINATE]));
        assert!(!keeps(&filter, &["a"]));
        assert!(keeps(&filter, &["a", "b"]));
        assert!(keeps(&filter, &["a", "b", "b"]));
        assert!(!keeps(&filter, &["b", "b"]));
    }

    /// The reference implementation of the filters: hash sets of multisets that count the
    /// multiplicity of every name, without sorting, against which the sorted implementation is
    /// tested.
    enum Reference {
        Allow(Vec<HashMap<String, usize>>),
        Block(ahash::AHashSet<String>),
        Within(Vec<HashMap<String, usize>>),
    }

    /// The multiplicity of every name of `names`.
    fn counts(names: &[String]) -> HashMap<String, usize> {
        names.iter().cloned().counts()
    }

    impl Reference {
        fn keep(&self, names: &[String]) -> bool {
            if names.is_empty() || names == [TERMINATE] {
                return true;
            }
            let counts = counts(names);
            match self {
                Reference::Allow(allowed) => allowed.contains(&counts),
                Reference::Block(blocked) => names.iter().all(|name| !blocked.contains(name)),
                Reference::Within(multisets) => multisets.iter().any(|multiset| {
                    counts
                        .iter()
                        .all(|(name, count)| multiset.get(name).is_some_and(|available| available >= count))
                }),
            }
        }
    }

    /// The sorted filters keep exactly the multi-actions that the reference implementation keeps,
    /// on random filters and multi-actions.
    #[test]
    fn test_sorted_filters_agree_with_the_reference() {
        use rand::RngExt;

        const NAMES: [&str; 4] = ["a", "b", "c", "d"];
        merc_utilities::random_test(200, |rng| {
            let multiset = |rng: &mut rand::rngs::StdRng, max: usize| -> Vec<String> {
                (0..rng.random_range(0..=max))
                    .map(|_| NAMES[rng.random_range(0..NAMES.len())].to_string())
                    .collect()
            };
            let to_terms = |names: &[String]| -> Names {
                names.iter().map(|name| StructuralOrd(ATermString::new(name))).collect()
            };

            let sets: Vec<Vec<String>> = (0..rng.random_range(0..4)).map(|_| multiset(rng, 3)).collect();
            let (filter, reference) = match rng.random_range(0..3) {
                0 => (
                    MultiActionFilter::from_multisets(sets.iter().map(|set| to_terms(set))),
                    Reference::Allow(sets.iter().map(|set| counts(set)).collect()),
                ),
                1 => (
                    MultiActionFilter::within(sets.iter().map(|set| to_terms(set))),
                    Reference::Within(sets.iter().map(|set| counts(set)).collect()),
                ),
                _ => {
                    let blocked: Vec<String> = sets.into_iter().flatten().collect();
                    (
                        MultiActionFilter::blocking(blocked.iter().map(ATermString::new)),
                        Reference::Block(blocked.into_iter().collect()),
                    )
                }
            };

            for _ in 0..20 {
                let action = multiset(rng, 4);
                assert_eq!(
                    filter.keep_names(&to_terms(&action)),
                    reference.keep(&action),
                    "{filter:?} on {action:?}"
                );
            }
        });
    }
}
