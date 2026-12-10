use ahash::AHashSet;
use itertools::Itertools;
use merc_aterm::ATermString;
use merc_aterm::StructuralOrd;

use crate::CommunicationExpression;
use crate::RenameExpression;
use crate::operators::MultiActionFilter;
use crate::operators::Names;

/// The number of multisets that [before_communication] and [before_renaming] compute at most,
/// after which they give up: the multisets before an operator can be exponentially many.
const LIMIT: usize = 10_000;

/// The filter of the multi-actions of an operand of `||` that can still be combined into a
/// multi-action that `filter` keeps: those contained in one that it keeps. A `block` keeps the
/// multi-actions without a blocked name, so it is passed down unchanged.
///
/// Part of the alphabet reduction of Phase 10, with
/// [LineariseOptions::alphabet_reduction](crate::LineariseOptions::alphabet_reduction).
pub fn below_merge(filter: &MultiActionFilter) -> MultiActionFilter {
    match filter {
        MultiActionFilter::Allow { allowed, .. } => MultiActionFilter::within(allowed.iter().cloned()),
        MultiActionFilter::Within { multisets, .. } => MultiActionFilter::within(multisets.iter().cloned()),
        MultiActionFilter::Block(blocked) => MultiActionFilter::Block(blocked.clone()),
    }
}

/// The filter of the multi-actions below `comm(communications, …)` for which some way of
/// communicating gives a multi-action that `filter` keeps, or `None` when there is no such
/// filter that is cheap to compute.
///
/// An action whose name is the result of a communication may come from the left-hand side of
/// that communication or be an action of its own, since the results of communications do not
/// communicate again. A `block` is not passed down, since an action with a blocked name may
/// still communicate into one that is not blocked.
pub fn before_communication(
    filter: &MultiActionFilter,
    communications: &[CommunicationExpression],
) -> Option<MultiActionFilter> {
    let preimages = |name: &ATermString| -> Vec<Vec<ATermString>> {
        std::iter::once(vec![name.clone()])
            .chain(
                communications
                    .iter()
                    .filter(|communication| communication.to == *name)
                    .map(|communication| communication.from.0.clone()),
            )
            .collect()
    };
    map_multisets(filter, preimages)
}

/// The filter of the multi-actions below `rename(renames, …)` whose renaming `filter` keeps, or
/// `None` when there is no such filter that is cheap to compute.
///
/// For an `allow` set `V` this is the preimage `{m | R(m) ∈ V}`, VR of FSAlib's
/// `Axioms/Alphabet.lean`, and for a `block` set `H` the preimage `{a | R(a) ∈ H}`, DR. A `Within`
/// filter keeps the multi-actions contained in one of its multisets, so below the renaming it
/// keeps every `m` with `R(m)` contained in one of them: a name of that multiset may have no
/// preimage in `m`, since another operand of `||` can contribute it (VL2).
pub fn before_renaming(filter: &MultiActionFilter, renames: &[RenameExpression]) -> Option<MultiActionFilter> {
    // The names that `rename` maps to `name`: `name` itself unless it is renamed, and those that
    // are renamed to it.
    let sources = |name: &ATermString| -> Vec<ATermString> {
        let renamed = renames.iter().any(|rename| rename.from == *name);
        (!renamed)
            .then(|| name.clone())
            .into_iter()
            .chain(
                renames
                    .iter()
                    .filter(|rename| rename.to == *name)
                    .map(|rename| rename.from.clone()),
            )
            .collect()
    };
    let preimages = |name: &ATermString| sources(name).into_iter().map(|source| vec![source]);
    match filter {
        MultiActionFilter::Block(blocked) => Some(MultiActionFilter::blocking(
            blocked.iter().flat_map(|name| sources(&name.0)),
        )),
        MultiActionFilter::Allow { .. } => map_multisets(filter, |name| preimages(name).collect()),
        MultiActionFilter::Within { .. } => map_multisets(filter, |name| {
            preimages(name).chain(std::iter::once(Vec::new())).collect()
        }),
    }
}

