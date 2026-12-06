use std::cmp::Ordering;
use std::hash::Hash;

use merc_utilities::MercError;
use oxidd::Function;
use oxidd::InnerNode;
use oxidd::LevelNo;
use oxidd::Manager;
use oxidd::Node;
use oxidd::NodeID;
use oxidd::ldd::LDDFunction;
use oxidd::util::AllocResult;
use oxidd_core::LevelView;
use rustc_hash::FxHashMap;

use crate::LddBackend;
use crate::LddOps;
use crate::Value;

/// Computes the interleaved cartesian product `{ a₀b₀a₁b₁… | a ∈ set_a, b ∈ set_b }`.
///
/// # Details
///
/// Used to build a strategy over the doubled, interleaved state vector `[from₀,
/// to₀, from₁, to₁, …]` out of two vector sets over the plain (non-interleaved)
/// vector. The recursion is:
///
/// > `merge(⊤, b) = b`
/// > `merge(a, ⊤) = a`
/// > `merge(∅, _) = merge(_, ∅) = ∅`
/// > `merge(a, b) = node(a.value, merge(b, a.down), merge(a.right, b))`, otherwise
///
/// where `⊤` is the singleton set containing only the empty vector and `∅` is
/// the empty set. Note the down-branch swaps `a` and `b`: each level of the
/// result takes its value from whichever operand is "in front", which is what
/// produces the interleaving. [`LddOps::make_node`] applies the reduction rule, so
/// a node whose `down` branch became empty collapses to its `right` sibling.
pub fn merge<B: LddBackend>(backend: &B, a: &B::Ldd, b: &B::Ldd) -> Result<B::Ldd, MercError> {
    backend.reserve_levels(backend.height(a) + backend.height(b));
    backend.with_ops(|ops| merge_rec(ops, 0, a, b, &mut FxHashMap::default()))
}

/// The results of [merge_rec], keyed by its operands and level.
type MergeCache<L> = FxHashMap<(L, L, usize), L>;

/// Recursive implementation of [merge], producing an LDD whose root resides at `level`.
fn merge_rec<O: LddOps + ?Sized>(
    ops: &O,
    level: usize,
    a: &O::Ldd,
    b: &O::Ldd,
    cache: &mut MergeCache<O::Ldd>,
) -> Result<O::Ldd, MercError> {
    if ops.is_empty(a) || ops.is_empty(b) {
        return Ok(ops.empty_set());
    }
    // Both are non-empty, so a terminal is the empty vector.
    let Some((value, down, right)) = ops.node(a) else {
        return ops.relevel(b, level);
    };
    if ops.node(b).is_none() {
        return ops.relevel(a, level);
    }

    let key = (a.clone(), b.clone(), level);
    if let Some(cached) = cache.get(&key) {
        return Ok(cached.clone());
    }

    let down_result = merge_rec(ops, level + 1, b, &down, cache)?;
    let right_result = merge_rec(ops, level, &right, b, cache)?;
    let result = ops.make_node(level, value, &down_result, &right_result)?;

    cache.insert(key, result.clone());
    Ok(result)
}

/// Rebuilds `set` such that it resides at `level`, or returns it as is when it already does. This is
/// [`LddOps::relevel`] for OxiDD, whose levels must exist.
///
/// Nodes do not store their level, but they are stored per level, so a sub-LDD
/// that is reused at a different depth must be rebuilt to remain canonical.
pub(crate) fn relevel(manager: &LddManager<'_>, set: &LDDFunction, level: LevelNo) -> AllocResult<LDDFunction> {
    let Node::Inner(node) = manager.get_node(set.as_edge(manager)) else {
        return Ok(set.clone());
    };

    // A node in the unique table of `level` has its `down` at `level + 1` and its `right` at `level`, so if that table
    // holds a node with the same children and value then the whole LDD already resides at `level`. The level lock
    // must be released before rebuilding, since `make_node` acquires it again.
    let existing = manager
        .level(level)
        .get(&[node.child(0), node.child(1)], node.value())
        .map(|edge| manager.clone_edge(edge));
    if let Some(edge) = existing {
        return Ok(LDDFunction::from_edge(manager, edge));
    }

    relevel_rec(manager, set, level, &mut FxHashMap::default())
}

