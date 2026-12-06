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
//! over such vectors is also an LDD, and its [meta](LddOps::relation_meta) describes which
//! positions of the state vector it reads and writes, as in LTSmin and `lpsreach`.
//!
//! # Locking
//!
//! OxiDD operations take the lock of the manager, which is expensive when done for every operation,
//! and Sylvan operations from outside its worker threads are task submissions behind a lock. So the
//! operations are in [`LddOps`], which [`LddBackend`] implements for single calls, and algorithms that
//! apply many operations run inside [`LddBackend::with_ops`] on the `&dyn LddOps` they are given.
//! For OxiDD that is one acquisition of the manager and the `_edge` operations, for Sylvan one
//! entry into Lace. The levels of the vectors must then exist already, see [`LddBackend::reserve_levels`].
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

use crate::SatCount;

mod oxidd_backend;
mod reachability;
#[cfg(feature = "sylvan")]
mod sylvan_backend;

#[cfg(test)]
mod tests;

/// The OxiDD backend is its manager handle, so existing code that passes a `&LDDManagerRef` is a backend user.
pub type OxiddBackend = oxidd::ldd::LDDManagerRef;
pub use reachability::BackendTransitionGroup;
pub use reachability::backend_reachability;
#[cfg(feature = "sylvan")]
pub use sylvan_backend::SylvanBackend;

/// The type of the LDDs of the backend `B`.
pub type LddOf<B> = <B as LddOps>::Ldd;

/// The value stored at a single position of an LDD vector.
pub type Value = u32;

/// The result of [`LddOps::relation_meta`].
pub struct BackendRelationMeta<L> {
    /// The meta LDD to pass to [`LddOps::relational_successors`] and [`LddOps::relational_predecessors`].
    pub meta: L,

    /// For every read parameter, in increasing order, its position in a vector of the relation.
    pub read_positions: Vec<usize>,

    /// For every written parameter, in increasing order, its position in a vector of the relation.
    pub write_positions: Vec<usize>,
}

/// Provides the relation of a saturation event for a node, see [`LddOps::saturate`].
pub type RelationCallback<'a, L> = dyn Fn(usize, &L) -> Result<L, MercError> + Sync + 'a;

/// Reports the states that saturation found so far, see [`LddOps::saturate`].
pub type ProgressCallback<'a, L> = dyn Fn(&L) + Sync + 'a;

/// A saturation event: a group of transitions that saturation fires on nodes at its `top` position.
///
/// See [`LddOps::saturate`].
pub struct SaturationEvent<L> {
    /// The relation meta of the group, see [`LddOps::relation_meta`], from position 0.
    pub meta: L,

    /// The first position that the group reads or writes. The relation is fired on nodes at this position.
    pub top: usize,
}

/// The operations on LDDs that the symbolic algorithms use, see the [module documentation](self).
///
/// Implemented by the backend itself, where every operation acquires what it needs, and by the context
/// that [`LddBackend::with_ops`] provides, where that was done once.
pub trait LddOps: Sync {
    /// A set of vectors, or a meta description. Cloning is cheap and equal sets are equal values.
    type Ldd: Clone + Eq + Hash + Send + Sync;

    /// The empty set `∅`.
    fn empty_set(&self) -> Self::Ldd;

    /// The set `{ ⟨⟩ }` that only contains the empty vector.
    fn empty_vector(&self) -> Self::Ldd;