/// A filter that keeps only what both `filter` and `outer` keep, or a weaker one that keeps
/// more where the exact combination is not a single filter.
pub fn both(filter: MultiActionFilter, outer: Option<&MultiActionFilter>) -> MultiActionFilter {
    let Some(outer) = outer else {
        return filter;
    };
    match (filter, outer) {
        (MultiActionFilter::Allow { allowed, .. }, outer) => {
            MultiActionFilter::from_multisets(allowed.to_vec().into_iter().filter(|names| outer.keep_names(names)))
        }
        (filter, MultiActionFilter::Allow { allowed, .. }) => {
            MultiActionFilter::from_multisets(allowed.iter().filter(|names| filter.keep_names(names)).cloned())
        }
        (MultiActionFilter::Block(blocked), MultiActionFilter::Block(outer)) => {
            MultiActionFilter::blocking(blocked.iter().chain(outer.iter()).map(|name| name.0.clone()))
        }
        // Weaker than the conjunction, which is sound: the filter only prunes.
        (filter, _) => filter,
    }
}

/// The filter that keeps the multisets in which every name is replaced by one of its
/// `preimages`, of the multisets that `filter` keeps, or `None` when `filter` is a `block` or
/// there are more than [LIMIT] of them.
fn map_multisets<F>(filter: &MultiActionFilter, preimages: F) -> Option<MultiActionFilter>
where
    F: Fn(&ATermString) -> Vec<Vec<ATermString>>,
{
    let (multisets, exact): (Vec<&Names>, bool) = match filter {
        MultiActionFilter::Allow { allowed, .. } => (allowed.iter().collect(), true),
        MultiActionFilter::Within { multisets, .. } => (multisets.iter().collect(), false),
        MultiActionFilter::Block(_) => return None,
    };

    let mut result: AHashSet<Names> = AHashSet::new();
    for multiset in multisets {
        let choices: Vec<Vec<Vec<ATermString>>> = multiset.iter().map(|name| preimages(&name.0)).collect();
        let count = choices
            .iter()
            .map(Vec::len)
            .try_fold(1usize, |count, len| count.checked_mul(len));
        if count.is_none_or(|count| count > LIMIT) {
            return None;
        }
        for choice in choices.into_iter().multi_cartesian_product() {
            result.insert(choice.into_iter().flatten().map(StructuralOrd).collect());
        }
        if result.len() > LIMIT {
            return None;
        }
    }
    Some(if exact {
        MultiActionFilter::from_multisets(result)
    } else {
        MultiActionFilter::within(result)
    })
}

#[cfg(test)]
mod tests {
    use merc_aterm::ATermString;

    use super::before_communication;
    use super::before_renaming;
    use super::below_merge;
    use super::both;
    use crate::CommunicationExpression;
    use crate::MultiActionName;
    use crate::RenameExpression;
    use crate::operators::MultiActionFilter;

    fn names(names: &[&str]) -> Vec<ATermString> {
        names.iter().map(|name| ATermString::new(*name)).collect()
    }

    fn allow(sets: &[&[&str]]) -> MultiActionFilter {
        let allowed: Vec<MultiActionName> = sets.iter().map(|set| MultiActionName(names(set))).collect();
        MultiActionFilter::allow(&allowed)
    }

    fn keeps(filter: &MultiActionFilter, multiset: &[&str]) -> bool {
        filter.keep_names(&names(multiset).into_iter().map(merc_aterm::StructuralOrd).collect())
    }

    /// An operand of `||` may do any part of an allowed multi-action, and nothing else.
    #[test]
    fn test_below_merge_keeps_the_parts() {
        let filter = below_merge(&allow(&[&["a", "b"]]));
        assert!(keeps(&filter, &["a"]) && keeps(&filter, &["b"]) && keeps(&filter, &["a", "b"]));
        assert!(!keeps(&filter, &["c"]) && !keeps(&filter, &["a", "a"]));
    }