/// Recursive implementation of [relevel] that rebuilds every node of `set` at `level`.
fn relevel_rec(
    manager: &LddManager<'_>,
    set: &LDDFunction,
    level: LevelNo,
    cache: &mut FxHashMap<(NodeID, LevelNo), LDDFunction>,
) -> AllocResult<LDDFunction> {
    let Some((value, down, right)) = node_of(manager, set) else {
        return Ok(set.clone());
    };

    let key = (set.as_edge(manager).node_id(), level);
    if let Some(cached) = cache.get(&key) {
        return Ok(cached.clone());
    }

    let down = relevel_rec(manager, &down, level + 1, cache)?;
    let right = relevel_rec(manager, &right, level, cache)?;
    let result = LDDFunction::make_node(manager, level, value, &down, &right)?;

    cache.insert(key, result.clone());
    Ok(result)
}

/// The manager of [LDDFunction], as borrowed by [oxidd::ManagerRef::with_manager_shared].
pub(crate) type LddManager<'id> = <LDDFunction as Function>::Manager<'id>;

/// Returns the `(value, down, right)` triple of the root node of `set`, or `None` if `set` is a terminal.
///
/// This is [LDDFunction::node] for an already-borrowed `manager`, which avoids locking the manager again.
pub(crate) fn node_of(manager: &LddManager<'_>, set: &LDDFunction) -> Option<(Value, LDDFunction, LDDFunction)> {
    match manager.get_node(set.as_edge(manager)) {
        Node::Terminal(_) => None,
        Node::Inner(node) => {
            let mut children = node.children();
            let down = children.next().expect("an LDD node has a down child");
            let right = children.next().expect("an LDD node has a right child");
            Some((
                *node.value(),
                LDDFunction::from_edge(manager, manager.clone_edge(down)),
                LDDFunction::from_edge(manager, manager.clone_edge(right)),
            ))
        }
    }
}

/// A table of LDD nodes that are read bottom-up, for example from a file, where
/// the level of a node is not yet known.
///
/// Indices 0 and 1 are the empty set and the empty vector respectively, and every
/// [RawLddTable::push]ed node obtains the next index. Nodes are only constructed by
/// [RawLddTable::build], at which point their level is known. A node can be shared
/// between LDDs whose vectors differ in length, and is then constructed once per level.
pub struct RawLddTable<L> {
    /// The (value, down, right) triples of the inner nodes, starting at index 2.
    nodes: Vec<(Value, usize, usize)>,
    cache: FxHashMap<(usize, usize), L>,
}

impl<L> Default for RawLddTable<L> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            cache: FxHashMap::default(),
        }
    }
}

