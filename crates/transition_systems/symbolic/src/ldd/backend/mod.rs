//! A backend independent interface to list decision diagrams (LDDs).
//!
//! The symbolic algorithms are currently written against the OxiDD types
//! ([`oxidd::ldd::LDDFunction`] and [`oxidd::ldd::LDDManagerRef`]). The [`LddBackend`] trait is the
//! first step to be able to choose the implementation at compile time: it contains the operations
//! that these algorithms need, and is implemented by
//!
//! - [`OxiddBackend`], always available, and
//! - [`SylvanBackend`], with the `sylvan` feature, which uses the multi-core library Sylvan.
//!
//! An LDD set is a set of vectors of equal length, whose positions hold [`Value`]s. A relation
//! over such vectors is also an LDD, and its [meta](LddBackend::relation_meta) describes which
//! positions of the state vector it reads and writes, as in LTSmin and `lpsreach`.
//!
//! # Design notes
//!
//! - The backend value is the *manager*: a cheap, cloneable handle that creates sets and applies
//!   operations to them. For OxiDD this is the `LDDManagerRef`; Sylvan keeps global state, so
//!   there the backend is only a token that proves it has been started. Sets are the associated
//!   [`LddBackend::Ldd`] type, an owned and reference counted handle.
//! - Operations return a `Result` because OxiDD reports an exhausted node table as an error.
//!   Sylvan aborts instead, so for it they are always `Ok`.
//! - Not everything is abstracted yet. Algorithms that build nodes (`make_node`, the file formats,
//!   [`merge`](crate::merge)) have to know the level of a node in OxiDD but not in Sylvan, and
//!   saturation relies on OxiDD's `saturate`. Those stay on the OxiDD types until a design for
//!   them is chosen, see [`LddBackend::node`] for the traversal that is available.

use std::hash::Hash;

use merc_utilities::MercError;

mod oxidd_backend;
mod reachability;
#[cfg(feature = "sylvan")]
mod sylvan_backend;

#[cfg(test)]
mod tests;

pub use oxidd_backend::OxiddBackend;
pub use reachability::BackendTransitionGroup;
pub use reachability::backend_reachability;
#[cfg(feature = "sylvan")]
pub use sylvan_backend::SylvanBackend;

/// The value stored at a single position of an LDD vector.
pub type Value = u32;

/// The result of [`LddBackend::relation_meta`].
pub struct BackendRelationMeta<L> {
    /// The meta LDD to pass to [`LddBackend::relational_successors`] and [`LddBackend::relational_predecessors`].
    pub meta: L,

    /// For every read parameter, in increasing order, its position in a vector of the relation.
    pub read_positions: Vec<usize>,

    /// For every written parameter, in increasing order, its position in a vector of the relation.
    pub write_positions: Vec<usize>,
}

/// The operations on LDDs that the symbolic algorithms use, see the [module documentation](self).
pub trait LddBackend: Clone + Send + Sync {
    /// A set of vectors, or a meta description. Cloning is cheap and equal sets are equal values.
    type Ldd: Clone + Eq + Hash + Send + Sync;

    /// The empty set `∅`.
    fn empty_set(&self) -> Self::Ldd;

    /// The set `{ ⟨⟩ }` that only contains the empty vector.
    fn empty_vector(&self) -> Self::Ldd;

    /// Returns the set `{ vector }`.
    fn singleton(&self, vector: &[Value]) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∪ b`.
    fn union(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∩ b`.
    fn intersection(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∖ b`.
    fn difference(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns the meta LDD that [`LddBackend::project`] uses to keep exactly the positions `keep`.
    fn projection_meta(&self, keep: &[usize]) -> Result<Self::Ldd, MercError>;

    /// Projects the vectors of `set` onto the positions encoded in `meta`.
    fn project(&self, set: &Self::Ldd, meta: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns the meta LDD of a relation that reads the positions `read` and writes the positions `write`.
    ///
    /// A position in both occupies two consecutive positions `[read, write]` of the vectors of the relation, and
    /// a position in only one of them a single one.
    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<Self::Ldd>, MercError>;

    /// The relational product: all vectors reachable in one step from `set` through `relation`.
    fn relational_successors(
        &self,
        set: &Self::Ldd,
        relation: &Self::Ldd,
        meta: &Self::Ldd,
    ) -> Result<Self::Ldd, MercError>;

    /// The inverse of [`LddBackend::relational_successors`]: the vectors of `universe` from which a vector of `set`
    /// is reachable in one step.
    fn relational_predecessors(
        &self,
        set: &Self::Ldd,
        relation: &Self::Ldd,
        meta: &Self::Ldd,
        universe: &Self::Ldd,
    ) -> Result<Self::Ldd, MercError>;

    /// Returns true iff `set` is the empty set.
    fn is_empty(&self, set: &Self::Ldd) -> bool;

    /// Returns the number of vectors in `set`, as an approximation for large sets.
    fn len(&self, set: &Self::Ldd) -> f64;

    /// Returns `(value, down, right)` of the root node of `set`, or `None` for the empty set and the empty
    /// vector.
    ///
    /// The `down` set holds the suffixes of vectors that start with `value`, and `right` the vectors that start
    /// with a larger value. Together this is enough to traverse a set, see [`LddBackend::for_each_vector`].
    fn node(&self, set: &Self::Ldd) -> Option<(Value, Self::Ldd, Self::Ldd)>;

    /// Calls `callback` for every vector in `set`, in lexicographic order.
    fn for_each_vector(&self, set: &Self::Ldd, mut callback: impl FnMut(&[Value])) {
        fn visit<B: LddBackend>(
            backend: &B,
            set: &B::Ldd,
            prefix: &mut Vec<Value>,
            callback: &mut impl FnMut(&[Value]),
        ) {
            let mut current = set.clone();
            while let Some((value, down, right)) = backend.node(&current) {
                prefix.push(value);
                visit(backend, &down, prefix, callback);
                prefix.pop();
                current = right;
            }

            if !backend.is_empty(&current) {
                callback(prefix);
            }
        }

        visit(self, set, &mut Vec::new(), &mut callback);
    }

    /// Collects the vectors of `set`, see [`LddBackend::for_each_vector`].
    fn vectors(&self, set: &Self::Ldd) -> Vec<Vec<Value>> {
        let mut result = Vec::new();
        self.for_each_vector(set, |vector| result.push(vector.to_vec()));
        result
    }
}