    /// Below `comm({a|b -> c}, …)`, an allowed `c` may come from `a|b` or be a `c` of its own.
    #[test]
    fn test_before_communication_uncommunicates_the_results() {
        let communication = CommunicationExpression {
            from: MultiActionName(names(&["a", "b"])),
            to: ATermString::new("c"),
        };
        let filter = before_communication(&allow(&[&["c", "d"]]), &[communication]).expect("small enough");
        assert!(keeps(&filter, &["c", "d"]) && keeps(&filter, &["a", "b", "d"]));
        assert!(!keeps(&filter, &["a", "d"]) && !keeps(&filter, &["c"]));
    }

    /// Below `rename({a -> b}, …)`, an allowed `b` may come from `a` or from `b`, and an allowed
    /// `a` from nothing.
    #[test]
    fn test_before_renaming_takes_the_preimages() {
        let rename = RenameExpression {
            from: ATermString::new("a"),
            to: ATermString::new("b"),
        };
        let filter = before_renaming(&allow(&[&["b"], &["a"]]), &[rename]).expect("small enough");
        assert!(keeps(&filter, &["a"]) && keeps(&filter, &["b"]));
        let filter = before_renaming(
            &allow(&[&["a"]]),
            &[RenameExpression {
                from: ATermString::new("a"),
                to: ATermString::new("b"),
            }],
        )
        .expect("small enough");
        assert!(!keeps(&filter, &["a"]) && !keeps(&filter, &["b"]));
    }

    /// Below `rename({a -> b}, …)` and an operand of `||` with `allow({a|b}, …)` above it, an `a`
    /// is kept: it becomes the `b` of `b|a`, whose `a` comes from the other operand. VL2 and VR of
    /// FSAlib's `Axioms/Alphabet.lean` give the multi-actions `m` with `R(m)` contained in an
    /// allowed one, which need not cover every name of it.
    #[test]
    fn test_before_renaming_keeps_the_parts_of_a_within_filter() {
        let rename = RenameExpression {
            from: ATermString::new("a"),
            to: ATermString::new("b"),
        };
        let filter = before_renaming(&below_merge(&allow(&[&["a", "b"]])), &[rename]).expect("small enough");
        assert!(keeps(&filter, &["a"]) && keeps(&filter, &["b"]));
        assert!(!keeps(&filter, &["a", "a"]) && !keeps(&filter, &["c"]));
    }

    /// An `allow` below an operand of `||` keeps only its multisets that are parts of the outer
    /// ones.
    #[test]
    fn test_both_intersects() {
        let filter = both(
            allow(&[&["a"], &["a", "b"], &["c"]]),
            Some(&below_merge(&allow(&[&["a", "c"]]))),
        );
        assert!(keeps(&filter, &["a"]) && keeps(&filter, &["c"]));
        assert!(!keeps(&filter, &["a", "b"]));
    }

    /// The preimages of a large multi-action are not computed.
    #[test]
    fn test_before_communication_gives_up_on_large_sets() {
        let communications: Vec<CommunicationExpression> = (0..20)
            .map(|i| CommunicationExpression {
                from: MultiActionName(names(&[&format!("r{i}"), &format!("s{i}")])),
                to: ATermString::new(format!("c{i}")),
            })
            .collect();
        let large: Vec<String> = (0..20).map(|i| format!("c{i}")).collect();
        let large: Vec<&str> = large.iter().map(String::as_str).collect();
        assert!(before_communication(&allow(&[&large]), &communications).is_none());
    }

    /// `tau` and `Terminate` survive every filter.
    #[test]
    fn test_tau_and_terminate_survive() {
        let filter = below_merge(&allow(&[&["a"]]));
        assert!(keeps(&filter, &[]) && keeps(&filter, &[crate::linear::TERMINATE]));
    }
}