impl<L: Clone + Eq + Hash> RawLddTable<L> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of indices in the table, including the two terminals.
    pub(crate) fn len(&self) -> usize {
        self.nodes.len() + 2
    }

    /// Returns the `(value, down, right)` triple of the inner node at `index`, which must be at least 2.
    pub(crate) fn node(&self, index: usize) -> (Value, usize, usize) {
        self.nodes[index - 2]
    }

    /// Adds the node `(value, down, right)`, where `down` and `right` must be existing indices.
    pub fn push(&mut self, value: Value, down: usize, right: usize) -> Result<(), String> {
        if down >= self.len() {
            return Err(format!("Read invalid down ldd index {down}, length {}", self.len()));
        }

        if right >= self.len() {
            return Err(format!("Read invalid right ldd index {right}, length {}", self.len()));
        }

        self.nodes.push((value, down, right));
        Ok(())
    }

    /// Constructs the LDD at `index`, residing at level 0.
    pub fn build<O: LddOps<Ldd = L> + ?Sized>(&mut self, ops: &O, index: usize) -> Result<L, MercError> {
        if index >= self.len() {
            return Err(format!("Read invalid ldd index {index}, length {}", self.len()).into());
        }

        self.build_at(ops, 0, index)
    }

    /// Constructs the LDD at `index`, residing at `level`.
    fn build_at<O: LddOps<Ldd = L> + ?Sized>(&mut self, ops: &O, level: usize, index: usize) -> Result<L, MercError> {
        // Walk the `right` sibling chain iteratively instead of recursing on it.
        let mut chain = Vec::new();
        let mut current = index;
        let mut result = loop {
            match current {
                0 => break ops.empty_set(),
                1 => break ops.empty_vector(),
                _ => {
                    if let Some(cached) = self.cache.get(&(current, level)) {
                        break cached.clone();
                    }
                    chain.push(current);
                    current = self.nodes[current - 2].2;
                }
            }
        };

        for index in chain.into_iter().rev() {
            let (value, down, _) = self.nodes[index - 2];
            let down = self.build_at(ops, level + 1, down)?;
            result = ops.make_node(level, value, &down, &result)?;
            self.cache.insert((index, level), result.clone());
        }

        Ok(result)
    }
}

/// Restricts `set` to the vectors whose element at `level` equals `value`.
///
/// `level` must be less than the length of every vector in `set` (checked once, up front, in
/// debug builds); every caller derives it from a valid position in the state vector, so this
/// should never trip in practice.
pub fn fix_element<O: LddOps + ?Sized>(ops: &O, set: &O::Ldd, level: usize, value: Value) -> Result<O::Ldd, MercError> {
    debug_assert!(
        ops.is_empty(set) || level < ops.height(set),
        "fix_element: level {level} is out of range for a set of height {}",
        ops.height(set)
    );
    fix_element_rec(ops, 0, set, level, value)
}

/// Recursive implementation of [fix_element] for a `set` that resides at `depth`.
fn fix_element_rec<O: LddOps + ?Sized>(
    ops: &O,
    depth: usize,
    set: &O::Ldd,
    level: usize,
    value: Value,
) -> Result<O::Ldd, MercError> {
    if level == 0 {
        let mut current = set.clone();
        loop {
            match ops.node(&current) {
                None => return Ok(ops.empty_set()),
                Some((v, down, right)) => match v.cmp(&value) {
                    Ordering::Equal => return ops.make_node(depth, value, &down, &ops.empty_set()),
                    Ordering::Greater => return Ok(ops.empty_set()),
                    Ordering::Less => current = right,
                },
            }
        }
    } else {
        // Walk the `right` sibling chain iteratively instead of recursing on it.
        let mut kept = Vec::new();
        let mut current = set.clone();
        // `set` can run out of levels before reaching `level` (it is ∅, or `level` was past the
        // end of its vectors): there is no element at `level` to match, so the result is ∅.
        while let Some((v, down, right)) = ops.node(&current) {
            kept.push((v, fix_element_rec(ops, depth + 1, &down, level - 1, value)?));
            current = right;
        }

        // `make_node` drops the values whose `down` became empty.
        let mut result = ops.empty_set();
        for (v, new_down) in kept.into_iter().rev() {
            result = ops.make_node(depth, v, &new_down, &result)?;
        }
        Ok(result)
    }
}

