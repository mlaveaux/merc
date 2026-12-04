use merc_utilities::MercError;

use super::LddBackend;

/// A transition group for [`backend_reachability`]: a relation and the meta that describes it.
pub struct BackendTransitionGroup<L> {
    /// The relation, as an LDD over the positions that `meta` reads and writes.
    pub relation: L,

    /// The meta LDD of the relation, see [`LddBackend::relation_meta`].
    pub meta: L,
}

/// Computes the states reachable from `initial` by breadth-first search with the given transition groups.
///
/// This is the smallest algorithm that is written against [`LddBackend`] only. It returns the set of
/// reachable states and the number of iterations that were needed.
pub fn backend_reachability<B: LddBackend>(
    backend: &B,
    initial: &B::Ldd,
    groups: &[BackendTransitionGroup<B::Ldd>],
) -> Result<(B::Ldd, usize), MercError> {
    backend.scope(|| {
        let mut states = initial.clone();
        let mut todo = initial.clone();
        let mut iterations = 0;

        while !backend.is_empty(&todo) {
            let mut successors = backend.empty_set();
            for group in groups {
                let next = backend.relational_successors(&todo, &group.relation, &group.meta)?;
                successors = backend.union(&successors, &next)?;
            }

            todo = backend.difference(&successors, &states)?;
            states = backend.union(&states, &todo)?;
            iterations += 1;
        }

        Ok((states, iterations))
    })
}
