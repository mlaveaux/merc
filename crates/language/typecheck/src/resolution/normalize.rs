use std::collections::HashMap;
use std::convert::Infallible;

use log::debug;

use merc_syntax::SortExpression;
use merc_syntax::SortExpressionKind;
use merc_syntax::SortId;
use merc_syntax::Spanned;
use merc_syntax::Traverse;
use merc_syntax::UntypedDataSpecification;

use crate::apply_sorts_in_spec;

/// Normalizes every sort in `spec` to a canonical form by expanding aliases.
///
/// A non-structured alias (`sort D = Nat;`, `sort L = List(D);`) is replaced by
/// its recursively normalized definition, so an alias and the sort it stands
/// for become indistinguishable and sort equality is structural. A
/// structured-sort alias is instead its own representative and keeps its name,
/// because structured sorts are identified by name and because expanding a
/// recursive `struct` would not terminate.
///
/// Terminates on every specification that
/// [`check_aliases`](super::alias::check_aliases) accepts.
///
/// Also normalizes `extra` against the aliases of `spec`; its sorts must be resolved against the
/// same sort names as `spec`.
pub(crate) fn normalize_sorts<'a, I>(spec: &mut UntypedDataSpecification, extra: I)
where
    I: IntoIterator<Item = &'a mut SortExpression>,
{
    // The map has its own copy of the alias right-hand sides, so the rewrite can borrow `spec`
    // mutably while still consulting it.
    let alias_map = alias_map(spec);

    let normalize = |sort: &SortExpression| {
        let result = normalize_sort(sort, &alias_map, &mut Vec::new());

        if result != *sort {
            debug!("normalize: sort '{sort}' expanded to '{result}'");
        }

        result
    };

    apply_sorts_in_spec(spec, |sort| -> Result<_, Infallible> { Ok(normalize(sort)) })
        .expect("normalization never fails");
    for sort in extra {
        *sort = normalize(sort);
    }
}

/// Normalizes `sorts` against the aliases of `spec`, as [`normalize_sorts`] does for the sorts of
/// `spec` itself. The sorts must be resolved against the same sort names as `spec`.
pub(crate) fn normalize_sorts_against(spec: &UntypedDataSpecification, sorts: &mut [SortExpression]) {
    let alias_map = alias_map(spec);
    for sort in sorts {
        *sort = normalize_sort(sort, &alias_map, &mut Vec::new());
    }
}

/// The right-hand side of every alias that `spec` declares.
fn alias_map(spec: &UntypedDataSpecification) -> HashMap<SortId, SortExpression> {
    spec.sort_declarations
        .iter()
        .filter_map(|decl| Some((decl.id.expect("Name must have been resolved"), decl.expr.clone()?)))
        .collect()
}

/// Recursively normalizes a single sort against the alias map. `visited` holds
/// the aliases currently being expanded, so an alias reached again is kept as a
/// named representative instead of being unfolded forever.
fn normalize_sort(
    sort: &SortExpression,
    alias_map: &HashMap<SortId, SortExpression>,
    visited: &mut Vec<SortId>,
) -> SortExpression {
    sort.clone()
        .apply(|expr| -> Result<_, Infallible> {
            let SortExpressionKind::Resolved(_, id) = &expr.node else {
                return Ok(None);
            };

            // A structured-sort alias, an abstract sort, or an alias reached again
            // while it is being expanded, is a named representative: keep the name
            // and do not recurse, so recursion through a `struct` terminates.
            if visited.contains(id) {
                return Ok(None);
            }
            match alias_map.get(id) {
                Some(Spanned {
                    node: SortExpressionKind::Struct { .. },
                    ..
                })
                | None => Ok(None),
                Some(alias) => {
                    visited.push(*id);
                    let result = normalize_sort(alias, alias_map, visited);
                    visited.pop();
                    Ok(Some(result))
                }
            }
        })
        .expect("normalization never fails")
}

#[cfg(test)]
mod tests {
    use merc_syntax::Sort;
    use merc_syntax::SortExpression;
    use merc_syntax::SortExpressionKind;
    use merc_syntax::UntypedDataSpecification;

    use crate::DataSpecification;

    /// Type checks `text` and returns the normalised sort of the map `name`.
    fn map_sort(text: &str, name: &str) -> SortExpression {
        let spec = DataSpecification::from_untyped(UntypedDataSpecification::parse(text).unwrap()).unwrap();
        spec.data_specification()
            .map_declarations
            .iter()
            .find(|map| map.identifier.node == name)
            .unwrap_or_else(|| panic!("map {name} should be declared"))
            .sort
            .clone()
    }

    /// An alias of a basic sort is expanded, also through a chain of aliases.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_alias_is_expanded() {
        for text in ["sort D = Nat; map f: D;", "sort D = Nat; E = D; map f: E;"] {
            assert_eq!(
                map_sort(text, "f").node,
                SortExpressionKind::Simple(Sort::Nat),
                "{text}"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_alias_inside_container_is_expanded() {
        // `f: List(D)` with `D = Nat` normalizes to `List(Nat)`.
        let sort = map_sort("sort D = Nat; map f: List(D);", "f");
        let SortExpressionKind::Complex(op, subsort) = sort.into_node() else {
            panic!("expected a container sort");
        };
        assert_eq!(op, merc_syntax::ComplexSort::List);
        assert_eq!(subsort.into_node(), SortExpressionKind::Simple(Sort::Nat));
    }

    /// A structured sort is its own representative, so `f: D` stays `D` rather than being replaced by
    /// the struct; an alias chain onto a struct ends at the same representative.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_structured_alias_keeps_its_name() {
        let sort = map_sort("sort D = struct a | b; map f: D;", "f");
        assert!(
            matches!(&sort.node, SortExpressionKind::Resolved(name, _) if name == "D"),
            "{sort:?}"
        );

        let text = "sort A = B; B = struct c; map f: A; g: B;";
        let a = map_sort(text, "f");
        assert_eq!(a, map_sort(text, "g"));
        assert!(
            matches!(&a.node, SortExpressionKind::Resolved(name, _) if name == "B"),
            "{a:?}"
        );
    }

    /// `D` recurses into itself through an inline `struct`; normalisation keeps the back-reference
    /// named rather than unfolding it forever.
    #[test]
    #[cfg_attr(miri, ignore)] // Test is too slow under miri
    fn test_recursive_alias_through_inline_struct_terminates() {
        assert_eq!(
            map_sort("sort D = List(struct f(D)); map g: D;", "g").to_string(),
            "List(@struct0)"
        );
    }
}