/// Returns an LDD containing all elements of the given iterator over vectors.
pub fn from_iter<'a, O, I>(ops: &O, iter: I) -> Result<O::Ldd, MercError>
where
    O: LddOps + ?Sized,
    I: Iterator<Item = &'a Vec<Value>>,
{
    let mut result = ops.empty_set();
    for vector in iter {
        result = ops.union_cube(&result, vector)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use merc_utilities::random_test;

    use crate::LddBackend;
    use crate::from_iter;
    use crate::random_vector_set;
    use crate::test_backends::backend_tests;

    use super::fix_element;
    use super::merge;

    backend_tests!(
        test_random_intersect => check_random_intersect,
        test_random_merge => check_random_merge,
        test_random_fix_element => check_random_fix_element,
        test_fix_element_empty_set => check_fix_element_empty_set,
    );

    /// The number of vectors in `ldd`, which is small enough for every test in this module to be exact.
    fn count<B: LddBackend>(backend: &B, ldd: &B::Ldd) -> usize {
        backend
            .len_cached(ldd, &mut Default::default())
            .exact()
            .expect("the count of a test set is exact") as usize
    }

    /// Cross-checks the intersection against a `HashSet` reference implementation.
    fn check_random_intersect<B: LddBackend>(backend: &B) {
        random_test(100, |rng| {
            let a = random_vector_set(rng, 8, 3, 5);
            let b = random_vector_set(rng, 8, 3, 5);

            let ldd_a = from_iter(backend, a.iter()).unwrap();
            let ldd_b = from_iter(backend, b.iter()).unwrap();

            let result = backend.intersection(&ldd_a, &ldd_b).unwrap();
            let expected: HashSet<Vec<u32>> = a.intersection(&b).cloned().collect();

            assert_eq!(count(backend, &result), expected.len());
            for vector in &expected {
                assert!(backend.contains(&result, vector), "missing {vector:?}");
            }
        })
    }

    /// Cross-checks [merge] against a `HashSet` reference implementation of the
    /// interleaved cartesian product.
    fn check_random_merge<B: LddBackend>(backend: &B) {
        random_test(100, |rng| {
            let a = random_vector_set(rng, 8, 3, 5);
            let b = random_vector_set(rng, 8, 3, 5);

            let ldd_a = from_iter(backend, a.iter()).unwrap();
            let ldd_b = from_iter(backend, b.iter()).unwrap();

            let result = merge(backend, &ldd_a, &ldd_b).unwrap();

            let mut expected: HashSet<Vec<u32>> = HashSet::new();
            for va in &a {
                for vb in &b {
                    let mut interleaved = Vec::with_capacity(va.len() + vb.len());
                    for (x, y) in va.iter().zip(vb.iter()) {
                        interleaved.push(*x);
                        interleaved.push(*y);
                    }
                    expected.insert(interleaved);
                }
            }

            assert_eq!(count(backend, &result), expected.len());
            for vector in &expected {
                assert!(backend.contains(&result, vector), "missing {vector:?}");
            }
        })
    }

    /// Cross-checks [fix_element] against a `HashSet` reference implementation.
    fn check_random_fix_element<B: LddBackend>(backend: &B) {
        random_test(100, |rng| {
            let length = 5;
            let max_value = 5;
            let set = random_vector_set(rng, 32, length, max_value);
            let ldd = from_iter(backend, set.iter()).unwrap();

            for level in 0..length {
                for value in 0..max_value {
                    let result = fix_element(backend, &ldd, level, value).unwrap();
                    let expected: HashSet<Vec<u32>> = set.iter().filter(|v| v[level] == value).cloned().collect();

                    assert_eq!(count(backend, &result), expected.len(), "level {level}, value {value}");
                    for vector in &expected {
                        assert!(backend.contains(&result, vector), "missing {vector:?}");
                    }
                }
            }
        })
    }

    /// [`fix_element`] on the empty set must return the empty set regardless of `level`, not the
    /// terminal it happens to bottom out on.
    fn check_fix_element_empty_set<B: LddBackend>(backend: &B) {
        let empty = backend.empty_set();
        for level in 0..5 {
            let result = fix_element(backend, &empty, level, 0).unwrap();
            assert!(backend.is_empty(&result), "level {level}: expected the empty set");
        }
    }
}