    /// Returns the set `{ vector }`.
    ///
    /// Fails in a [`LddBackend::with_ops`] context if the levels of the vector were not reserved.
    fn singleton(&self, vector: &[Value]) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∪ b`.
    fn union(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∩ b`.
    fn intersection(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns `a ∖ b`.
    fn difference(&self, a: &Self::Ldd, b: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns the meta LDD that [`LddOps::project`] uses to keep exactly the positions `keep`.
    fn projection_meta(&self, keep: &[usize]) -> Result<Self::Ldd, MercError>;

    /// Projects the vectors of `set` onto the positions encoded in `meta`.
    fn project(&self, set: &Self::Ldd, meta: &Self::Ldd) -> Result<Self::Ldd, MercError>;

    /// Returns the meta LDD of a relation that reads the positions `read` and writes the positions `write`.
    ///
    /// A position in both occupies two consecutive positions `[read, write]` of the vectors of the relation, and
    /// a position in only one of them a single one.
    fn relation_meta(&self, read: &[usize], write: &[usize]) -> Result<BackendRelationMeta<Self::Ldd>, MercError>;

    /// Like [`LddOps::relation_meta`], for relations whose vectors end with one more value, an action label, that
    /// is not part of the states. Backends that ignore the levels beyond the meta can use the default.
    fn labeled_relation_meta(
        &self,
        read: &[usize],
        write: &[usize],
    ) -> Result<BackendRelationMeta<Self::Ldd>, MercError> {
        self.relation_meta(read, write)
    }

    /// The relational product: all vectors reachable in one step from `set` through `relation`.
    fn relational_successors(
        &self,
        set: &Self::Ldd,
        relation: &Self::Ldd,
        meta: &Self::Ldd,
    ) -> Result<Self::Ldd, MercError>;

    /// The inverse of [`LddOps::relational_successors`]: the vectors of `universe` from which a vector of `set`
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

    /// Returns the number of nodes of the diagram of `set`: its inner nodes and the terminals that it reaches, each
    /// shared node counted once.
    fn node_count(&self, set: &Self::Ldd) -> usize {
        let mut visited = std::collections::HashSet::new();
        let mut stack = vec![set.clone()];
        while let Some(current) = stack.pop() {
            if let Some((_, down, right)) = self.node(&current)
                && !visited.contains(&current)
            {
                stack.push(down);
                stack.push(right);
            }
            visited.insert(current);
        }
        visited.len()
    }

    /// Returns `(value, down, right)` of the root node of `set`, or `None` for the empty set and the empty
    /// vector.
    ///
    /// The `down` set holds the suffixes of vectors that start with `value`, and `right` the vectors that start
    /// with a larger value. Together this is enough to traverse a set, see [`LddOps::for_each_vector`].
    fn node(&self, set: &Self::Ldd) -> Option<(Value, Self::Ldd, Self::Ldd)>;

    /// Returns the set whose root is the node `(value, down, right)`: the vectors `value · d` for every `d` in
    /// `down`, and the vectors of `right`, which must all start with a larger value. When `down` is empty this is
    /// `right`, so the result is always reduced.
    ///
    /// `level` is the position of the node in the vectors. OxiDD stores the nodes per level, so there `down` must
    /// reside at `level + 1` and `right` at `level`, see [`LddOps::relevel`]; Sylvan ignores it. Fails in a
    /// [`LddBackend::with_ops`] context if the level was not reserved.
    fn make_node(
        &self,
        level: usize,
        value: Value,
        down: &Self::Ldd,
        right: &Self::Ldd,
    ) -> Result<Self::Ldd, MercError>;

    /// Returns `set` such that its root resides at position `level`, for [`LddOps::make_node`]. The sets that the
    /// operations return reside at position 0, and the children of a node at position `l` reside at `l + 1` (down)
    /// and `l` (right). The default returns `set`, which is right for backends whose nodes do not depend on their
    /// position.
    fn relevel(&self, set: &Self::Ldd, _level: usize) -> Result<Self::Ldd, MercError> {
        Ok(set.clone())
    }

    /// Returns the length of the vectors in `set`, or 0 for the empty set.
    fn height(&self, set: &Self::Ldd) -> usize {
        // All right siblings have the same height, so only the down chain counts.
        let mut height = 0;
        let mut current = set.clone();
        while let Some((_, down, _)) = self.node(&current) {
            height += 1;
            current = down;
        }
        height
    }

    /// Returns true iff `set` contains `vector`.
    fn contains(&self, set: &Self::Ldd, vector: &[Value]) -> bool {
        let mut current = set.clone();
        let mut rest = vector;
        loop {
            match (self.node(&current), rest.split_first()) {
                // A terminal: the empty vector is in it iff it is not the empty set.
                (None, None) => return !self.is_empty(&current),
                (None, Some(_)) | (Some(_), None) => return false,
                (Some((value, down, right)), Some((&first, tail))) => match value.cmp(&first) {
                    std::cmp::Ordering::Less => current = right,
                    std::cmp::Ordering::Equal => {
                        current = down;
                        rest = tail;
                    }
                    std::cmp::Ordering::Greater => return false,
                },
            }
        }
    }

    /// Calls `callback` for every vector in `set`, in lexicographic order.
    fn for_each_vector(&self, set: &Self::Ldd, callback: &mut dyn FnMut(&[Value])) {
        fn visit<O: LddOps + ?Sized>(
            ops: &O,
            set: &O::Ldd,
            prefix: &mut Vec<Value>,
            callback: &mut dyn FnMut(&[Value]),
        ) {
            let mut current = set.clone();
            while let Some((value, down, right)) = ops.node(&current) {
                prefix.push(value);
                visit(ops, &down, prefix, callback);
                prefix.pop();
                current = right;
            }

            if !ops.is_empty(&current) {
                callback(prefix);
            }
        }

        visit(self, set, &mut Vec::new(), callback);
    }

    /// Collects the vectors of `set`, see [`LddOps::for_each_vector`].
    fn vectors(&self, set: &Self::Ldd) -> Vec<Vec<Value>> {
        let mut result = Vec::new();
        self.for_each_vector(set, &mut |vector| result.push(vector.to_vec()));
        result
    }

    /// Formats `set` for trace messages, which can be large: only called when the message is enabled.
    fn describe(&self, set: &Self::Ldd) -> String {
        let mut result = String::from("{");
        self.for_each_vector(set, &mut |vector| {
            if result.len() > 1 {
                result.push_str(", ");
            }
            result.push_str(&format!("{vector:?}"));
        });
        result.push('}');
        result
    }

    /// The number of threads that the parallel operations of this backend use, at least one.
    fn num_workers(&self) -> usize {
        1
    }

    /// Returns `set ∪ { cube }`, which is cheaper than building the singleton for backends that can add a vector directly.
    fn union_cube(&self, set: &Self::Ldd, cube: &[Value]) -> Result<Self::Ldd, MercError> {
        self.union(set, &self.singleton(cube)?)
    }

    /// Runs `f` once on every worker thread of the backend, for example to drop thread-affine state. The default
    /// runs it once on the calling thread, which is right for backends that do not have threads of their own.
    fn on_each_worker(&self, f: &(dyn Fn() + Sync)) {
        f()
    }

    /// Computes `map(i)` for every `i` in `0..count`, in parallel if the backend can, and returns whether
    /// any was true. Every `map(i)` is evaluated, since it may have side effects, unless one of them fails. `count` must
    /// not be zero. The default is sequential.
    fn parallel_any(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<bool, MercError> + Sync),
    ) -> Result<bool, MercError> {
        assert!(count > 0, "the range must not be empty");
        let mut any = false;
        for i in 0..count {
            any |= map(i)?;
        }
        Ok(any)
    }

    /// Computes `map(i)` for every `i` in `0..count`, in parallel if the backend can, and returns the union of
    /// the results. `count` must not be zero. The default is sequential.
    fn parallel_union(
        &self,
        count: usize,
        map: &(dyn Fn(usize) -> Result<Self::Ldd, MercError> + Sync),
    ) -> Result<Self::Ldd, MercError> {
        assert!(count > 0, "the range must not be empty");
        let mut result = map(0)?;
        for i in 1..count {
            result = self.union(&result, &map(i)?)?;
        }
        Ok(result)
    }

    /// Whether [`LddOps::saturate`] is available.
    fn supports_saturation(&self) -> bool {
        false
    }

    /// Saturation (van Dijk, Meijer, van de Pol, *Multi-core on-the-fly saturation*, TACAS 2019): returns the
    /// smallest superset of `set` that is closed under every event, computed bottom-up.
    ///
    /// Before an event fires on a node at its top position, `relation(event, node)` is asked for the
    /// relation to fire, which lets the caller learn the transitions of that node on the fly. It can be
    /// called from any worker of the backend, also concurrently, and an error stops saturation. Results
    /// are memoized, so a relation that grows during a call can leave sub-results that miss its new
    /// transitions: a caller that learned something calls `saturate` again until the result no longer
    /// changes and nothing was learned.
    ///
    /// `progress` is called with the (growing) set of states at position 0, which is a subset of the result.
    ///
    /// Not every backend has it, see [`LddOps::supports_saturation`]; the default returns an error.
    fn saturate(
        &self,
        _set: &Self::Ldd,
        _events: &[SaturationEvent<Self::Ldd>],
        _relation: &RelationCallback<'_, Self::Ldd>,
        _progress: Option<&ProgressCallback<'_, Self::Ldd>>,
    ) -> Result<Self::Ldd, MercError> {
        Err("this LDD backend does not implement saturation".into())
    }
}

/// An LDD implementation, see the [module documentation](self).
pub trait LddBackend: LddOps + Clone + Send {
    /// Remembers the counts of nodes between calls of [`LddBackend::len_cached`].
    type LenCache: Default + Send;

