use streaming_iterator::StreamingIterator;

use crate::LddOps;
use crate::Value;

/// Owned `(value, down, right)` triple of an LDD node.
pub struct Data<L>(pub Value, pub L, pub L);

/// Returns an iterator over all right siblings of the given LDD.
pub fn iter_right<'a, O: LddOps + ?Sized>(ops: &'a O, ldd: &O::Ldd) -> IterRight<'a, O> {
    IterRight {
        ops,
        current: ldd.clone(),
    }
}

/// Returns an iterator over all vectors contained in the given LDD, including the empty vector when
/// the LDD is the set that contains only that.
pub fn iter<'a, O: LddOps + ?Sized>(ops: &'a O, ldd: &O::Ldd) -> Iter<'a, O> {
    let is_terminal = ops.node(ldd).is_none();
    Iter {
        ops,
        vector: Vec::new(),
        current: Vec::new(),
        // Terminals are never pushed: the empty set has no vectors, and the empty vector is
        // reported once through `empty_vector`.
        stack: if is_terminal { Vec::new() } else { vec![ldd.clone()] },
        empty_vector: is_terminal && !ops.is_empty(ldd),
        finished: false,
    }
}

/// Returns an iterator over all nodes in the given LDD, children before their parents. Visits each node only if
/// the predicate holds.
pub fn iter_nodes<'a, O, P>(ops: &'a O, ldd: &O::Ldd, filter: P) -> IterNode<'a, O, P>
where
    O: LddOps + ?Sized,
    P: Fn(&O::Ldd) -> bool,
{
    let mut stack = Vec::new();

    // Skip terminals (empty set / empty vector); they have no node data.
    if let Some(node) = ops.node(ldd) {
        stack.push((ldd.clone(), node, false));
    }

    IterNode {
        ops,
        stack,
        predicate: filter,
    }
}

/// The node, its `(value, down, right)` triple, and whether its children were visited.
type Visit<L> = (L, (Value, L, L), bool);

pub struct IterNode<'a, O: LddOps + ?Sized, P> {
    ops: &'a O,
    stack: Vec<Visit<O::Ldd>>,
    predicate: P,
}

impl<O, P> Iterator for IterNode<'_, O, P>
where
    O: LddOps + ?Sized,
    P: Fn(&O::Ldd) -> bool,
{
    type Item = (O::Ldd, Data<O::Ldd>);

    fn next(&mut self) -> Option<Self::Item> {
        while let Some((current, (value, down, right), visited)) = self.stack.pop() {
            if visited {
                return Some((current, Data(value, down, right)));
            }

            // Next time we can actually process the current node.
            self.stack.push((current, (value, down.clone(), right.clone()), true));

            // Add unvisited children to stack (skip terminals: empty set / empty vector)
            for child in [down, right] {
                if let Some(node) = self.ops.node(&child)
                    && (self.predicate)(&child)
                {
                    self.stack.push((child, node, false));
                }
            }
        }

        None
    }
}

pub struct IterRight<'a, O: LddOps + ?Sized> {
    ops: &'a O,
    current: O::Ldd,
}

impl<O: LddOps + ?Sized> Iterator for IterRight<'_, O> {
    type Item = Data<O::Ldd>;

    fn next(&mut self) -> Option<Self::Item> {
        // Stops at the empty set (or empty vector).
        let (value, down, right) = self.ops.node(&self.current)?;
        self.current = right.clone();
        Some(Data(value, down, right))
    }
}

pub struct Iter<'a, O: LddOps + ?Sized> {
    ops: &'a O,
    /// Stores the values of the returned vector.
    vector: Vec<Value>,
    /// Stores the current path in the LDD.
    current: Vec<Value>,
    /// Stores the stack for the depth-first search (only non 'true' or 'false' nodes)
    stack: Vec<O::Ldd>,
    /// Whether the empty vector, the only vector of the LDD, still has to be reported.
    empty_vector: bool,
    /// Indicates whether the iteration is finished.
    finished: bool,
}

impl<O: LddOps + ?Sized> StreamingIterator for Iter<'_, O> {
    type Item = Vec<Value>;

    fn advance(&mut self) {
        if self.empty_vector {
            self.empty_vector = false;
            self.current.clear();
            return;
        }

        // Find the next vector by going down the chain.
        loop {
            if let Some(current) = self.stack.last() {
                let (value, down, _) = self
                    .ops
                    .node(current)
                    .expect("only inner nodes are pushed onto the stack");
                self.vector.push(value);
                if self.ops.node(&down).is_none() {
                    // The empty vector: a down child is never the empty set in a reduced LDD.
                    self.current.clear();
                    self.current.extend_from_slice(&self.vector);
                    break; // Stop iteration.
                } else {
                    self.stack.push(down);
                }
            } else {
                // No more elements to iterate.
                self.finished = true;
                return;
            }
        }

        // Go up the chain to find the next right sibling that is not 'false'.
        while let Some(current) = self.stack.pop() {
            self.vector.pop();
            let (_, _, right) = self
                .ops
                .node(&current)
                .expect("only inner nodes are pushed onto the stack");

            if !self.ops.is_empty(&right) {
                self.stack.push(right); // This is the first right sibling.
                break;
            }
        }
    }

    fn get(&self) -> Option<&Self::Item> {
        if self.finished { None } else { Some(&self.current) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use merc_utilities::random_test;

    use crate::LddBackend;
    use crate::from_iter;
    use crate::random_vector_set;
    use crate::test_backends::backend_tests;

    backend_tests!(
        test_random_iter => check_random_iter,
        test_iter_empty_vector => check_iter_empty_vector,
    );

    // Test the iterator implementation.
    fn check_random_iter<B: LddBackend>(backend: &B) {
        random_test(100, |rng| {
            let set = random_vector_set(rng, 32, 10, 10);
            let ldd = from_iter(backend, set.iter()).unwrap();

            assert!(
                iter(backend, &ldd).count() == set.len(),
                "Number of iterations does not match the number of elements in the set."
            );

            let mut results: Vec<Vec<Value>> = Vec::new();
            let mut it = iter(backend, &ldd);
            while let Some(vector) = it.next() {
                assert!(set.contains(vector), "Found element not in the set.");
                results.push(vector.to_vec());
            }

            results.sort();
            let original_len = results.len();
            results.dedup();
            assert_eq!(original_len, results.len(), "iter returned duplicate vectors.");
        })
    }

    /// The set containing only the empty vector has one vector, and the empty set none.
    fn check_iter_empty_vector<B: LddBackend>(backend: &B) {
        let ldd = backend.empty_vector();
        let mut vectors = iter(backend, &ldd);
        assert_eq!(vectors.next().map(|v| v.len()), Some(0));
        assert!(vectors.next().is_none());

        assert_eq!(iter(backend, &backend.empty_set()).count(), 0);
    }
}