    /// Returns the number of vectors in `set`, exact as long as it comfortably fits in 128 bits. The cache can be
    /// reused for other sets, and makes counting a slightly changed set incremental.
    fn len_cached(&self, set: &Self::Ldd, cache: &mut Self::LenCache) -> SatCount;

    /// Makes sure that vectors of length `levels` can be created inside [`LddBackend::with_ops`]. OxiDD needs a
    /// level for every position, Sylvan nothing. Must not be called inside `with_ops`.
    fn reserve_levels(&self, _levels: usize) {}

    /// Runs `f` with the operations of this backend, acquiring what they need once instead of for every
    /// operation, see the [module documentation](self#locking). The default passes the backend itself.
    ///
    /// Do not take exclusive access to the backend, or call [`LddBackend::reserve_levels`], inside `f`.
    fn with_ops<R: Send>(&self, f: impl FnOnce(&dyn LddOps<Ldd = Self::Ldd>) -> R + Send) -> R {
        f(self)
    }

    /// Runs `f`, in a context in which the operations of this backend are cheapest.
    ///
    /// Sylvan only runs operations on its worker threads: from any other thread, every operation is
    /// submitted as a task of its own behind a lock, which costs about 50 µs, so algorithms that apply
    /// many operations should run inside one `scope`. The default just calls `f`.
    fn scope<R: Send>(&self, f: impl FnOnce() -> R + Send) -> R {
        f()
    }

    /// Logs backend specific statistics at `info` level, such as the number of nodes. Does nothing by default.
    fn log_statistics(&self) {}
}
